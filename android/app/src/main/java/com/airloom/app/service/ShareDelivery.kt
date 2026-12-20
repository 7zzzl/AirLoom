package com.airloom.app.service

import android.content.ContentResolver
import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Log
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import uniffi.airloom_core.FfiImageTarget
import java.io.File
import java.util.UUID

/**
 * Durable, notification-free handoff for the system share sheet and its
 * direct-share shortcuts.
 *
 * The trampoline Activity owns the temporary URI grants only long enough to
 * copy the shared content into the app's private outbox. A normal WorkManager
 * job then wakes the core in this process (or after process death) and runs the
 * original route semantics without any foreground service or notification.
 */
object ShareDelivery {
    private const val TAG = "AirLoomShareDelivery"
    internal const val KEY_SHARE_OUTBOX_ID = "share_outbox_id"
    internal const val OUTBOX_DIR = "share_outbox"
    private const val MANIFEST_NAME = "manifest.json"

    const val EXTRA_MODE = "mode"
    const val MODE_COPY = "copy"
    const val MODE_SEND = "send"
    const val ROUTE_AUTO = "auto"
    const val ROUTE_LAN = "lan"
    const val ROUTE_WIFI_DIRECT = "wifi_direct"
    const val ROUTE_IROH = "iroh"
    private const val WORK_PREFIX = "airloom_share_outbox_"
    /** 单文件暂存上限：1 GiB，防止第三方分享塞爆私有存储。 */
    internal const val MAX_SHARE_SINGLE_FILE_BYTES = 1024L * 1024L * 1024L
    /** 单次分享总大小上限：2 GiB。 */
    internal const val MAX_SHARE_TOTAL_BYTES = 2L * 1024L * 1024L * 1024L
    private const val STORAGE_RESERVE_BYTES = 32L * 1024L * 1024L

    sealed class StageResult {
        object Success : StageResult()
        data class Rejected(val message: String) : StageResult()
        object Failed : StageResult()
    }

    private class ShareRejectedException(message: String) : Exception(message)

    private data class StagedItem(val fileName: String, val name: String, val mime: String)

    private fun outboxRoot(context: Context): File =
        File(context.applicationContext.filesDir, OUTBOX_DIR).apply { mkdirs() }

