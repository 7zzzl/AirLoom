package com.airloom.app.sync

import android.app.AppOpsManager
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
import android.os.PowerManager
import android.os.Process
import android.os.SystemClock
import android.provider.MediaStore
import com.airloom.app.data.AppSettings
import com.airloom.app.data.ClipboardMode
import com.airloom.app.util.sha256Hex
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.io.File

/**
 * Background clipboard bridge.
 *
 * - Shizuku: grants `android:read_clipboard` app-op through the Shizuku shell and polls.
 * - ADB: the user pastes the one-time `adb shell appops ...` command; we poll once the op is granted.
 * - Manual: background polling is off; the share sheet is the only ingress.
 */
object ClipboardBridge {
    /**
     * Lightweight fallback poll. It only runs while the screen is on and a
     * desktop is connected; the OS listener above stays the primary ingress.
     */
    private const val POLL_MS = 2_000L
    /** A single copy can fire the OS listener twice back-to-back; coalesce bursts. */
    private const val CALLBACK_DEBOUNCE_MS = 150L
    /** Suppress identical text echoed within this window even if the clipboard changed in between. */
    private const val DUPLICATE_TEXT_WINDOW_MS = 3_000L

    private var job: Job? = null
    private var callbackJob: Job? = null
    private var lastTextHash: String? = null
    private var lastImageHash: String? = null
    private var lastSentHash: String? = null
    private var lastSentAt: Long = 0L
    private var listener: ClipboardManager.OnPrimaryClipChangedListener? = null
    private var callbackContext: Context? = null
    private val mainHandler = Handler(Looper.getMainLooper())
    private val lock = Any()

