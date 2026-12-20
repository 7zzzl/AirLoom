package com.airloom.app.service

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.os.UserManager
import android.util.Log
import androidx.core.content.ContextCompat
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import com.airloom.app.data.AppSettings
import com.airloom.app.sync.BluetoothNearby
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.NearbyLink
import com.airloom.app.sync.OfflineClipboardQueue
import com.airloom.app.sync.OfflineNotificationQueue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/**
 * One idempotent, notification-free background entry point.
 *
 * The process can come back from an alarm, a system broadcast, a WorkManager
 * job or a network change. None of those paths opens UI, a foreground service
 * or a persistent notification. The core is brought back with the normal
 * background policy, so the existing 5 minute / 1 minute sleep tiers keep
 * controlling Iroh.
 */
object BackgroundBootstrap {
    private const val TAG = "AirLoomBackground"
    private const val PERIODIC_WORK = "airloom_background_patrol"
    private const val WAKE_WORK = "airloom_background_wake"
    private const val WAKE_NETWORK_WORK = "airloom_background_wake_network"
    private const val PERIODIC_MINUTES = 20L
    private const val LISTENER_CHECK_MS = 3_000L
    private const val CLIENT_INIT_TIMEOUT_MS = 20_000L
    /** Android 热点开关会发送的受保护系统广播。 */
    private const val ACTION_TETHER_STATE_CHANGED = "android.net.conn.TETHER_STATE_CHANGED"
    private const val ACTION_WIFI_AP_STATE_CHANGED = "android.net.wifi.WIFI_AP_STATE_CHANGED"
    const val KEY_CLIPBOARD_MSG_ID = "clipboard_msg_id"
    private const val CLIPBOARD_OUTBOX_PREFIX = "airloom_clipboard_outbox_"

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val started = AtomicBoolean(false)
    private val lastListenerCheckMs = AtomicLong(-90_000L)
    private val initLock = Any()
    // B25: one in-flight cold-start kick. Concurrent callers (e.g. a burst of
    // notification callbacks) all join the same ensureClient+preload pass;
    // once it succeeds, the normal started branch only does the existing
    // LISTENER_CHECK_MS-throttled listener refresh.
    private val kickLock = Any()
    private var kickJob: Job? = null
    private val linksLock = Any()
    private val networkLock = Any()
    private val screenLock = Any()
    private val hotspotLock = Any()

    @Volatile
    private var networkCallback: ConnectivityManager.NetworkCallback? = null

    @Volatile
    private var networkWatcherThread: HandlerThread? = null

    @Volatile
    private var networkChangeJob: Job? = null

    @Volatile
    private var localLanChangeJob: Job? = null

    @Volatile
    private var hotspotReceiver: BroadcastReceiver? = null

    private val localNetworkCallbacks = mutableListOf<ConnectivityManager.NetworkCallback>()

    @Volatile
    private var lastTransport: Int = -1

    @Volatile
    private var screenReceiver: BroadcastReceiver? = null

    fun isUserUnlocked(context: Context): Boolean {
        val manager = context.getSystemService(UserManager::class.java) ?: return true
        return runCatching { manager.isUserUnlocked }.getOrDefault(true)
    }

    /**
     * Cheap, repeatable entry point. Safe to call from Application.onCreate,
     * broadcast receivers, alarms, the notification listener and UI callbacks.
     */
    fun ensureStarted(context: Context, reason: String) {
        val app = context.applicationContext
        if (!isUserUnlocked(app)) return

        if (started.get()) {
            ensureInProcessLinks(app, reason)
            if (CoreHolder.clientOrNull() == null) {
                kickCore(app, reason)
            } else {
                requestListenerCheck(app, reason)
            }
            return
        }

        var shouldKick = false
        synchronized(initLock) {
            if (!started.get()) {
                val attached = runCatching {
                    CoreHolder.attachIfNeeded(app)
                    CoreHolder.isAttached()
                }.onFailure {
                    Log.w(TAG, "attach failed ($reason): ${it.message}")
                }.getOrDefault(false)
                if (!attached) return

                runCatching { schedulePeriodic(app) }
                    .onFailure { Log.w(TAG, "periodic schedule failed ($reason): ${it.message}") }
                runCatching { registerNetworkWatcher(app) }
                    .onFailure { Log.w(TAG, "network watcher failed ($reason): ${it.message}") }
                runCatching { registerHotspotWatcher(app) }
                    .onFailure { Log.w(TAG, "hotspot watcher failed ($reason): ${it.message}") }
                if (started.compareAndSet(false, true)) shouldKick = true
            }
        }

        ensureInProcessLinks(app, reason)
        if (shouldKick) {
            kickCore(app, reason)
        } else if (CoreHolder.clientOrNull() == null) {
            kickCore(app, reason)
        } else {
            requestListenerCheck(app, reason)
        }
    }