    /**
     * Copies every readable URI into a persistent per-share directory, writes
     * its manifest, then enqueues one ordinary (non-expedited) WorkManager job.
     * Must stay alive until this returns so the temporary URI permissions are
     * valid while the bytes are being copied.
     */
    suspend fun stageAndEnqueue(
        context: Context,
        uris: List<Uri>,
        mode: String,
        route: String,
        restoreForeground: Boolean,
    ): StageResult {
        if (uris.isEmpty()) return StageResult.Failed
        val app = context.applicationContext
        val id = UUID.randomUUID().toString()
        val dir = File(outboxRoot(app), id)
        val items = mutableListOf<StagedItem>()

        val staged = withContext(Dispatchers.IO) {
            try {
                // 接收入口只允许 content:// URI，显式拒绝 file:// 及其他本地路径。
                if (uris.any { it.scheme != ContentResolver.SCHEME_CONTENT }) {
                    Log.w(TAG, "rejected non-content share uri")
                    return@withContext StageResult.Rejected("仅支持分享系统授权的 content:// 文件")
                }
                val resolver = app.contentResolver
                val declaredSizes = uris.map { declaredSize(resolver, it) }
                if (declaredSizes.any { it != null && it > MAX_SHARE_SINGLE_FILE_BYTES }) {
                    return@withContext StageResult.Rejected("单个文件超过 1GB 上限，已取消分享")
                }
                val knownTotal = declaredSizes.sumOf { it ?: 0L }
                if (knownTotal > MAX_SHARE_TOTAL_BYTES) {
                    return@withContext StageResult.Rejected("分享文件总大小超过 2GB 上限，已取消分享")
                }
                if (!dir.mkdirs() && !dir.isDirectory) return@withContext StageResult.Failed
                val usable = dir.usableSpace
                if (usable > 0L && knownTotal > 0L && knownTotal > usable - STORAGE_RESERVE_BYTES) {
                    dir.deleteRecursively()
                    return@withContext StageResult.Rejected("手机剩余存储空间不足，无法暂存分享文件")
                }
                val fallbackStamp = System.currentTimeMillis()
                var totalCopied = 0L
                for ((index, uri) in uris.withIndex()) {
                    if (uri.scheme != ContentResolver.SCHEME_CONTENT) {
                        dir.deleteRecursively()
                        return@withContext StageResult.Rejected("仅支持分享系统授权的 content:// 文件")
                    }
                    val fallback = "airloom-$fallbackStamp"
                    val preferredName = displayName(resolver, uri)?.takeIf { it.isNotBlank() } ?: fallback
                    val mime = runCatching { resolver.getType(uri).orEmpty() }.getOrDefault("")
                    val storedName = "$index-${safeFileName(preferredName, fallback)}"
                    val dest = File(dir, storedName)
                    var copiedBytes = 0L
                    val copied = runCatching {
                        val input = resolver.openInputStream(uri) ?: return@runCatching false
                        input.use { source ->
                            dest.outputStream().use { output ->
                                val buffer = ByteArray(64 * 1024)
                                while (true) {
                                    val read = source.read(buffer)
                                    if (read < 0) break
                                    if (read == 0) continue
                                    copiedBytes += read
                                    totalCopied += read
                                    if (copiedBytes > MAX_SHARE_SINGLE_FILE_BYTES) {
                                        throw ShareRejectedException("单个文件超过 1GB 上限，已取消分享")
                                    }
                                    if (totalCopied > MAX_SHARE_TOTAL_BYTES) {
                                        throw ShareRejectedException("分享文件总大小超过 2GB 上限，已取消分享")
                                    }
                                    output.write(buffer, 0, read)
                                }
                            }
                        }
                        true
                    }.getOrElse { err ->
                        if (err is ShareRejectedException) throw err
                        Log.w(TAG, "share input unavailable, skipped: $uri (${err.javaClass.simpleName}: ${err.message})")
                        false
                    }
                    if (!copied) {
                        dest.delete()
                    } else {
                        items += StagedItem(storedName, preferredName, mime)
                    }
                }
                if (items.isEmpty()) {
                    dir.deleteRecursively()
                    StageResult.Failed
                } else {
                    val jsonItems = JSONArray()
                    items.forEach { item ->
                        jsonItems.put(
                            JSONObject()
                                .put("file", item.fileName)
                                .put("name", item.name)
                                .put("mime", item.mime),
                        )
                    }
                    val manifest = JSONObject()
                        .put("mode", if (mode == MODE_COPY) MODE_COPY else MODE_SEND)
                        .put("route", route)
                        .put("restoreForeground", restoreForeground)
                        .put("items", jsonItems)
                    File(dir, MANIFEST_NAME).writeText(manifest.toString(), Charsets.UTF_8)
                    StageResult.Success
                }
            } catch (rejected: ShareRejectedException) {
                Log.w(TAG, "share rejected: ${rejected.message}")
                dir.deleteRecursively()
                StageResult.Rejected(rejected.message ?: "分享文件超出大小限制")
            } catch (err: Exception) {
                Log.w(TAG, "share staging failed: ${err.message}")
                dir.deleteRecursively()
                StageResult.Failed
            }
        }
        if (staged !is StageResult.Success) return staged

        return try {
            val request = OneTimeWorkRequestBuilder<ShareDeliveryWorker>()
                .setInputData(workDataOf(KEY_SHARE_OUTBOX_ID to id))
                .build()
            WorkManager.getInstance(app).enqueueUniqueWork(
                WORK_PREFIX + id,
                ExistingWorkPolicy.KEEP,
                request,
            )
            StageResult.Success
        } catch (err: Exception) {
            Log.w(TAG, "share enqueue failed: ${err.message}")
            dir.deleteRecursively()
            StageResult.Failed
        }
    }

