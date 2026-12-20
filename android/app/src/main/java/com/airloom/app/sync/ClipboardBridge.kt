package com.airloom.app.sync

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.PersistableBundle
import android.os.SystemClock
import android.os.TransactionTooLargeException
import android.provider.MediaStore
import android.util.Log
import androidx.core.content.FileProvider
import com.airloom.app.data.AppSettings
import com.airloom.app.util.sha256Hex
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File

/**
 * Clipboard bridge without background logcat or overlay tricks.
 *
 * Auto sync is intentionally foreground-scoped:
 * - system copy callbacks while AirLoom owns window focus;
 * - a catch-up read when the app returns to the foreground.
 *
 * Phone-to-PC while in the background is an explicit user action:
 * - system text selection menu "复制到电脑";
 * - Quick Settings tile "同步剪贴板";
 * - foreground catch-up.
 */
object ClipboardBridge {
    private enum class Source { CALLBACK, FOREGROUND }

    private const val TAG = "AirLoomClipboard"
    private const val CALLBACK_DEBOUNCE_MS = 150L
    private const val DUPLICATE_TEXT_WINDOW_MS = 2_500L
    private const val DIAG_THROTTLE_MS = 5_000L
    private const val SELF_WRITE_SUPPRESS_MS = 3_000L
    private const val IMAGE_SELF_WRITE_SUPPRESS_MS = 6_000L
    private const val SELF_WRITE_EXTRA = "com.airloom.clipboard.self_written"
    private const val SELF_WRITE_HASH_EXTRA = "com.airloom.clipboard.self_hash"
    private const val SELF_WRITE_URI_EXTRA = "com.airloom.clipboard.self_uri"
    /** 本地复制文本上限：过大的文本会触发 Binder TransactionTooLargeException。 */
    private const val MAX_LOCAL_COPY_CHARS = 200_000
    private const val CLIPBOARD_COPY_DIR = "clipboard_copy"

    sealed class LocalCopyResult {
        object Success : LocalCopyResult()
        data class Failure(val message: String) : LocalCopyResult()
    }

    private var callbackJob: Job? = null
    private var bridgeScope: CoroutineScope? = null
    @Volatile private var appWindowFocused: Boolean = false
    private var lastTextHash: String? = null
    private var lastSentHash: String? = null
    private var lastSentAt: Long = 0L
    private val echoGuard = ClipboardEchoGuard(clock = { SystemClock.elapsedRealtime() })
    private var listener: ClipboardManager.OnPrimaryClipChangedListener? = null
    private var callbackContext: Context? = null
    private val mainHandler = Handler(Looper.getMainLooper())
    private val lock = Any()
    private var diagReason: String? = null
    private var diagAt: Long = 0L

    private fun logDiag(reason: String) {
        val now = SystemClock.elapsedRealtime()
        synchronized(lock) {
            if (reason == diagReason && now - diagAt < DIAG_THROTTLE_MS) return
            diagReason = reason
            diagAt = now
        }
        Log.i(TAG, reason)
    }

    fun start(context: Context, scope: CoroutineScope) {
        val app = context.applicationContext
        synchronized(lock) {
            callbackContext = app
            bridgeScope = scope
            if (listener != null) return
            val clipboard = app.getSystemService(ClipboardManager::class.java) ?: return
            val callback = object : ClipboardManager.OnPrimaryClipChangedListener {
                override fun onPrimaryClipChanged() {
                    if (!appWindowFocused) return
                    val settings = AppSettings.get(app)
                    if (!settings.clipboardEnabled) return
                    val activeScope = synchronized(lock) { bridgeScope } ?: return
                    synchronized(lock) {
                        callbackJob?.cancel()
                        callbackJob = activeScope.launch(Dispatchers.IO) {
                            delay(CALLBACK_DEBOUNCE_MS)
                            if (!appWindowFocused) return@launch
                            runCatching { pollOnce(app, Source.CALLBACK) }.onFailure {
                                logDiag("剪贴板回调读取异常: ${it.javaClass.simpleName}: ${it.message}")
                            }
                        }
                    }
                }
            }
            listener = callback
            mainHandler.post {
                runCatching { clipboard.addPrimaryClipChangedListener(callback) }
            }
        }
    }