    /** Suspends until the light core init has finished. Used by WorkManager. */
    suspend fun bootstrapNow(context: Context, reason: String) {
        val app = context.applicationContext
        if (!isUserUnlocked(app)) return
        ensureStarted(app, reason)
        runCatching {
            withTimeoutOrNull(CLIENT_INIT_TIMEOUT_MS) { CoreHolder.ensureClient() }
        }.onFailure { Log.w(TAG, "worker core init failed ($reason): ${it.message}") }
        ensureInProcessLinks(app, reason)
        preloadBackgroundState(app, reason)
        runCatching { AirLoomNotificationListener.ensureBound(app) }
            .onFailure { Log.w(TAG, "worker listener rebind failed ($reason): ${it.message}") }
    }

    /**
     * Starts or reuses the process-wide clipboard listener and near-field
     * links. The old foreground service used to own these; cold proxy
     * launches now initialize them through the normal background policy.
     */
    fun ensureInProcessLinks(context: Context, reason: String) {
        val app = context.applicationContext
        if (!isUserUnlocked(app)) return
        synchronized(linksLock) {
            runCatching { NearbyLink.start(app, scope) }
                .onFailure { Log.w(TAG, "nearby links failed ($reason): ${it.message}") }
            runCatching { ClipboardBridge.start(app, scope) }
                .onFailure { Log.w(TAG, "clipboard bridge failed ($reason): ${it.message}") }
        }
        registerScreenWatcher(app)
    }

    /** Called after Bluetooth permission is granted or when nearby UI becomes available. */
    fun wakeNearby(context: Context, reason: String) {
        val app = context.applicationContext
        ensureStarted(app, reason)
        if (!isUserUnlocked(app)) return
        scope.launch {
            ensureInProcessLinks(app, reason)
            CoreHolder.wakeIrohForForeground()
        }
    }

    fun scheduleWake(context: Context, reason: String, requireNetwork: Boolean) {
        val app = context.applicationContext
        if (!isUserUnlocked(app)) return
        val request = OneTimeWorkRequestBuilder<BackgroundWakeWorker>()
            .setInputData(workDataOf("reason" to reason))
            .apply {
                if (requireNetwork) {
                    setConstraints(
                        Constraints.Builder()
                            .setRequiredNetworkType(NetworkType.CONNECTED)
                            .build(),
                    )
                }
            }
            .build()
        WorkManager.getInstance(app).enqueueUniqueWork(
            if (requireNetwork) WAKE_NETWORK_WORK else WAKE_WORK,
            ExistingWorkPolicy.KEEP,
            request,
        )
    }

    /**
     * Durable, ordinary WorkManager retry for a text quick-proxy send that was
     * not acknowledged immediately. It carries no data in WorkManager; the
     * already-persisted outbox row is addressed by its message id and the
     * worker never asks for expedited execution or a foreground notification.
     */
    fun scheduleClipboardDelivery(context: Context, msgId: String) {
        val app = context.applicationContext
        if (msgId.isBlank() || !isUserUnlocked(app)) return
        runCatching {
            val request = OneTimeWorkRequestBuilder<ClipboardDeliveryWorker>()
                .setInputData(workDataOf(KEY_CLIPBOARD_MSG_ID to msgId))
                .setConstraints(
                    Constraints.Builder()
                        .setRequiredNetworkType(NetworkType.CONNECTED)
                        .build(),
                )
                .build()
            WorkManager.getInstance(app).enqueueUniqueWork(
                CLIPBOARD_OUTBOX_PREFIX + msgId,
                ExistingWorkPolicy.KEEP,
                request,
            )
        }.onFailure { Log.w(TAG, "clipboard outbox schedule failed: ${it.message}") }
    }