    private fun displayName(resolver: ContentResolver, uri: Uri): String? {
        if (uri.scheme != ContentResolver.SCHEME_CONTENT) return null
        return runCatching {
            resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst() && !cursor.isNull(0)) cursor.getString(0) else null
            }
        }.getOrNull()
    }

    private fun declaredSize(resolver: ContentResolver, uri: Uri): Long? {
        if (uri.scheme != ContentResolver.SCHEME_CONTENT) return null
        val queried = runCatching {
            resolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst() && !cursor.isNull(0)) cursor.getLong(0) else null
            }
        }.getOrNull()
        if (queried != null && queried >= 0L) return queried
        return runCatching {
            resolver.openAssetFileDescriptor(uri, "r")?.use { afd ->
                afd.length.takeIf { it >= 0L }
            }
        }.getOrNull()
    }

    internal fun safeFileName(preferredName: String, fallback: String): String {
        val cleaned = preferredName
            .replace('/', '_')
            .replace('\\', '_')
            .replace('\u0000', '_')
            .trim()
        return if (cleaned.isEmpty() || cleaned == "." || cleaned == "..") fallback else cleaned
    }

    internal fun outboxDir(context: Context, id: String): File? {
        if (id.isBlank() || id.contains("..") || id.contains('/') || id.contains('\\')) return null
        val root = outboxRoot(context)
        val dir = File(root, id)
        return if (dir.canonicalFile.parentFile == root.canonicalFile) dir else null
    }

    private fun readItems(manifest: JSONObject): List<StagedItem> {
        val array = manifest.optJSONArray("items") ?: return emptyList()
        val result = mutableListOf<StagedItem>()
        for (i in 0 until array.length()) {
            val obj = array.optJSONObject(i) ?: continue
            val stored = obj.optString("file")
            // The manifest is app-private, but never let a tampered entry escape its outbox directory.
            if (stored.isBlank() || File(stored).name != stored) continue
            val name = obj.optString("name").takeIf { it.isNotBlank() } ?: stored
            result += StagedItem(stored, name, obj.optString("mime"))
        }
        return result
    }

    private suspend fun deliver(app: Context, dir: File): Boolean {
        val manifestFile = File(dir, MANIFEST_NAME)
        if (!manifestFile.isFile) return true
        val manifest = JSONObject(manifestFile.readText(Charsets.UTF_8))
        val mode = manifest.optString("mode", MODE_SEND)
        val explicitRoute = manifest.optString("route").takeIf { it.isNotBlank() }
        val route = explicitRoute ?: if (CoreHolder.isLanOnline()) ROUTE_LAN else ROUTE_AUTO
        val items = readItems(manifest)
        val restoreForeground = manifest.optBoolean("restoreForeground", false)

        if (restoreForeground) CoreHolder.setAppForeground(true)
        try {
            for (item in items) {
                val source = File(dir, item.fileName)
                if (!source.isFile) continue
                if (mode == MODE_COPY) {
                    val bytes = withContext(Dispatchers.IO) {
                        runCatching { source.readBytes() }.getOrNull()
                    } ?: continue
                    val format = ClipboardBridge.normalizeImageFormat(
                        format = ClipboardBridge.formatFromMime(item.mime),
                        mime = item.mime,
                        fileName = item.name,
                        bytes = bytes,
                    )
                    runCatching {
                        when (route) {
                            ROUTE_WIFI_DIRECT -> CoreHolder.sendClipboardImageWifiDirect(
                                bytes, format, FfiImageTarget.CLIPBOARD, item.name,
                            )
                            ROUTE_IROH -> CoreHolder.sendClipboardImageIroh(
                                bytes, format, FfiImageTarget.CLIPBOARD, item.name,
                            )
                            ROUTE_LAN -> CoreHolder.sendClipboardImageLanOnly(
                                bytes, format, FfiImageTarget.CLIPBOARD, item.name,
                            )
                            else -> CoreHolder.sendClipboardImage(
                                bytes, format, FfiImageTarget.CLIPBOARD, item.name,
                            )
                        }
                    }.onSuccess {
                        CoreHolder.publishLocalClipboardImage(bytes, title = "发往电脑的剪贴板")
                    }.onFailure { failure ->
                        if (route == ROUTE_WIFI_DIRECT) {
                            Log.w(TAG, "Wi-Fi Direct copy share failed: ${failure.message}")
                        } else if (route == ROUTE_IROH) {
                            Log.w(TAG, "iroh copy share failed: ${failure.message}")
                        } else if (route == ROUTE_LAN) {
                            Log.w(TAG, "LAN copy share failed: ${failure.message}")
                        } else {
                            Log.w(TAG, "copy share failed: ${failure.message}")
                        }
                    }
                } else {
                    val uploadName = safeFileName(
                        item.name,
                        "airloom-${System.currentTimeMillis()}",
                    )
                    runCatching {
                        when (route) {
                            ROUTE_WIFI_DIRECT -> CoreHolder.uploadFileSource(source, uploadName, "wifi_direct")
                            ROUTE_IROH -> CoreHolder.uploadFileSource(source, uploadName, "iroh")
                            ROUTE_LAN -> CoreHolder.uploadFileSource(source, uploadName, "lan")
                            else -> CoreHolder.uploadFileSource(source, uploadName, "auto")
                        }
                    }.onFailure { failure ->
                        if (CoreHolder.isZeroTrafficBlock(failure)) {
                            Log.w(TAG, "send share paused by zero-traffic valve: ${failure.message}")
                        } else {
                            Log.w(TAG, "send share failed: ${failure.message}")
                        }
                    }
                }
            }
        } finally {
            if (restoreForeground) CoreHolder.setAppForeground(false)
        }
        return true
    }

    internal suspend fun runWorker(app: Context, outboxId: String): Boolean {
        BackgroundBootstrap.bootstrapNow(app, "share_outbox")
        val dir = outboxDir(app, outboxId) ?: return true
        if (!dir.isDirectory) return true
        return try {
            deliver(app, dir)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (err: Exception) {
            Log.w(TAG, "share outbox attempt failed ($outboxId): ${err.message}")
            false
        }
    }

    internal fun cleanup(context: Context, outboxId: String) {
        runCatching { outboxDir(context, outboxId)?.deleteRecursively() }
    }
}

class ShareDeliveryWorker(
    appContext: Context,
    params: WorkerParameters,
) : CoroutineWorker(appContext, params) {
    override suspend fun doWork(): Result {
        val outboxId = inputData.getString(ShareDelivery.KEY_SHARE_OUTBOX_ID)
            ?: return Result.success()
        val delivered = try {
            ShareDelivery.runWorker(applicationContext, outboxId)
        } catch (cancelled: CancellationException) {
            throw cancelled
        }
        if (!delivered && runAttemptCount < 1) return Result.retry()
        ShareDelivery.cleanup(applicationContext, outboxId)
        return Result.success()
    }
}