    fun stop() {
        synchronized(lock) {
            callbackJob?.cancel()
            callbackJob = null
            bridgeScope = null
            val activeListener = listener
            val context = callbackContext
            listener = null
            callbackContext = null
            if (activeListener != null && context != null) {
                mainHandler.post {
                    runCatching {
                        context.getSystemService(ClipboardManager::class.java)
                            ?.removePrimaryClipChangedListener(activeListener)
                    }
                }
            }
        }
    }

    fun setAppWindowFocus(hasFocus: Boolean) {
        appWindowFocused = hasFocus
    }

    fun isAppWindowFocused(): Boolean = appWindowFocused

    /** Foreground catch-up; called after MainActivity regains focus. */
    fun pollNow(context: Context) {
        // Cancellation is asynchronous: a catch-up may already be running when
        // the activity pauses. Never read clipboard content without window focus.
        if (!appWindowFocused) {
            logDiag("前台补读跳过：窗口未聚焦")
            return
        }
        val app = context.applicationContext
        try {
            pollOnce(app, Source.FOREGROUND)
        } catch (err: SecurityException) {
            logDiag("前台补读 SecurityException: ${err.message}")
        } catch (err: Throwable) {
            logDiag("前台补读异常: ${err.javaClass.simpleName}: ${err.message}")
        }
    }

    private fun pollOnce(context: Context, source: Source) {
        val settings = AppSettings.get(context)
        if (!settings.clipboardEnabled) return
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        if (clipboard == null) {
            logDiag("无法获取 ClipboardManager")
            return
        }
        if (!appWindowFocused) return
        val direct = runCatching { clipboard.primaryClip }
        val err = direct.exceptionOrNull()
        if (err != null) {
            logDiag("直接读取异常: ${err.javaClass.simpleName}: ${err.message}")
            return
        }
        val clip = direct.getOrNull()
        if (clip == null) {
            logDiag("直接读取 primaryClip == null（应用无焦点）")
            return
        }
        processClip(context, clip, source)
    }