    fun start(context: Context, scope: CoroutineScope) {
        val app = context.applicationContext
        synchronized(lock) {
            if (job?.isActive == true) return
            callbackContext = app
            job = scope.launch(Dispatchers.IO) {
                while (isActive) {
                    delay(POLL_MS)
                    // Xiaomi and other ROMs throttle clipboard callbacks while
                    // backgrounded. Fall back to a cheap poll, but never while
                    // the screen is off or no computer is attached.
                    val power = app.getSystemService(PowerManager::class.java)
                    if (power?.isInteractive != true) continue
                    if (!isPeerConnected()) continue
                    try {
                        pollOnce(app)
                    } catch (_: SecurityException) {
                        // Clip access can be revoked while the service lives on.
                    } catch (_: Throwable) {
                        // A fallback poll must never kill the service coroutine.
                    }
                }
            }
            if (listener == null) {
                val clipboard = app.getSystemService(ClipboardManager::class.java)
                if (clipboard != null) {
                    val callback = object : ClipboardManager.OnPrimaryClipChangedListener {
                        override fun onPrimaryClipChanged() {
                            synchronized(lock) {
                                if (job?.isActive == true) {
                                    callbackJob?.cancel()
                                    callbackJob = scope.launch(Dispatchers.IO) {
                                        delay(CALLBACK_DEBOUNCE_MS)
                                        runCatching { pollOnce(app) }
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
        }
    }

    fun stop() {
        synchronized(lock) {
            job?.cancel()
            job = null
            callbackJob?.cancel()
            callbackJob = null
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

    fun hasClipboardAccess(context: Context): Boolean {
        val ops = context.getSystemService(AppOpsManager::class.java)
        return runCatching {
            ops.checkOpNoThrow(
                "android:read_clipboard",
                Process.myUid(),
                context.packageName,
            ) == AppOpsManager.MODE_ALLOWED
        }.getOrDefault(false)
    }

    fun adbCommand(packageName: String): String =
        "adb shell \"appops set $packageName READ_CLIPBOARD allow; dumpsys deviceidle whitelist +$packageName; cmd appops set $packageName RUN_ANY_IN_BACKGROUND allow\""

    /** Runs the app-op grant through Shizuku (best effort; needs prior permission). */
    fun grantViaShizuku(packageName: String): Boolean = runCatching {
        if (!ShizukuBridge.isReady()) return false
        val process = ShizukuBridge.newProcess(
            arrayOf("appops", "set", packageName, "READ_CLIPBOARD", "allow"),
        ) ?: return false
        process.waitFor() == 0
    }.getOrDefault(false)

    private fun isPeerConnected(): Boolean =
        CoreHolder.status.value?.peer?.online == true || BluetoothNearby.isConnected()

    private fun pollOnce(context: Context) {
        val settings = AppSettings.get(context)
        if (!settings.clipboardEnabled) return
        val mode = settings.clipboardMode
        if (mode == ClipboardMode.MANUAL) return
        if (!hasClipboardAccess(context)) {
            if (mode == ClipboardMode.SHIZUKU && ShizukuBridge.isReady()) {
                grantViaShizuku(context.packageName)
            }
            return
        }
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        val clip = runCatching { clipboard.primaryClip }.getOrNull() ?: return
        if (clip.itemCount == 0) return
        val description = clip.description ?: return
        if (description.extras?.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false) == true) return

        val item = clip.getItemAt(0)
        val mime = description.getMimeType(0) ?: ""
        if (mime.startsWith("text/")) {
            val text = item.coerceToText(context)?.toString()?.trim().orEmpty()
            if (text.isEmpty() || text.length > 8 * 1024 * 1024) return
            val hash = sha256Hex(text.toByteArray())
            val now = SystemClock.elapsedRealtime()
            var shouldSend = false
            synchronized(lock) {
                if (hash != lastTextHash) {
                    lastTextHash = hash
                    if (hash != lastSentHash || now - lastSentAt >= DUPLICATE_TEXT_WINDOW_MS) {
                        lastSentHash = hash
                        lastSentAt = now
                        shouldSend = true
                    }
                }
            }
            if (!shouldSend) return
            CoreHolder.sendLocalClipboardText(text)
            return
        }
        if (mime.startsWith("image/") || mime == "application/octet-stream") {
            val uri = item.uri ?: return
            val format = formatFromMime(mime)
            val bytes = runCatching { context.contentResolver.openInputStream(uri)?.use { it.readBytes() } }.getOrNull()
                ?: return
            if (bytes.isEmpty() || bytes.size > 64 * 1024 * 1024) return
            val hash = sha256Hex(bytes)
            var shouldSend = false
            synchronized(lock) {
                if (hash != lastImageHash) {
                    lastImageHash = hash
                    shouldSend = true
                }
            }
            if (!shouldSend) return
            CoreHolder.sendLocalClipboardImage(bytes, format)
        }
    }

    fun writeRemoteText(context: Context, text: String) {
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        val clip = ClipData.newPlainText("AirLoom", text)
        runCatching { clipboard.setPrimaryClip(clip) }
        val hash = sha256Hex(text.toByteArray())
        synchronized(lock) {
            lastTextHash = hash
        }
    }

    fun writeRemoteImage(
        context: Context,
        bytes: ByteArray,
        format: String = "png",
        suggestedName: String? = null,
    ): String? {
        lastImageHash = sha256Hex(bytes)
        val name = suggestedName ?: "airloom-${System.currentTimeMillis()}.${extFor(format)}"
        val uri = saveImage(context, bytes, format, name) ?: return null
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        val clip = ClipData.newUri(context.contentResolver, "AirLoom 图片", uri)
        runCatching { clipboard.setPrimaryClip(clip) }
        return uri.toString()
    }

    /** Saves into the system Pictures collection and returns a shareable URI. */
    fun saveImage(context: Context, bytes: ByteArray, format: String, name: String): Uri? {
        val mime = when (format.lowercase()) {
            "png" -> "image/png"
            "jpeg", "jpg" -> "image/jpeg"
            "webp" -> "image/webp"
            "bmp" -> "image/bmp"
            "gif" -> "image/gif"
            else -> "image/png"
        }
        val resolver = context.contentResolver
        return runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val values = ContentValues().apply {
                    put(MediaStore.Images.Media.DISPLAY_NAME, name)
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
                val file = File(dir, name)
                file.writeBytes(bytes)
                context.sendBroadcast(
                    Intent(Intent.ACTION_MEDIA_SCANNER_SCAN_FILE).setData(Uri.fromFile(file)),
                )
                Uri.fromFile(file)
            }
        }.getOrNull()
    }

    fun formatFromMime(mime: String): String = when {
        mime.contains("png") -> "png"
        mime.contains("webp") -> "webp"
        mime.contains("bmp") -> "bmp"
        mime.contains("gif") -> "gif"
        else -> "jpeg"
    }

    fun extFor(format: String): String = when (format.lowercase()) {
        "jpeg", "jpg" -> "jpg"
        else -> format.lowercase()
    }
}
