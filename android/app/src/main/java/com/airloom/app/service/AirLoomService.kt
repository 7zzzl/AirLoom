package com.airloom.app.service

import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.Uri
import android.os.Build
import android.os.IBinder
import android.provider.OpenableColumns
import android.util.Log
import com.airloom.app.data.FeedItem
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.NearbyLink
import com.airloom.app.sync.NotificationHelper
import com.airloom.app.sync.ShizukuBridge
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.airloom_core.FfiImageTarget
import java.io.File

/** Long-lived connection keeper: core, clipboard polling, reconnect and share hand-off. */
class AirLoomService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var loop: Job? = null

    override fun onCreate() {
        super.onCreate()
        NotificationHelper.createChannels(this)
        startForegroundCompat("AirLoom 正在运行", "等待电脑连接")
        scope.launch {
            runCatching { CoreHolder.ensureClient() }
            NearbyLink.start(this@AirLoomService, scope)
            ClipboardBridge.start(this@AirLoomService, scope)
            if (com.airloom.app.data.AppSettings.get(this@AirLoomService).clipboardMode ==
                com.airloom.app.data.ClipboardMode.SHIZUKU
            ) {
                ClipboardBridge.grantViaShizuku(packageName)
            }
        }
        loop = scope.launch { reconnectLoop() }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_SHARE -> scope.launch { handleShare(intent) }
            ACTION_NEARBY -> NearbyLink.start(this, scope)
            ACTION_STOP -> {
                stopSelf()
                return START_NOT_STICKY
            }
        }
        updateNotification()
        return START_STICKY
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onDestroy() {
        loop?.cancel()
        NearbyLink.stop()
        scope.launch { runCatching { CoreHolder.shutdown() } }
        super.onDestroy()
    }

    private fun startForegroundCompat(title: String, text: String) {
        val notification = NotificationHelper.serviceNotification(this, title, text)
        val type = if (Build.VERSION.SDK_INT >= 34) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC or
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
        } else {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            runCatching {
                startForeground(
                    NotificationHelper.SERVICE_NOTIFICATION_ID,
                    notification,
                    type,
                )
            }.onFailure { err ->
                // On the very first launch the nearby-device runtime grants
                // may not exist yet; dataSync alone must still keep the
                // service alive until the user answers the permission prompt.
                Log.w(TAG, "combined foreground type rejected: ${err.message}")
                startForeground(
                    NotificationHelper.SERVICE_NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
                )
            }
        } else {
            startForeground(NotificationHelper.SERVICE_NOTIFICATION_ID, notification)
        }
    }

    private suspend fun reconnectLoop() {
        while (scope.isActive) {
            runCatching {
                if (CoreHolder.status.value?.peer?.online != true) {
                    val trusted = CoreHolder.trustedPeers()
                    if (trusted.isNotEmpty()) CoreHolder.reconnect()
                }
            }
            updateNotification()
            delay(15_000)
        }
    }

    private fun updateNotification() {
        val status = CoreHolder.status.value
        val peer = status?.peer
        val text = when {
            peer?.online == true -> "已连接 ${peer.deviceName} · ${peer.channelLabel}"
            else -> "等待电脑连接"
        }
        runCatching {
            val nm = getSystemService(android.app.NotificationManager::class.java)
            nm.notify(
                NotificationHelper.SERVICE_NOTIFICATION_ID,
                NotificationHelper.serviceNotification(this, "AirLoom 正在运行", text),
            )
        }
    }

    private suspend fun handleShare(intent: Intent) {
        val uris = intent.getStringArrayListExtra(EXTRA_URIS).orEmpty().map(Uri::parse)
        if (uris.isEmpty()) return
        val mode = intent.getStringExtra(EXTRA_MODE) ?: MODE_SEND
        runCatching { CoreHolder.ensureClient() }
        val shareDir = File(cacheDir, "share").apply { mkdirs() }
        for (uri in uris) {
            val name = displayName(uri) ?: "airloom-${System.currentTimeMillis()}"
            val mime = contentResolver.getType(uri).orEmpty()
            if (mode == MODE_COPY) {
                val bytes = withContext(Dispatchers.IO) {
                    contentResolver.openInputStream(uri)?.use { it.readBytes() }
                } ?: continue
                val format = ClipboardBridge.formatFromMime(mime)
                runCatching {
                    CoreHolder.ensureClient().sendClipboardImage(bytes, format, FfiImageTarget.CLIPBOARD, name)
                }.onSuccess {
                    CoreHolder.addFeed(
                        FeedItem(
                            kind = "clipboard",
                            title = "已复制到电脑剪贴板",
                            text = name,
                            source = "phone",
                        ),
                    )
                }.onFailure { Log.w(TAG, "copy share failed: ${it.message}") }
            } else {
                val file = withContext(Dispatchers.IO) { copyToShare(uri, shareDir, name) } ?: continue
                runCatching { CoreHolder.upload("share", file.name) }
                    .onSuccess {
                        CoreHolder.addFeed(
                            FeedItem(kind = "file", title = "已发送 ${file.name}", text = "发送到电脑", source = "phone"),
                        )
                    }
                    .onFailure { Log.w(TAG, "send share failed: ${it.message}") }
            }
        }
        NotificationHelper.notifySync(this, "AirLoom", "分享已完成")
    }

    private fun displayName(uri: Uri): String? = runCatching {
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) cursor.getString(0) else null
        }
    }.getOrNull()

    private fun copyToShare(uri: Uri, dir: File, preferredName: String): File? = runCatching {
        var name = preferredName.replace('/', '_')
        var file = File(dir, name)
        var i = 1
        while (file.exists()) {
            file = File(dir, "$i-$name")
            i++
        }
        contentResolver.openInputStream(uri)?.use { input -> file.outputStream().use { input.copyTo(it) } }
        file
    }.getOrNull()

    companion object {
        private const val TAG = "AirLoomService"
        const val ACTION_SHARE = "com.airloom.app.SHARE"
        const val ACTION_STOP = "com.airloom.app.STOP"
        const val ACTION_NEARBY = "com.airloom.app.NEARBY"
        const val EXTRA_URIS = "uris"
        const val EXTRA_MODE = "mode"
        const val MODE_COPY = "copy"
        const val MODE_SEND = "send"
    }
}