    /**
     * Reads the current clipboard text while a transparent activity owns focus.
     * Used by the Quick Settings tile.
     */
    fun readCurrentText(context: Context): String? {
        val clipboard = context.getSystemService(ClipboardManager::class.java) ?: return null
        val direct = runCatching { clipboard.primaryClip }
        val clip = direct.getOrNull() ?: return null
        if (clip.itemCount == 0) return null
        val description = clip.description ?: return null
        if (description.extras?.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false) == true) return null
        val mime = description.getMimeType(0) ?: ""
        if (!mime.startsWith("text/")) return null
        val item = clip.getItemAt(0)
        val text = runCatching { item.coerceToText(context)?.toString()?.trim().orEmpty() }.getOrDefault("")
        if (text.isEmpty() || text.length > 8 * 1024 * 1024) return null
        return text
    }

    /**
     * Explicit menu/tile send. A manual click always sends, even if the same
     * text was just synced automatically. The automatic callback/foreground
     * content debounce stays in [acceptText]; multi-channel delivery still
     * deduplicates by msg_id and the desktop ignores its own clipboard echo.
     * Returns a receipt for the queued item; callers use it to schedule the
     * notification-free outbox worker when acknowledgement was not immediate.
     */
    suspend fun sendExternalText(text: String): ExternalClipboardReceipt? {
        val clean = text.trim()
        if (clean.isEmpty()) return null
        val hash = sha256Hex(clean.toByteArray())
        val now = SystemClock.elapsedRealtime()
        synchronized(lock) {
            // Remember the manual send so the next foreground catch-up does
            // not push the same text a second time, but never block this send.
            lastTextHash = hash
            lastSentHash = hash
            lastSentAt = now
        }
        logDiag("显式剪贴板同步：跳过内容防抖，直接发送")
        return CoreHolder.sendClipboardFromExternal(clean)
    }

    private fun acceptText(hash: String, source: Source): Boolean {
        val now = SystemClock.elapsedRealtime()
        if (echoGuard.isSuppressed(now)) {
            logDiag("跳过本次剪贴板内容：由 AirLoom 写入远端剪贴板触发")
            return false
        }
        synchronized(lock) {
            if (source == Source.FOREGROUND && hash == lastSentHash) {
                logDiag("前台兜底跳过：内容与上次已同步一致")
                return false
            }
            if (hash == lastSentHash && now - lastSentAt < DUPLICATE_TEXT_WINDOW_MS) {
                logDiag("剪贴板文本未发送：2.5 秒内相同内容防抖")
                return false
            }
            lastTextHash = hash
            lastSentHash = hash
            lastSentAt = now
            return true
        }
    }

    private fun processClip(context: Context, clip: ClipData, source: Source) {
        if (clip.itemCount == 0) {
            logDiag("剪贴板为空（itemCount == 0）")
            return
        }
        val description = clip.description ?: return
        if (description.extras?.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false) == true) return

        val item = clip.getItemAt(0)
        val mime = description.getMimeType(0) ?: ""
        if (mime.startsWith("text/")) {
            val text = item.coerceToText(context)?.toString()?.trim().orEmpty()
            if (text.isEmpty() || text.length > 8 * 1024 * 1024) return
            val hash = sha256Hex(text.toByteArray())
            if (!acceptText(hash, source)) return
            val label = if (source == Source.CALLBACK) "系统复制回调" else "前台补读"
            Log.i(TAG, "剪贴板文本读取成功（$label），发送给电脑")
            CoreHolder.sendLocalClipboardText(text)
            return
        }
        if (mime.startsWith("image/") || mime == "application/octet-stream") {
            if (isSelfWrittenClip(description)) {
                logDiag("剪贴板图片跳过：命中 AirLoom 自写来源标记")
                return
            }
            if (echoGuard.isSuppressed()) {
                logDiag("剪贴板图片跳过：处于 AirLoom 自写抑制窗口")
                return
            }
            val uri = item.uri
            if (uri == null) {
                logDiag("剪贴板图片跳过：ClipData 没有可读取的 URI")
                return
            }
            val bytes = runCatching { context.contentResolver.openInputStream(uri)?.use { it.readBytes() } }.getOrNull()
            if (bytes == null) {
                logDiag("剪贴板图片读取失败：无法打开 $uri")
                return
            }
            if (bytes.isEmpty() || bytes.size > 64 * 1024 * 1024) return
            val format = normalizeImageFormat(format = formatFromMime(mime), mime = mime, bytes = bytes)
            val hash = sha256Hex(bytes)
            if (!echoGuard.acceptImage(hash, uri.toString())) {
                logDiag("剪贴板图片未发送：命中自写指纹或短时重复去重")
                return
            }
            Log.i(TAG, "剪贴板图片读取成功（$source），发送给电脑")
            CoreHolder.sendLocalClipboardImage(bytes, format, background = !appWindowFocused)
        }
    }

    private fun markSelfWrittenText(text: String) {
        val hash = sha256Hex(text.toByteArray())
        val now = SystemClock.elapsedRealtime()
        echoGuard.rememberSelfWrite(
            hash = hash,
            windowMs = SELF_WRITE_SUPPRESS_MS,
            now = now,
        )
        synchronized(lock) {
            lastTextHash = hash
            lastSentHash = hash
            lastSentAt = now
        }
    }

    fun writeRemoteText(context: Context, text: String) {
        val clipboard = context.getSystemService(ClipboardManager::class.java) ?: return
        markSelfWrittenText(text)
        runCatching { clipboard.setPrimaryClip(ClipData.newPlainText("AirLoom", text)) }
    }

    /**
     * 本地界面「复制」统一入口：在 IO 线程写入剪贴板，限制文本长度并捕获 Binder 异常，
     * 同时登记自写防回环标记，避免自动同步把刚复制的文本再次发回电脑。
     */
    suspend fun copyLocalText(context: Context, text: String): LocalCopyResult = withContext(Dispatchers.IO) {
        if (text.isEmpty()) return@withContext LocalCopyResult.Failure("没有可复制的内容")
        if (text.length > MAX_LOCAL_COPY_CHARS) {
            return@withContext LocalCopyResult.Failure(
                "文本过长（超过 ${MAX_LOCAL_COPY_CHARS / 10_000} 万字），无法复制到剪贴板",
            )
        }
        val clipboard = context.getSystemService(ClipboardManager::class.java)
            ?: return@withContext LocalCopyResult.Failure("系统剪贴板不可用")
        runCatching {
            markSelfWrittenText(text)
            clipboard.setPrimaryClip(ClipData.newPlainText("AirLoom", text))
        }.fold(
            onSuccess = { LocalCopyResult.Success },
            onFailure = { err ->
                logDiag("本地复制失败: ${err.javaClass.simpleName}: ${err.message}")
                val raw = err.message.orEmpty()
                val message = when {
                    err is TransactionTooLargeException ||
                        raw.contains("Transaction too large", ignoreCase = true) ||
                        raw.contains("too large", ignoreCase = true) -> "文本过大，系统剪贴板无法保存"
                    else -> "复制失败，请稍后重试"
                }
                LocalCopyResult.Failure(message)
            },
        )
    }

    fun writeRemoteImage(
        context: Context,
        bytes: ByteArray,
        format: String = "png",
        suggestedName: String? = null,
    ): String? {
        val normalized = normalizeImageFormat(format = format, bytes = bytes)
        val hash = sha256Hex(bytes)
        val name = clipboardImageName(suggestedName, normalized)
        val clipboard = context.getSystemService(ClipboardManager::class.java) ?: return null
        val uri = writeClipboardImageCache(context, bytes, normalized, name) ?: return null
        val mime = mimeForFormat(normalized)
        val clip = buildSelfWrittenImageClip(uri, mime, hash)
        echoGuard.rememberSelfWrite(
            hash = hash,
            uri = uri.toString(),
            windowMs = IMAGE_SELF_WRITE_SUPPRESS_MS,
        )
        val written = runCatching { clipboard.setPrimaryClip(clip) }.isSuccess
        if (!written) return null
        return uri.toString()
    }

    /**
     * 写入应用私有缓存目录并通过 FileProvider 暴露临时 URI。
     * 「复制图片」只写这里，不再污染系统公共相册 Pictures/AirLoom。
     */
    private fun writeClipboardImageCache(
        context: Context,
        bytes: ByteArray,
        format: String,
        name: String,
    ): Uri? = runCatching {
        val dir = File(context.cacheDir, CLIPBOARD_COPY_DIR).apply { mkdirs() }
        val file = File(dir, name)
        file.outputStream().use { it.write(bytes) }
        // 清理旧的临时复制文件，避免缓存目录无限增长。
        dir.listFiles()?.forEach { old ->
            if (old.isFile && old.name != name) {
                runCatching { old.delete() }
            }
        }
        FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
    }.getOrNull()

    private fun clipboardImageName(suggestedName: String?, format: String): String {
        val ext = extFor(format)
        val raw = suggestedName
            ?.replace('\\', '/')
            ?.substringAfterLast('/')
            ?.trim()
            .orEmpty()
            .replace('\u0000', '_')
        val base = raw.takeIf { it.isNotEmpty() && it != "." && it != ".." }
            ?: "airloom-${System.currentTimeMillis()}.$ext"
        val stem = base.substringBeforeLast('.', base).ifBlank { "airloom-${System.currentTimeMillis()}" }
        return "$stem.$ext"
    }

    private fun buildSelfWrittenImageClip(uri: Uri, mime: String, hash: String): ClipData {
        val description = ClipDescription("AirLoom 图片", arrayOf(mime))
        description.extras = PersistableBundle().apply {
            putBoolean(SELF_WRITE_EXTRA, true)
            putString(SELF_WRITE_HASH_EXTRA, hash)
            putString(SELF_WRITE_URI_EXTRA, uri.toString())
        }
        return ClipData(description, ClipData.Item(uri))
    }

    private fun isSelfWrittenClip(description: ClipDescription): Boolean {
        val extras = description.extras ?: return false
        return runCatching { extras.getBoolean(SELF_WRITE_EXTRA, false) }.getOrDefault(false)
    }

    private fun mimeForFormat(format: String): String = when (normalizeFormatToken(format)) {
        "jpeg" -> "image/jpeg"
        "png" -> "image/png"
        "webp" -> "image/webp"
        "bmp" -> "image/bmp"
        "gif" -> "image/gif"
        else -> "image/png"
    }

    /** 保存到系统公共相册 Pictures/AirLoom 并返回可分享 URI（仅用于明确点击「保存到相册」）。 */
    fun saveImage(context: Context, bytes: ByteArray, format: String, name: String): Uri? {
        val normalized = normalizeImageFormat(format = format, bytes = bytes)
        val mime = mimeForFormat(normalized)
        val finalName = clipboardImageName(name, normalized)
        val resolver = context.contentResolver
        return runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val values = ContentValues().apply {
                    put(MediaStore.Images.Media.DISPLAY_NAME, finalName)
                    put(MediaStore.Images.Media.MIME_TYPE, mime)
                    put(MediaStore.Images.Media.RELATIVE_PATH, Environment.DIRECTORY_PICTURES + "/AirLoom")
                    put(MediaStore.Images.Media.IS_PENDING, 1)
                }
                val uri = resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values) ?: return null
                resolver.openOutputStream(uri)?.use { it.write(bytes) }
                val done = ContentValues().apply { put(MediaStore.Images.Media.IS_PENDING, 0) }
                resolver.update(uri, done, null, null)
                uri
            } else {
                val dir = File(
                    Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_PICTURES),
                    "AirLoom",
                ).apply { mkdirs() }
                val file = File(dir, finalName)
                file.writeBytes(bytes)
                context.sendBroadcast(
                    Intent(Intent.ACTION_MEDIA_SCANNER_SCAN_FILE).setData(Uri.fromFile(file)),
                )
                Uri.fromFile(file)
            }
        }.getOrNull()
    }

    fun formatFromMime(mime: String): String = normalizeFormatToken(mime) ?: "jpeg"

    /**
     * 归一化图片真实格式：优先核对字节魔数，其次使用显式格式、MIME 与扩展名。
     */
    fun normalizeImageFormat(
        format: String? = null,
        mime: String? = null,
        fileName: String? = null,
        bytes: ByteArray? = null,
    ): String {
        sniffImageFormat(bytes)?.let { return it }
        normalizeFormatToken(format)?.let { return it }
        normalizeFormatToken(mime)?.let { return it }
        val ext = fileName?.substringAfterLast('.', "")?.takeIf { it.isNotBlank() }
        normalizeFormatToken(ext)?.let { return it }
        return "jpeg"
    }

    private fun normalizeFormatToken(value: String?): String? {
        val raw = value?.trim()?.lowercase().orEmpty()
        if (raw.isEmpty()) return null
        return when {
            raw == "jpg" || raw == "jpeg" || raw.contains("jpeg") || raw.contains("jpg") -> "jpeg"
            raw.contains("png") -> "png"
            raw.contains("webp") -> "webp"
            raw.contains("gif") -> "gif"
            raw.contains("bmp") -> "bmp"
            else -> null
        }
    }

    private fun sniffImageFormat(bytes: ByteArray?): String? {
        if (bytes == null) return null
        if (bytes.size >= 8 &&
            bytes[0] == 0x89.toByte() && bytes[1] == 0x50.toByte() &&
            bytes[2] == 0x4E.toByte() && bytes[3] == 0x47.toByte() &&
            bytes[4] == 0x0D.toByte() && bytes[5] == 0x0A.toByte() &&
            bytes[6] == 0x1A.toByte() && bytes[7] == 0x0A.toByte()
        ) return "png"
        if (bytes.size >= 3 &&
            bytes[0] == 0xFF.toByte() && bytes[1] == 0xD8.toByte() && bytes[2] == 0xFF.toByte()
        ) return "jpeg"
        if (bytes.size >= 6) {
            val header = String(bytes, 0, 6, Charsets.US_ASCII)
            if (header == "GIF87a" || header == "GIF89a") return "gif"
        }
        if (bytes.size >= 12 &&
            bytes[0] == 'R'.code.toByte() && bytes[1] == 'I'.code.toByte() &&
            bytes[2] == 'F'.code.toByte() && bytes[3] == 'F'.code.toByte() &&
            bytes[8] == 'W'.code.toByte() && bytes[9] == 'E'.code.toByte() &&
            bytes[10] == 'B'.code.toByte() && bytes[11] == 'P'.code.toByte()
        ) return "webp"
        if (bytes.size >= 2 &&
            bytes[0] == 'B'.code.toByte() && bytes[1] == 'M'.code.toByte()
        ) return "bmp"
        return null
    }

    fun extFor(format: String): String = when (normalizeFormatToken(format)) {
        "jpeg" -> "jpg"
        "png" -> "png"
        "webp" -> "webp"
        "bmp" -> "bmp"
        "gif" -> "gif"
        else -> "jpg"
    }
}