    private fun kickCore(app: Context, reason: String) {
        val job: Job
        synchronized(kickLock) {
            val running = kickJob
            // Includes the tiny lazy-before-start and cancelling windows: any
            // non-completed job is still the single owner of this cold start.
            if (running != null && !running.isCompleted) return
            // A concurrent caller may have observed client == null just before
            // the previous kick finished; avoid a redundant second init/preload
            // now that the core is already ready (throttled refresh only).
            if (CoreHolder.clientOrNull() != null) {
                requestListenerCheck(app, reason)
                return
            }
            val started = scope.launch(Dispatchers.IO, start = CoroutineStart.LAZY) {
                runCatching {
                    withTimeoutOrNull(CLIENT_INIT_TIMEOUT_MS) { CoreHolder.ensureClient() }
                }.onFailure { Log.w(TAG, "core init failed ($reason): ${it.message}") }
                ensureInProcessLinks(app, reason)
                preloadBackgroundState(app, reason)
                runCatching { AirLoomNotificationListener.ensureBound(app) }
                    .onFailure { Log.w(TAG, "listener rebind failed ($reason): ${it.message}") }
                lastListenerCheckMs.set(SystemClock.elapsedRealtime())
            }
            kickJob = started
            started.invokeOnCompletion {
                synchronized(kickLock) { if (kickJob === started) kickJob = null }
            }
            job = started
        }
        // start() is outside the lock; the lazy job is already kickJob, so
        // concurrent callers still coalesce while it is being dispatched.
        job.start()
    }

    private fun preloadBackgroundState(app: Context, reason: String) {
        runCatching { AppSettings.get(app).notifyWhitelist }
            .onFailure { Log.w(TAG, "whitelist load failed ($reason): ${it.message}") }
        runCatching { OfflineNotificationQueue.all(app) }
            .onFailure { Log.w(TAG, "notification queue load failed ($reason): ${it.message}") }
        runCatching { OfflineClipboardQueue.all(app) }
            .onFailure { Log.w(TAG, "clipboard queue load failed ($reason): ${it.message}") }
    }

    private fun requestListenerCheck(app: Context, reason: String) {
        val now = SystemClock.elapsedRealtime()
        val previous = lastListenerCheckMs.get()
        if (now - previous < LISTENER_CHECK_MS) return
        if (!lastListenerCheckMs.compareAndSet(previous, now)) return
        scope.launch {
            runCatching { AirLoomNotificationListener.ensureBound(app) }
                .onFailure { Log.w(TAG, "listener rebind failed ($reason): ${it.message}") }
        }
    }

    private fun schedulePeriodic(app: Context) {
        val request = PeriodicWorkRequestBuilder<BackgroundPatrolWorker>(
            PERIODIC_MINUTES,
            TimeUnit.MINUTES,
        ).build()
        WorkManager.getInstance(app).enqueueUniquePeriodicWork(
            PERIODIC_WORK,
            ExistingPeriodicWorkPolicy.KEEP,
            request,
        )
    }

