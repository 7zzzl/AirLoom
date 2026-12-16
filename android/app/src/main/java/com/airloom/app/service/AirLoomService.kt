package com.airloom.app.service

import android.app.AlarmManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.Uri
import android.os.Build
import android.os.IBinder
import android.os.SystemClock
import android.provider.OpenableColumns
import android.util.Log
import androidx.core.content.ContextCompat
import com.airloom.app.BuildConfig
import com.airloom.app.data.FeedItem
import com.airloom.app.sync.BluetoothNearby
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
    private var networkChangeJob: Job? = null
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private var screenReceiver: BroadcastReceiver? = null

    override fun onCreate() {
        super.onCreate()
        isRunning = true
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
        registerNetworkWatcher()
        registerScreenWatcher()
        scope.launch(Dispatchers.IO) {
            AirLoomNotificationListener.ensureBound(this@AirLoomService)
        }
        scope.launch {
            while (isActive) {
                delay(30_000L)
                AirLoomNotificationListener.ensureBound(this@AirLoomService)
            }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_SHARE -> scope.launch { handleShare(intent) }
            ACTION_NEARBY -> NearbyLink.start(this, scope)
            ACTION_STOP -> {
                stopSelf()
                return START_NOT_STICKY
            }
            null -> {
                scope.launch {
                    runCatching { CoreHolder.ensureClient() }
                    CoreHolder.triggerFastReconnect()
                }
            }
        }
        return START_STICKY
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onTaskRemoved(rootIntent: Intent?) {
        super.onTaskRemoved(rootIntent)
        val app = applicationContext
        val pi = PendingIntent.getBroadcast(
            app,
            4210,
            Intent(app, ServiceRestartReceiver::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        runCatching {
            val am = app.getSystemService(AlarmManager::class.java)
            am?.setAndAllowWhileIdle(
                AlarmManager.ELAPSED_REALTIME_WAKEUP,
                SystemClock.elapsedRealtime() + 1_000L,
                pi,
            )
        }
        runCatching {
            ContextCompat.startForegroundService(app, Intent(app, AirLoomService::class.java))
        }.onFailure {
            runCatching { app.startService(Intent(app, AirLoomService::class.java)) }
        }
    }

    override fun onDestroy() {
        isRunning = false
        unregisterScreenWatcher()
        unregisterNetworkWatcher()
        networkChangeJob?.cancel()
        ClipboardBridge.stop()
        NearbyLink.stop()
        scope.launch { runCatching { CoreHolder.shutdown() } }
        super.onDestroy()
    }

    private fun registerNetworkWatcher() {
        val cm = getSystemService(ConnectivityManager::class.java) ?: return
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                scheduleNetworkAvailableProbe()
            }

            override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
                if (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
                    caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
                ) {
                    scheduleNetworkChangeProbe()
                }
            }

            override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
                scheduleNetworkChangeProbe()
            }

            override fun onLost(network: Network) {
                val active = cm.activeNetwork
                val caps = active?.let { cm.getNetworkCapabilities(it) }
                val hasInternet = caps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) == true
                if (!hasInternet) {
                    networkChangeJob?.cancel()
                    scope.launch { CoreHolder.onNetworkLost() }
                } else {
                    scheduleNetworkChangeProbe()
                }
            }
        }
        val request = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .build()
        runCatching {
            cm.registerNetworkCallback(request, callback)
            networkCallback = callback
        }.onFailure {
            Log.w(TAG, "registerNetworkCallback failed: ${it.message}")
        }
    }

    private fun unregisterNetworkWatcher() {
        val callback = networkCallback ?: return
        networkCallback = null
        runCatching {
            getSystemService(ConnectivityManager::class.java)?.unregisterNetworkCallback(callback)
        }
    }

    private fun registerScreenWatcher() {
        if (screenReceiver != null) return
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                CoreHolder.triggerFastReconnect()
                BluetoothNearby.onAppForeground()
                AirLoomNotificationListener.ensureBound(this@AirLoomService)
            }
        }
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_USER_PRESENT)
        }
        runCatching {
            ContextCompat.registerReceiver(this, receiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
            screenReceiver = receiver
        }.onFailure {
            Log.w(TAG, "registerScreenWatcher failed: ${it.message}")
        }
    }

    private fun unregisterScreenWatcher() {
        val receiver = screenReceiver ?: return
        screenReceiver = null
        runCatching { unregisterReceiver(receiver) }
    }

    private fun scheduleNetworkAvailableProbe() {
        networkChangeJob?.cancel()
        networkChangeJob = scope.launch {
            delay(200L)
            CoreHolder.onNetworkAvailable()
        }
    }

    private fun scheduleNetworkChangeProbe() {
        networkChangeJob?.cancel()
        networkChangeJob = scope.launch {
            delay(300L)
            CoreHolder.notifyNetworkChange()
        }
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
                runCatching {
                    startForeground(
                        NotificationHelper.SERVICE_NOTIFICATION_ID,
                        notification,
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
                    )
                }.onFailure { fallbackErr ->
                    Log.w(TAG, "fallback startForeground skipped: ${fallbackErr.message}")
                }
            }
        } else {
            runCatching {
                startForeground(NotificationHelper.SERVICE_NOTIFICATION_ID, notification)
            }.onFailure { err ->
                Log.w(TAG, "startForeground skipped: ${err.message}")
            }
        }
    }

    private suspend fun handleShare(intent: Intent) {
        val uris = intent.getStringArrayListExtra(EXTRA_URIS).orEmpty().map(Uri::parse)
        if (uris.isEmpty()) return
        val mode = intent.getStringExtra(EXTRA_MODE) ?: MODE_SEND
        runCatching { CoreHolder.ensureClient() }
        val shareDir = CoreHolder.transferStagingDir(this)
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
                try {
                    runCatching { CoreHolder.upload("share", file.name) }
                        .onFailure { failure ->
                            if (CoreHolder.isZeroTrafficBlock(failure)) {
                                Log.w(TAG, "send share paused by zero-traffic valve: ${failure.message}")
                            } else {
                                Log.w(TAG, "send share failed: ${failure.message}")
                            }
                        }
                } finally {
                    runCatching { file.delete() }
                }
            }
        }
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
        @Volatile
        var isRunning: Boolean = false
            private set
        val ACTION_SHARE = "${BuildConfig.APPLICATION_ID}.SHARE"
        val ACTION_STOP = "${BuildConfig.APPLICATION_ID}.STOP"
        val ACTION_NEARBY = "${BuildConfig.APPLICATION_ID}.NEARBY"
        const val EXTRA_URIS = "uris"
        const val EXTRA_MODE = "mode"
        const val MODE_COPY = "copy"
        const val MODE_SEND = "send"
    }
}