    /**
     * Replaces the retired foreground service's network feedback with the same
     * three signals on a dedicated daemon thread: new default network, address
     * capability change, and default-network loss.
     */
    private fun registerNetworkWatcher(app: Context) {
        if (networkCallback != null) return
        synchronized(networkLock) {
            if (networkCallback != null) return
            val connectivity = app.getSystemService(ConnectivityManager::class.java) ?: return
            lastTransport = transportOf(connectivity.getNetworkCapabilities(connectivity.activeNetwork))
            val thread = HandlerThread("airloom-net-watch").apply {
                isDaemon = true
                start()
            }
            val handler = Handler(thread.looper)
            val callback = object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) {
                    handleNetwork(app, connectivity, network)
                    newNetworkAvailable(app)
                }

                override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
                    handleNetwork(app, connectivity, network)
                    if (capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
                        capabilities.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) ||
                        capabilities.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)
                    ) {
                        probeNetworkChange(app)
                    }
                }

                override fun onLinkPropertiesChanged(network: Network, linkProperties: android.net.LinkProperties) {
                    probeNetworkChange(app)
                }

                override fun onLost(network: Network) {
                    val active = connectivity.activeNetwork
                    val capabilities = connectivity.getNetworkCapabilities(active)
                    if (capabilities == null || !capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) {
                        networkChangeJob?.cancel()
                        networkChangeJob = null
                        scope.launch {
                            runCatching { CoreHolder.onNetworkLost() }
                                .onFailure { Log.w(TAG, "network lost handling failed: ${it.message}") }
                        }
                    } else {
                        probeNetworkChange(app)
                    }
                }
            }
            runCatching {
                connectivity.registerDefaultNetworkCallback(callback, handler)
                networkCallback = callback
                networkWatcherThread = thread
            }.onFailure {
                thread.quitSafely()
                throw it
            }
            // 默认网络之外的本地 Wi-Fi/以太网（例如电脑移动热点没有外网，
            // 或手机连着“已连接但无互联网”的热点）不会触发默认网络回调，
            // 这里额外监听对应传输类型，只刷新 LAN 地址而不打断 WFD。
            for (transport in intArrayOf(
                NetworkCapabilities.TRANSPORT_WIFI,
                NetworkCapabilities.TRANSPORT_ETHERNET,
            )) {
                val localCallback = object : ConnectivityManager.NetworkCallback() {
                    override fun onAvailable(network: Network) {
                        probeLocalLanChange()
                    }

                    override fun onLinkPropertiesChanged(
                        network: Network,
                        linkProperties: android.net.LinkProperties,
                    ) {
                        probeLocalLanChange()
                    }

                    override fun onLost(network: Network) {
                        probeLocalLanChange()
                    }
                }
                runCatching {
                    val request = NetworkRequest.Builder()
                        .addTransportType(transport)
                        .build()
                    connectivity.registerNetworkCallback(request, localCallback)
                    synchronized(networkLock) { localNetworkCallbacks.add(localCallback) }
                }.onFailure {
                    Log.w(TAG, "local network watcher($transport) failed: ${it.message}")
                }
            }
        }
    }

    /**
     * 监听手机个人热点开关/电脑移动热点状态变化。热点 AP 接口不是默认网络，
     * 必须靠系统热点广播主动触发 LAN 地址刷新与对端通告。
     */
    private fun registerHotspotWatcher(app: Context) {
        if (hotspotReceiver != null) return
        synchronized(hotspotLock) {
            if (hotspotReceiver != null) return
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(context: Context, intent: Intent) {
                    when (intent.action) {
                        ACTION_TETHER_STATE_CHANGED, ACTION_WIFI_AP_STATE_CHANGED ->
                            probeLocalLanChange()
                    }
                }
            }
            val filter = IntentFilter().apply {
                addAction(ACTION_TETHER_STATE_CHANGED)
                addAction(ACTION_WIFI_AP_STATE_CHANGED)
            }
            runCatching {
                ContextCompat.registerReceiver(
                    app,
                    receiver,
                    filter,
                    ContextCompat.RECEIVER_NOT_EXPORTED,
                )
                hotspotReceiver = receiver
            }.onFailure { Log.w(TAG, "hotspot watcher failed: ${it.message}") }
        }
    }

    /** 热点/本地接口变化去抖后刷新 LAN 地址（不重置 WFD）。 */
    private fun probeLocalLanChange() {
        localLanChangeJob?.cancel()
        localLanChangeJob = scope.launch {
            delay(400L)
            runCatching { CoreHolder.onLocalLanNetworkChanged() }
                .onFailure { Log.w(TAG, "local LAN change handling failed: ${it.message}") }
            // AP/DHCPv6 地址可能比热点广播稍晚下发，再做一次非破坏性补刷。
            delay(1_200L)
            runCatching { CoreHolder.onLocalLanNetworkChanged() }
                .onFailure { Log.w(TAG, "local LAN delayed refresh failed: ${it.message}") }
        }
    }

    private fun newNetworkAvailable(app: Context) {
        networkChangeJob?.cancel()
        networkChangeJob = scope.launch {
            delay(200L)
            runCatching { CoreHolder.onNetworkAvailable() }
                .onFailure { Log.w(TAG, "network available handling failed: ${it.message}") }
        }
    }

    private fun probeNetworkChange(app: Context) {
        networkChangeJob?.cancel()
        networkChangeJob = scope.launch {
            delay(300L)
            runCatching { CoreHolder.notifyNetworkChange() }
                .onFailure { Log.w(TAG, "network change handling failed: ${it.message}") }
        }
    }

    private fun handleNetwork(
        app: Context,
        connectivity: ConnectivityManager,
        network: Network,
    ) {
        val transport = transportOf(connectivity.getNetworkCapabilities(network))
        if (transport == -1) return
        val previous = lastTransport
        lastTransport = transport
        if (previous != -1 && previous != transport) {
            runCatching { scheduleWake(app, "network_change", requireNetwork = true) }
                .onFailure { Log.w(TAG, "network wake failed: ${it.message}") }
        }
    }

    private fun transportOf(capabilities: NetworkCapabilities?): Int {
        if (capabilities == null) return -1
        return when {
            capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> 1
            capabilities.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> 2
            capabilities.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> 3
            else -> -1
        }
    }

    /**
     * Screen-on / unlock wake moved from the retired foreground service. It
     * owns only this lightweight receiver registration (no polling and no
     * notification); the core still follows the usual sleep tiers.
     */
    private fun registerScreenWatcher(app: Context) {
        if (screenReceiver != null) return
        synchronized(screenLock) {
            if (screenReceiver != null) return
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(context: Context, intent: Intent) {
                    when (intent.action) {
                        Intent.ACTION_SCREEN_ON, Intent.ACTION_USER_PRESENT -> {
                            runCatching { CoreHolder.wakeIrohForForeground() }
                                .onFailure { Log.w(TAG, "screen wake failed: ${it.message}") }
                            runCatching { CoreHolder.triggerFastReconnect() }
                                .onFailure { Log.w(TAG, "screen reconnect failed: ${it.message}") }
                            runCatching { BluetoothNearby.onAppForeground() }
                                .onFailure { Log.w(TAG, "screen bluetooth wake failed: ${it.message}") }
                            runCatching { AirLoomNotificationListener.ensureBound(app) }
                                .onFailure { Log.w(TAG, "screen listener rebind failed: ${it.message}") }
                        }
                    }
                }
            }
            val filter = IntentFilter().apply {
                addAction(Intent.ACTION_SCREEN_ON)
                addAction(Intent.ACTION_USER_PRESENT)
            }
            runCatching {
                ContextCompat.registerReceiver(app, receiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
                screenReceiver = receiver
            }.onFailure { Log.w(TAG, "screen watcher failed: ${it.message}") }
        }
    }
}

class BackgroundWakeWorker(
    appContext: Context,
    params: WorkerParameters,
) : CoroutineWorker(appContext, params) {
    override suspend fun doWork(): Result {
        runCatching {
            BackgroundBootstrap.bootstrapNow(
                applicationContext,
                inputData.getString("reason") ?: "wake",
            )
        }.onFailure { Log.w("AirLoomBackground", "wake worker failed: ${it.message}") }
        return Result.success()
    }
}

class BackgroundPatrolWorker(
    appContext: Context,
    params: WorkerParameters,
) : CoroutineWorker(appContext, params) {
    override suspend fun doWork(): Result {
        runCatching {
            BackgroundBootstrap.bootstrapNow(applicationContext, "periodic_patrol")
        }.onFailure { Log.w("AirLoomBackground", "patrol worker failed: ${it.message}") }
        return Result.success()
    }
}
