package com.airloom.app.sync

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.location.LocationManager
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.MacAddress
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.net.wifi.WifiNetworkSpecifier
import android.net.wifi.p2p.WifiP2pConfig
import android.net.wifi.p2p.WifiP2pGroup
import android.net.wifi.p2p.WifiP2pInfo
import android.net.wifi.p2p.WifiP2pManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.util.Log
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.airloom_core.FfiWifiDirectOffer
import java.io.IOException
import java.net.ConnectException
import java.net.Inet4Address
import java.net.InetSocketAddress
import java.net.NoRouteToHostException
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import java.util.Locale
import java.util.concurrent.ExecutionException
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import java.util.concurrent.atomic.AtomicLong
import kotlin.coroutines.resume

/**
 * Phone side of the near-field links:
 *
 * * On-demand local Wi-Fi SoftAP join for images/files via
 *   [WifiNetworkSpecifier] + [ConnectivityManager.requestNetwork]. Sockets are
 *   created from the scoped [Network.getSocketFactory] so payload can never fall
 *   back to cellular, and the temporary network callback is unregistered as
 *   soon as the transfer ends, cancels, fails, or times out.
 * * The RFCOMM control link lives in [BluetoothNearby].
 */
object NearbyLink {
    private const val TAG = "AirLoomNearby"

    /**
     * Hard end-to-end budget for creating/joining the link, cleaning stale P2P
     * state and finishing the TCP handshake. Kept in lockstep with core's
     * ZERO_TRAFFIC_WAIT so Android can report a concrete failure before the
     * sending side gives up waiting.
     */
    private const val WFD_CONNECT_TIMEOUT = 32_000L
    private const val WFD_JOIN_TIMEOUT = WFD_CONNECT_TIMEOUT
    /** Keep the host hotspot alive for the full Windows client join window (24s). */
    private const val WFD_HOST_ACCEPT_TIMEOUT = 24_000L
    private const val TCP_HANDSHAKE_TIMEOUT = 5_000L
    /** Short DHCP/route settle window after `onAvailable`: retry each connect failure instead of waiting the big timeout. */
    private const val WFD_CONNECT_RETRIES = 8
    private const val WFD_CONNECT_RETRY_DELAY_MS = 400L
    /** Larger per-write allowance keeps weak-signal WFD transfers alive through short stalls. */
    private const val WFD_WRITE_TIMEOUT_MS = 30_000L
    private const val WFD_SOCKET_BUFFER = 1024 * 1024
    private const val WFD_IO_BUFFER = 512 * 1024
    /** 接收队列达到该水位时暂停读 socket，让 TCP 窗口把背压传回发送端。 */
    private const val WFD_RX_BACKPRESSURE_WATERMARK = 1_048_576UL
    private const val WFD_RX_BACKPRESSURE_POLL_MS = 8L
    private const val WFD_IDLE_TIMEOUT = 15_000L
    private const val SOFTAP_GATEWAY_FALLBACK = "192.168.137.1"
    private const val WFD_HOST_IP = "192.168.49.1"
    private const val WFD_HOST_PORT = 47822
    private const val WFD_GREETING = "AIRLOOM-WFD/1"
    /** awaitAction encoding: -1 success, -2 invocation threw, >=0 WifiP2pManager failure reason, null timeout. */
    private const val P2P_SUCCESS = -1
    private const val P2P_INVOKE_FAILED = -2

    /** How [closeWfd] releases the core's WFD slot for the tunnel being closed. */
    private enum class WfdCoreRelease {
        /** Socket EOF/error: wfdDetach(generation); stale generations are ignored. */
        DETACH,
        /** Explicit local radio teardown (stop/switch/peer abort/cancel): wfdReset(). */
        RESET,
        /** Core already cleared this exact generation (fatal receive error/stale feed). */
        NONE,
    }

    /**
     * B15/B26: one authenticated WFD socket, the core generation returned by
     * wfdAttach for it, and a single-thread writer executor dedicated to it.
     * Reader, writer, idle timer and teardown all carry this object's identity,
     * so a late old-socket result can never touch a newer connection.
     */
    private class WfdTunnel(val socket: Socket, writerIndex: Long) {
        /** Set once wfdAttach returns; 0UL means attach is still in flight. */
        @Volatile var generation: ULong = 0UL
        /** B26: a blocked write here can only stall writes for this socket. */
        val writer: ExecutorService = Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "airloom-wfd-writer-$writerIndex").apply { isDaemon = true }
        }
    }

    private var appContext: Context? = null
    private var scope: CoroutineScope? = null
    /** All ConnectivityManager callbacks run on this worker thread, never on the UI thread. */
    @Volatile private var callbackHandler: Handler? = null

    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    @Volatile private var activeNetwork: Network? = null
    private var pendingTimeout: Job? = null
    /** The only current WFD tunnel; null when there is no established socket. */
    @Volatile private var wfdTunnel: WfdTunnel? = null
    private val wfdSocket: Socket? get() = wfdTunnel?.socket
    private var wfdJob: Job? = null
    private var wfdIdle: Job? = null
    @Volatile private var wfdAttempt = 0L
    private val wfdLock = Any()
    /**
     * B15 reset race: serializes core-slot transitions (install -> wfdAttach ->
     * publish, and local-clear -> wfdDetach/wfdReset). It is deliberately
     * separate from [wfdLock]: wfdLock is only ever held for short local state
     * changes, never across an FFI call or a socket operation.
     *
     * Lock order is always wfdLifecycleLock before wfdLock; callbacks that may
     * re-enter NearbyLink synchronously must never be invoked with either lock
     * held (teardown side effects run after releasing wfdLifecycleLock).
     */
    private val wfdLifecycleLock = Any()
    /**
     * Teardown gate, guarded by [wfdLock]. While positive, no new tunnel may
     * be installed or attached (and host accept refuses new peers). Authoritative
     * RESET requests publish their ticket synchronously before their IO task is
     * queued; closeWfd keeps its ticket until *all* teardown side effects finish.
     */
    private var wfdTeardownPending = 0
    private val wfdConnectMutex = Mutex()
    @Volatile private var wfdSsid: String? = null
    @Volatile private var pendingSsid: String? = null
    @Volatile private var wfdStage: String = "尚未发起"
    private val wfdWriterSeq = AtomicLong(0L)

    // -- Android group-owner (P2P) state ------------------------------------------------
    @Volatile private var hostPreparing = false
    @Volatile private var hostGroupActive = false
    @Volatile private var hostServerSocket: ServerSocket? = null
    private var hostAcceptJob: Job? = null
    private var hostPrepareJob: Job? = null
    /** A stop/abort arrived while group setup was still in flight. */
    @Volatile private var hostStopRequested = false
    @Volatile private var hostOffer: FfiWifiDirectOffer? = null
    @Volatile private var hostBandLabel = "unknown"
    /** True when the current wfdSocket was accepted as the P2P group owner. */
    @Volatile private var wfdInboundHost = false
    @Volatile private var p2pManager: WifiP2pManager? = null
    @Volatile private var p2pChannel: WifiP2pManager.Channel? = null
    private val p2pLock = Any()
    private var p2pChannelToken: Any? = null
    @Volatile private var wfdJoinDeadlineNanos = 0L

    // -- WFD_METRICS --------------------------------------------------------------------
    @Volatile private var wfdSetupStartNanos = 0L
    @Volatile private var wfdTcpReadyAtNanos = 0L
    @Volatile private var wfdBandLabel = "unknown"
    @Volatile private var wfdMetricsLogged = false
    private val wfdBytesRead = AtomicLong(0)
    private val wfdBytesWritten = AtomicLong(0)
    /** Remote endpoint of the current/last established WFD tunnel (no secrets). */
    @Volatile private var wfdPeerIp: String? = null
    @Volatile private var lastWfdBytesSent = 0L
    @Volatile private var lastWfdBytesReceived = 0L
    @Volatile private var lastWfdPeerIp: String? = null
    @Volatile private var lastWfdClosedAtNanos = 0L
    @Volatile private var lastWfdReadyAtNanos = 0L

    fun start(context: Context, scope: CoroutineScope) {
        appContext = context.applicationContext
        this.scope = scope
        BluetoothNearby.start(context, scope)
    }

    fun stop() {
        BluetoothNearby.stop()
        // Done synchronously: a service stop must never leave the P2P group,
        // listening socket or offer behind if the coroutine scope is going away.
        disconnectWifiDirect()
        releaseSpecifierNetwork()
    }

    /**
     * Runs temporary-network teardown and state probing away from the UI thread.
     * ConnectivityManager binder calls and FFI calls must never block Compose.
     */
    private fun launchIo(block: suspend CoroutineScope.() -> Unit): Job? {
        val active = scope ?: return null
        return active.launch(Dispatchers.IO) { block() }
    }

    /**
     * Bounded cooperative wait for an in-flight WFD teardown/reset to publish
     * its side effects. Only lifecycle coroutines call this; data read/write
     * hot paths never wait here. Returns false if the bounded wait expires.
     */
    private suspend fun awaitWfdTeardownIdle(timeoutMs: Long = 2_000L): Boolean {
        val deadline = System.nanoTime() + timeoutMs * 1_000_000L
        while (true) {
            val pending = synchronized(wfdLock) { wfdTeardownPending }
            if (pending == 0) return true
            if (System.nanoTime() >= deadline) return false
            delay(20L)
        }
    }

    private fun isWfdTeardownPending(): Boolean = synchronized(wfdLock) { wfdTeardownPending > 0 }

    private fun releaseWfdTeardown() {
        synchronized(wfdLock) {
            if (wfdTeardownPending > 0) wfdTeardownPending--
            else Log.w(TAG, "WFD teardown gate underflow ignored")
        }
    }

    private fun ensureCallbackHandler(): Handler {
        callbackHandler?.let { return it }
        synchronized(wfdLock) {
            callbackHandler?.let { return it }
            val thread = HandlerThread("airloom-wfd-net").apply {
                isDaemon = true
                start()
            }
            return Handler(thread.looper).also { callbackHandler = it }
        }
    }

    /**
     * UI hook when the file card opens or a file is dragged in.
     * [forced] is reserved for a user's explicit zero-traffic choice: it pins
     * the WFD route so automatic LAN promotion cannot tear it down mid-setup.
     */
    fun prepareHighSpeed(forced: Boolean = false): Boolean {
        if (appContext == null) return false
        if (!preflightCheckOrReject(silent = false)) return false
        val client = CoreHolder.clientOrNull() ?: return false
        return if (forced) {
            client.prepareHighSpeedChannelForced()
        } else {
            client.prepareHighSpeedChannel()
        }
    }

    /**
     * Waits until the phone has accepted the desktop's authenticated Wi-Fi Direct
     * connection and attached that tunnel to the core. Starting an upload before
     * this point races the control-channel session switch and fails with
     * "no active peer session"; the warm-up request itself returns immediately.
     *
     * A failed first join (for example the desktop missed the 8 s association
     * window and immediately retried) tears down and reopens the Android group.
     * The gap between those two attempts must not end the wait: otherwise the
     * upload starts while the next group is still being prepared, and the core's
     * zero-traffic wait can observe a transient pending=false and give up before
     * the replacement tunnel attaches. Keep one wait across that gap and ask the
     * core to prepare again, with a small bounded number of auto restarts.
     *
     * Returns false only when the request was rejected, a restart cannot start,
     * or the bounded wait ends without an attached host tunnel.
     */
    suspend fun awaitHostTunnelReady(
        timeoutMs: Long = 32_000L,
        maxAutoRestarts: Int = 2,
        forced: Boolean = false,
        cancelled: () -> Boolean = { false },
    ): Boolean {
        val deadline = System.nanoTime() + timeoutMs * 1_000_000L
        var sawAttempt = false
        var restarts = 0
        var restartRequestedAt = 0L
        while (true) {
            if (cancelled()) return false
            val now = System.nanoTime()
            val activeTunnel = wfdTunnel
            val ready = wfdInboundHost &&
                activeTunnel != null &&
                activeTunnel.generation != 0UL &&
                activeTunnel.socket.isConnected &&
                !activeTunnel.socket.isClosed
            if (ready) {
                touchWfd(activeTunnel)
                return true
            }
            if (hostPreparing || hostGroupActive || activeTunnel != null) {
                sawAttempt = true
                restartRequestedAt = 0L
            } else if (sawAttempt) {
                if (restarts >= maxAutoRestarts) {
                    Log.w(TAG, "Wi-Fi Direct host wait gave up after $restarts automatic restarts")
                    return false
                }
                if (restartRequestedAt == 0L) {
                    restarts++
                    Log.i(TAG, "previous host attempt ended before attach; restarting Wi-Fi Direct ($restarts/$maxAutoRestarts)")
                    if (!prepareHighSpeed(forced)) return false
                    restartRequestedAt = now
                } else if (now - restartRequestedAt >= 1_500_000_000L) {
                    Log.w(TAG, "Wi-Fi Direct restart did not enter host preparation within 1.5s")
                    return false
                }
            }
            if (now >= deadline) return false
            delay(50L)
        }
    }

    /**
     * Checks whether Wi-Fi and required runtime state are enabled before asking
     * the desktop to open its SoftAP.
     */
    fun preflightCheckOrReject(silent: Boolean = false): Boolean {
        val context = appContext ?: return false
        // Hosting a P2P group works from Android 9 (API 28, legacy createGroup);
        // the legacy SoftAP-client path still requires Android 10 and rejects
        // itself in connectViaSpecifier with the same concrete reason.
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
            if (!silent) rejectWfd("WFD_UNSUPPORTED: 局部高速直连需要 Android 9 及以上系统")
            return false
        }
        val permissionProblem = networkPermissionProblem()
        if (permissionProblem != null) {
            if (!silent) rejectWfd("WFD_UNSUPPORTED: ${permissionProblem}，无法发起局部 Wi-Fi 直连")
            return false
        }
        if (!isWifiEnabled(context)) {
            if (!silent) {
                rejectWfd("WFD_UNSUPPORTED: 请先打开手机 Wi-Fi 开关（无需连接路由器）以使用零流量直连")
            }
            return false
        }
        CoreHolder.clientOrNull()?.let { client ->
            if (client.wifiDirectError()?.contains("请先打开手机 Wi-Fi") == true) {
                client.clearWifiDirectError()
            }
        }
        return true
    }

    /**
     * Probe whether the temporary Wi-Fi Direct tunnel is alive and reusable right now.
     * This is intentionally a pure in-memory check: it is called from UI click
     * handlers, so it must not touch ConnectivityManager, WifiManager or the core
     * lock. Stale teardown is deferred to the IO worker.
     */
    fun isWfdWarm(): Boolean {
        val sock = wfdSocket
        val net = activeNetwork
        val hostLink = wfdInboundHost
        if (sock == null || (!hostLink && net == null)) return false
        val socketAlive = sock.isConnected && !sock.isClosed
        val current = CoreHolder.status.value
        val coreReady = current?.wifiDirectActive == true || current?.channel == "wifi_direct"
        if (socketAlive && coreReady) {
            touchWfd()
            return true
        }
        Log.i(TAG, "stale WFD link cleaned up (sock=$socketAlive core=$coreReady)")
        // Reserve the reset gate before the IO task is queued: any offer/new
        // attach arriving after this point waits instead of overtaking cleanup.
        synchronized(wfdLock) {
            wfdAttempt++
            wfdTeardownPending++
        }
        val cleanup = launchIo {
            closeWfd(
                "stale wfd cleanup",
                failed = false,
                only = sock,
                releaseNetwork = true,
                coreRelease = WfdCoreRelease.RESET,
                resetReserved = true,
            )
        }
        if (cleanup == null) releaseWfdTeardown()
        return false
    }

    /** Extends the warm idle window after a file completes so sequential files reuse immediately. */
    fun touchAfterTransfer() {
        if (isWfdWarm()) {
            Log.i(TAG, "keeping Wi-Fi Direct warm for ${WFD_IDLE_TIMEOUT / 1000}s reuse")
            touchWfd()
        }
    }

    /**
     * Core asks Android to host a P2P group (Android is always the group owner so
     * it can request 5 GHz). Runs off the core callback thread; the shared budget
     * covers createGroup + credentials + peer accept + token handshake.
     */
    fun onWifiDirectPrepare() {
        val targetScope = scope ?: return
        if (hostPreparing || hostGroupActive) {
            Log.i(TAG, "ignoring redundant Wi-Fi Direct prepare (already hosting)")
            return
        }
        hostStopRequested = false
        hostPrepareJob = targetScope.launch(Dispatchers.IO) {
            // A previous stop/abort/reset is still finishing: do not create or
            // publish a new group that the old teardown could tear down.
            if (!awaitWfdTeardownIdle()) return@launch
            if (!preflightCheckOrReject(silent = false)) return@launch
            if (hostStopRequested) return@launch
            // Switching from the legacy SoftAP-client path to hosting: release the
            // old WifiNetworkSpecifier request/socket first so the radio is free.
            if (wfdSocket != null && !wfdInboundHost) {
                // Explicit local switch: force-clear the core slot through
                // wfdReset (the old SoftAP socket is being replaced, not read
                // to EOF).
                closeWfd(
                    "switch to Wi-Fi Direct host",
                    failed = false,
                    releaseNetwork = true,
                    expected = wfdTunnel,
                    exactTarget = true,
                    coreRelease = WfdCoreRelease.RESET,
                )
            } else {
                invalidateWfdAttempt()
                pendingTimeout?.cancel()
                pendingTimeout = null
                releaseSpecifierNetwork()
            }
            wfdConnectMutex.withLock {
                if (hostPreparing || hostGroupActive) return@withLock
                hostPreparing = true
                try {
                    startHostGroup()
                } catch (cancelled: CancellationException) {
                    if (hostGroupActive || hostStopRequested) {
                        // Local cancellation/switch of host preparation: no
                        // socket EOF drove this. Route it through the same
                        // serialized RESET teardown policy as every other local
                        // stop (reserves the gate, retires tunnel/group and
                        // clears the core slot under wfdLifecycleLock).
                        closeWfd(
                            "host prepare cancelled",
                            failed = false,
                            releaseNetwork = true,
                            coreRelease = WfdCoreRelease.RESET,
                        )
                    }
                    throw cancelled
                } catch (err: Exception) {
                    failHost("WFD_UNSUPPORTED: 创建 Wi-Fi Direct 群组异常：${err.message ?: err.javaClass.simpleName}")
                } finally {
                    hostPreparing = false
                }
            }
        }
    }

    /**
     * Publishes an authoritative local stop request in one wfdLock section:
     * invalidates in-flight attempts, records hostStopRequested, and reserves
     * the teardown gate before the IO reset task is queued. Returns false when
     * there is no WFD state to tear down (nothing was reserved).
     */
    private fun beginWfdStopRequest(hostStop: Boolean): Boolean {
        return synchronized(wfdLock) {
            wfdAttempt++
            if (hostStop && (hostPrepareJob?.isActive == true || hostPreparing || hostGroupActive)) {
                hostStopRequested = true
            }
            val active = wfdTunnel != null || networkCallback != null || hostServerSocket != null ||
                hostGroupActive || hostPreparing || hostPrepareJob?.isActive == true
            if (active) wfdTeardownPending++
            active
        }
    }

    /** Core's router stopped Wi-Fi Direct (LAN took over, router stop, cancel). */
    fun onWifiDirectStop(reason: String) {
        Log.i(TAG, "core requested Wi-Fi Direct stop: $reason")
        // Let an in-flight createGroup callback land; startHostGroup observes this
        // flag and removes any group it just created instead of adopting it.
        if (!beginWfdStopRequest(hostStop = true)) {
            pendingTimeout?.cancel()
            pendingTimeout = null
            return
        }
        pendingTimeout?.cancel()
        pendingTimeout = null
        // Explicit local stop is authoritative for whatever tunnel exists when
        // the IO worker runs: the gate reserved above blocks new installs (and
        // host accepts) until this RESET teardown has published all its effects.
        val cleanup = launchIo {
            closeWfd(
                "core stop: $reason",
                failed = false,
                releaseNetwork = true,
                coreRelease = WfdCoreRelease.RESET,
                resetReserved = true,
            )
        }
        if (cleanup == null) releaseWfdTeardown()
    }

    /** The peer sent an Abort signal; core already failed the local router state. */
    fun onWifiDirectPeerAbort(reason: String) {
        Log.i(TAG, "peer aborted Wi-Fi Direct: $reason")
        if (!beginWfdStopRequest(hostStop = true)) {
            pendingTimeout?.cancel()
            pendingTimeout = null
            return
        }
        pendingTimeout?.cancel()
        pendingTimeout = null
        // Do not call setWifiDirectFailed here: core would echo another Abort.
        val cleanup = launchIo {
            closeWfd(
                "peer abort: $reason",
                failed = false,
                releaseNetwork = true,
                coreRelease = WfdCoreRelease.RESET,
                resetReserved = true,
            )
        }
        if (cleanup == null) releaseWfdTeardown()
    }

    /** 电脑发来的临时热点凭据：用 WifiNetworkSpecifier 发起单次确认直连。 */
    fun onWifiDirectOffer(offer: FfiWifiDirectOffer) {
        val targetScope = scope ?: CoroutineScope(Dispatchers.IO)
        // Keep preflight and the system network request off the core callback
        // thread and off the UI thread. A slow Wi-Fi bind on either thread makes
        // the phone look frozen while the hotspot handshakes.
        targetScope.launch(Dispatchers.IO) {
            // Wait for any previous local stop/abort/reset to finish publishing
            // its teardown before a new offer registers a network or attaches.
            if (!awaitWfdTeardownIdle()) return@launch
            if (!preflightCheckOrReject(silent = false)) {
                return@launch
            }
            // While Android hosts its own P2P group an old peer's SoftAP offer
            // must not tear it down or compete for the Wi-Fi radio.
            if (hostPreparing || hostGroupActive || hostServerSocket != null) {
                Log.i(TAG, "ignoring incoming WFD offer while Android hosts a group")
                return@launch
            }
            if (isWfdWarm() && wfdSsid == offer.ssid) {
                touchWfd()
                return@launch
            }
            val alreadyConnectingSame = synchronized(wfdLock) {
                networkCallback != null && pendingSsid == offer.ssid
            }
            if (alreadyConnectingSame) {
                Log.i(TAG, "ignoring duplicate WFD offer for active request ssid=${offer.ssid}")
                return@launch
            }
            beginWfdMetrics()
            wfdJoinDeadlineNanos = System.nanoTime() + WFD_CONNECT_TIMEOUT * 1_000_000L
            wfdConnectMutex.withLock {
                if (isWfdWarm() && wfdSsid == offer.ssid) {
                    touchWfd()
                    return@withLock
                }
                val stillConnectingSame = synchronized(wfdLock) {
                    networkCallback != null && pendingSsid == offer.ssid
                }
                if (stillConnectingSame) {
                    return@withLock
                }
                val attempt = synchronized(wfdLock) { ++wfdAttempt }
                connectViaSpecifier(offer, attempt, allowBssid = true, bssidFallbackRemaining = true)
            }
        }
    }

    /** Releases the temporary SoftAP when a transfer fails/cancels or is aborted. */
    fun releaseAfterTransfer() {
        val activeSock = wfdSocket
        val staleIdleCallback = synchronized(wfdLock) {
            networkCallback != null && pendingTimeout == null && activeSock == null
        }
        // Only tear down an active socket, a host group, or an already settled
        // callback without a pending retry dialog; never abort a freshly started
        // requestNetwork.
        if (activeSock == null && !hostGroupActive && !staleIdleCallback) return
        Log.i(TAG, "releasing Wi-Fi Direct after transfer finished")
        invalidateWfdAttempt()
        pendingTimeout?.cancel()
        pendingTimeout = null
        val target = wfdTunnel
        launchIo {
            closeWfd(
                "transfer finished",
                failed = false,
                releaseNetwork = true,
                expected = target,
                exactTarget = true,
            )
        }
    }

    /** User cancelled the waiting overlay: stop requesting the temporary link. */
    fun cancelWait() {
        val reserved = synchronized(wfdLock) {
            if (networkCallback == null && wfdTunnel == null && hostServerSocket == null &&
                !hostGroupActive && !hostPreparing
            ) {
                false
            } else {
                wfdAttempt++
                wfdTeardownPending++
                true
            }
        }
        if (!reserved) return
        pendingTimeout?.cancel()
        pendingTimeout = null
        hostPrepareJob?.cancel()
        hostPrepareJob = null
        val cleanup = launchIo {
            closeWfd(
                "用户已取消局部直连",
                failed = true,
                releaseNetwork = true,
                coreRelease = WfdCoreRelease.RESET,
                resetReserved = true,
            )
        }
        if (cleanup == null) releaseWfdTeardown()
    }

    @SuppressLint("MissingPermission")
    private suspend fun connectViaSpecifier(
        offer: FfiWifiDirectOffer,
        attempt: Long,
        allowBssid: Boolean = true,
        bssidFallbackRemaining: Boolean = false,
    ) {
        val context = appContext ?: return
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            failWfd("WFD_UNSUPPORTED: 局部高速直连需要 Android 10 及以上系统")
            return
        }
        val cm = context.getSystemService(ConnectivityManager::class.java)
        if (cm == null) {
            failWfd("WFD_UNSUPPORTED: 系统网络服务不可用")
            return
        }
        val releasedPrev = releaseSpecifierNetwork()
        if (releasedPrev) {
            // Give ConnectivityManager a synchronized 350ms cooldown after unregisterNetworkCallback
            // so rapid cold restarts never collide with the previous WifiNetworkSpecifier.
            delay(350L)
        }
        if (attempt != wfdAttempt) return

        val parsedBssid = if (allowBssid) {
            offer.bssid
                ?.trim()
                ?.takeIf { it.isNotEmpty() }
                ?.let { raw -> runCatching { MacAddress.fromString(raw) }.getOrNull() }
        } else {
            null
        }
        val usingBssid = parsedBssid != null

        val request = try {
            val specifierBuilder = WifiNetworkSpecifier.Builder()
                .setSsid(offer.ssid)
                .setWpa2Passphrase(offer.passphrase)
            if (parsedBssid != null) {
                specifierBuilder.setBssid(parsedBssid)
            }
            val specifier = specifierBuilder.build()
            NetworkRequest.Builder()
                .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .setNetworkSpecifier(specifier)
                .build()
        } catch (err: Exception) {
            failWfd("热点凭证无效（SSID=${offer.ssid}）：${err.message}")
            return
        }

        pendingTimeout?.cancel()
        wfdStage = if (usingBssid) {
            "已创建热点规格（定向 BSSID 快速搜索中）"
        } else {
            "已创建热点规格（等待系统 Wi-Fi 确认弹窗）"
        }
        pendingTimeout = scope?.launch(Dispatchers.IO) {
            delay(WFD_JOIN_TIMEOUT)
            val expired = synchronized(wfdLock) {
                if (attempt != wfdAttempt || wfdSocket != null) {
                    false
                } else {
                    wfdAttempt++
                    true
                }
            }
            if (expired) {
                Log.w(TAG, "WifiNetworkSpecifier timed out after ${WFD_JOIN_TIMEOUT}ms (stage=$wfdStage)")
                failWfd("等待连接热点 ${offer.ssid} 超时（${WFD_CONNECT_TIMEOUT / 1000} 秒未完成；阶段：$wfdStage）${vpnHint(context)}")
            }
        }

        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                runCatching {
                    if (attempt != wfdAttempt) return
                    activeNetwork = network
                    pendingTimeout?.cancel()
                    pendingTimeout = null
                    // Do not bind the whole process to the temporary hotspot: the
                    // tunnel socket is already created from this Network's socket
                    // factory, and a process-wide bind reroutes iroh/BLE control and
                    // UI network probes through an internet-less SoftAP.
                    val link = runCatching { cm.getLinkProperties(network) }.getOrNull()
                    val authority = resolveGatewayIp(cm, network, offer.hostIp)
                    val ifName = link?.interfaceName
                    val dhcpGw = readDhcpServerAddress(link)
                    wfdStage = "已连入局部网络(${ifName ?: "wifi"})，正在握手中 ${authority}:${offer.port}"
                    Log.i(
                        TAG,
                        "WifiNetworkSpecifier available: network=$network if=$ifName gateway=$authority " +
                            "dhcp=$dhcpGw routes=[${link?.routes?.joinToString { it.toString() } ?: ""}] " +
                            "bssid=$usingBssid",
                    )
                    verifyDataLink(network, authority, offer, attempt)
                }.onFailure { err ->
                    // 回调运行在 HandlerThread 上，任何未捕获异常都会直接导致进程闪退。
                    Log.e(
                        TAG,
                        "WifiNetworkSpecifier onAvailable 回调异常: ${err.javaClass.simpleName}: ${err.message}",
                        err,
                    )
                    runCatching {
                        failWfd("连接热点后初始化失败：${err.message ?: err.javaClass.simpleName}")
                    }
                }
            }

            override fun onUnavailable() {
                runCatching {
                    if (attempt != wfdAttempt) return
                    if (usingBssid && bssidFallbackRemaining) {
                        Log.i(TAG, "WifiNetworkSpecifier with BSSID $parsedBssid unavailable; falling back to SSID-only")
                        wfdStage = "定向 BSSID 未命中，正在回退常规热点搜索"
                        pendingTimeout?.cancel()
                        pendingTimeout = null
                        scope?.launch(Dispatchers.IO) {
                            wfdConnectMutex.withLock {
                                val nextAttempt = synchronized(wfdLock) {
                                    if (attempt != wfdAttempt || wfdSocket != null) {
                                        null
                                    } else {
                                        ++wfdAttempt
                                    }
                                } ?: return@withLock
                                connectViaSpecifier(
                                    offer = offer,
                                    attempt = nextAttempt,
                                    allowBssid = false,
                                    bssidFallbackRemaining = false,
                                )
                            }
                        }
                        return
                    }
                    wfdStage = "系统回调热点不可用或用户拒绝（onUnavailable）"
                    Log.i(TAG, "WifiNetworkSpecifier unavailable (user cancelled or SSID not found)")
                    failWfd("未接入热点 ${offer.ssid}（用户取消或系统未搜到热点；阶段：$wfdStage）")
                }.onFailure { err ->
                    Log.e(
                        TAG,
                        "WifiNetworkSpecifier onUnavailable 回调异常: ${err.javaClass.simpleName}: ${err.message}",
                        err,
                    )
                    runCatching {
                        failWfd("未接入热点 ${offer.ssid}（系统回调异常：${err.message ?: err.javaClass.simpleName}）")
                    }
                }
            }

            override fun onLost(network: Network) {
                runCatching {
                    if (activeNetwork == network) {
                        Log.i(TAG, "WifiNetworkSpecifier network lost")
                        closeWfd(
                            "临时直连热点已断开",
                            failed = true,
                            releaseNetwork = true,
                            expected = wfdTunnel,
                            exactTarget = true,
                        )
                    }
                }.onFailure { err ->
                    Log.w(
                        TAG,
                        "WifiNetworkSpecifier onLost 回调异常: ${err.javaClass.simpleName}: ${err.message}",
                    )
                }
            }
        }

        synchronized(wfdLock) {
            if (attempt != wfdAttempt) return
            pendingSsid = offer.ssid
            networkCallback = callback
        }
        val dispatchRequest = {
            if (attempt == wfdAttempt) {
                runCatching {
                    // Deliver every callback on our own HandlerThread. Without an
                    // explicit Handler some OEM builds dispatch Wi-Fi handover
                    // callbacks on the app's main thread, which freezes the UI.
                    cm.requestNetwork(request, callback, ensureCallbackHandler())
                    Log.i(TAG, "requested WifiNetworkSpecifier for ssid=${offer.ssid} bssid=${parsedBssid?.toString() ?: "none"} callbackHandler=airloom-wfd-net")
                }.onFailure { err ->
                    synchronized(wfdLock) {
                        if (networkCallback === callback) {
                            networkCallback = null
                            pendingSsid = null
                        }
                    }
                    failWfd("发起系统热点连接失败：${err.message}")
                }
            }
        }
        dispatchRequest()
    }

    /**
     * Android 11 (API 30) 起才提供 LinkProperties.getDhcpServerAddress()。
     * 低版本或系统查询异常时返回 null，由调用方回退到默认路由网关。
     */
    private fun readDhcpServerAddress(link: LinkProperties?): String? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return null
        return runCatching { link?.dhcpServerAddress?.hostAddress }
            .getOrNull()
            ?.takeIf { it.isNotBlank() }
    }

    private fun defaultIpv4Gateway(link: LinkProperties?): String? = link?.routes
        ?.firstOrNull { it.isDefaultRoute && it.gateway is Inet4Address }
        ?.gateway
        ?.hostAddress
        ?.takeIf { it.isNotBlank() }

    private fun resolveGatewayIp(
        cm: ConnectivityManager,
        network: Network,
        offerHostIp: String,
    ): String {
        val link = runCatching { cm.getLinkProperties(network) }.getOrNull()
        readDhcpServerAddress(link)?.let { return it }
        defaultIpv4Gateway(link)?.let { return it }
        return offerHostIp.takeIf { it.isNotBlank() } ?: SOFTAP_GATEWAY_FALLBACK
    }

    private fun releaseSpecifierNetwork(): Boolean {
        val context = appContext ?: return false
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return false
        val cb = synchronized(wfdLock) {
            val prev = networkCallback
            networkCallback = null
            activeNetwork = null
            pendingSsid = null
            prev
        } ?: return false
        runCatching { cm.unregisterNetworkCallback(cb) }
            .onFailure { Log.d(TAG, "unregisterNetworkCallback: ${it.message}") }
        return true
    }

    private fun verifyDataLink(
        network: Network,
        authority: String,
        offer: FfiWifiDirectOffer,
        attempt: Long,
    ) {
        val context = appContext ?: return
        val client = CoreHolder.clientOrNull() ?: return
        scope?.launch(Dispatchers.IO) {
            if (attempt != wfdAttempt) return@launch
            // Only replace the tunnel that was current when this attempt began.
            // A newer attempt must never be closed by this coroutine.
            val previous = wfdTunnel
            if (previous != null) {
                val replaced = closeWfd(
                    "replaced",
                    failed = false,
                    releaseNetwork = false,
                    expected = previous,
                    exactTarget = true,
                )
                if (!replaced) return@launch
            }
            if (attempt != wfdAttempt) return@launch
            var rawSocket: Socket? = null
            var candidate: WfdTunnel? = null
            var targetIp = authority
            try {
                val cm = context.getSystemService(ConnectivityManager::class.java)
                // Wait briefly for DHCP address/route on the fresh SoftAP interface,
                // retrying every 400ms instead of burning the whole handshake timeout.
                var lastErr: Exception? = null
                var lastErrorDetail = "未尝试连接"
                var connectedSocket: Socket? = null
                for (retry in 0 until WFD_CONNECT_RETRIES) {
                    if (attempt != wfdAttempt) break
                    if (System.nanoTime() >= wfdJoinDeadlineNanos) break
                    if (cm != null) {
                        targetIp = resolveGatewayIp(cm, network, offer.hostIp)
                    }
                    val handshakeDeadline = minOf(
                        wfdJoinDeadlineNanos,
                        System.nanoTime() + TCP_HANDSHAKE_TIMEOUT * 1_000_000L,
                    )
                    val socket = network.socketFactory.createSocket()
                    rawSocket = socket
                    try {
                        // The factory socket is already scoped to this Network; bind it
                        // once more explicitly so the kernel fwmark can never fall back.
                        runCatching { network.bindSocket(socket) }
                        socket.connect(
                            InetSocketAddress(targetIp, offer.port.toInt()),
                            remainingMillis(handshakeDeadline),
                        )
                        connectedSocket = socket
                        lastErr = null
                        break
                    } catch (err: Exception) {
                        lastErr = err
                        lastErrorDetail = describeSocketError(err)
                        Log.w(
                            TAG,
                            "WFD connect attempt ${retry + 1}/$WFD_CONNECT_RETRIES to $targetIp:${offer.port} " +
                                "failed: $lastErrorDetail (${err.javaClass.simpleName}: ${err.message})",
                        )
                        runCatching { socket.close() }
                        rawSocket = null
                        if (retry < WFD_CONNECT_RETRIES - 1 && System.nanoTime() < wfdJoinDeadlineNanos) {
                            delay(WFD_CONNECT_RETRY_DELAY_MS)
                        }
                    }
                }
                if (connectedSocket == null) {
                    Log.w(
                        TAG,
                        "WFD connect failed after $WFD_CONNECT_RETRIES attempts: gateway=$targetIp " +
                            "port=${offer.port} last=$lastErrorDetail cause=${lastErr?.message}",
                    )
                }
                val socket = connectedSocket
                    ?: throw IllegalStateException("TCP 连接失败（$targetIp:${offer.port}，$lastErrorDetail）", lastErr)
                val handshakeDeadline = minOf(
                    wfdJoinDeadlineNanos,
                    System.nanoTime() + TCP_HANDSHAKE_TIMEOUT * 1_000_000L,
                )
                val output = socket.getOutputStream()
                output.write(offer.token.toByteArray())
                output.flush()
                val input = socket.getInputStream()
                val greeting = StringBuilder()
                while (greeting.length < 32) {
                    socket.soTimeout = remainingMillis(handshakeDeadline)
                    val next = input.read()
                    if (next < 0) break
                    greeting.append(next.toChar())
                    if (next == '\n'.code) break
                }
                check(greeting.trim() == "AIRLOOM-WFD/1") { "unexpected greeting" }
                // B15 reset race: install -> wfdAttach -> publish is one
                // lifecycle transaction. A RESET teardown (even one requested
                // while attach is in flight) is serialized by wfdLifecycleLock,
                // and the teardown gate rejects installs while a reset owns the
                // core slot. No FFI call is made while holding wfdLock.
                val tunnel = WfdTunnel(socket, wfdWriterSeq.incrementAndGet())
                var attachRejected: Exception? = null
                synchronized(wfdLifecycleLock) {
                    var superseded: WfdTunnel? = null
                    val accepted = synchronized(wfdLock) {
                        if (attempt != wfdAttempt || wfdTeardownPending > 0) {
                            false
                        } else {
                            socket.soTimeout = 0
                            runCatching {
                                socket.tcpNoDelay = true
                                socket.sendBufferSize = WFD_SOCKET_BUFFER
                                socket.receiveBufferSize = WFD_SOCKET_BUFFER
                            }
                            val prior = wfdTunnel
                            if (prior != null && prior !== tunnel) superseded = prior
                            wfdTunnel = tunnel
                            wfdSsid = offer.ssid
                            wfdInboundHost = false
                            wfdPeerIp = runCatching { socket.inetAddress?.hostAddress }
                                .getOrNull()?.substringBefore('%') ?: targetIp
                            wfdBytesRead.set(0)
                            wfdBytesWritten.set(0)
                            wfdTcpReadyAtNanos = System.nanoTime()
                            wfdBandLabel = bandLabel(offer.frequencyMhz.toInt())
                            wfdAttempt++
                            true
                        }
                    }
                    if (!accepted) {
                        runCatching { socket.close() }
                        Log.i(TAG, "SoftAP attempt superseded; discarded socket")
                        return@launch
                    }
                    candidate = tunnel
                    rawSocket = null
                    superseded?.let { prior ->
                        // Narrow race: a different tunnel appeared between the
                        // pre-close and the acceptance check. Retire only that old
                        // one locally; the new wfdAttach replaces the core slot.
                        retireTunnel(prior)
                        wfdIdle?.cancel()
                        wfdIdle = null
                        wfdJob?.cancel()
                        wfdJob = null
                    }
                    // B15/B16: wfdAttach returns the core generation for THIS socket
                    // and throws on late rejection (router already Off / no offer).
                    // Cleanup/closeWfd for a rejection runs AFTER this synchronized
                    // block: re-entering closeWfd here would keep its FFI and
                    // callback-capable side effects under the outer lifecycle lock.
                    val generation = try {
                        client.wfdAttach(offer.token, false)
                    } catch (err: Exception) {
                        attachRejected = err
                        null
                    }
                    if (generation != null) {
                        tunnel.generation = generation
                        val stillCurrent = synchronized(wfdLock) {
                            wfdTunnel === tunnel && wfdTeardownPending == 0
                        }
                        if (!stillCurrent) {
                            // Stop/teardown was requested while wfdAttach was in
                            // flight. Detach only this call's generation; the
                            // waiting authoritative RESET will clear pending Offer
                            // state and every shared teardown side effect.
                            runCatching { client.wfdDetach(generation) }
                            synchronized(wfdLock) {
                                if (wfdTunnel === tunnel) {
                                    wfdTunnel = null
                                    wfdSsid = null
                                }
                            }
                            retireTunnel(tunnel)
                            return@launch
                        }
                        touchWfd(tunnel)
                        Log.i(TAG, "SoftAP data tunnel ready on $network via $targetIp:${offer.port}")
                        startWfdReader(tunnel, client)
                    }
                }
                val rejectError = attachRejected
                if (rejectError != null) {
                    val detail = rejectError.message ?: rejectError.javaClass.simpleName
                    Log.w(TAG, "Wi-Fi Direct attach rejected: $detail")
                    invalidateWfdAttempt()
                    closeWfd(
                        "wfdAttach rejected: $detail",
                        failed = false,
                        releaseNetwork = true,
                        expected = tunnel,
                        exactTarget = true,
                        coreRelease = WfdCoreRelease.NONE,
                    )
                    return@launch
                }
            } catch (cancelled: CancellationException) {
                val tunnel = candidate
                if (tunnel != null) {
                    if (wfdTunnel === tunnel) {
                        closeWfd(
                            "cancelled",
                            failed = false,
                            releaseNetwork = true,
                            expected = tunnel,
                            exactTarget = true,
                        )
                    } else {
                        retireTunnel(tunnel)
                    }
                } else {
                    runCatching { rawSocket?.close() }
                }
                throw cancelled
            } catch (err: Exception) {
                val tunnel = candidate
                if (tunnel != null) {
                    if (wfdTunnel === tunnel) {
                        val msg = "已连上热点但 TCP 握手失败（网关 $targetIp:${offer.port}：${err.message ?: "连接异常"}）${vpnHint(context)}"
                        Log.w(TAG, msg, err)
                        invalidateWfdAttempt()
                        closeWfd(msg, failed = true, releaseNetwork = true, expected = tunnel, exactTarget = true)
                    } else {
                        retireTunnel(tunnel)
                    }
                } else {
                    runCatching { rawSocket?.close() }
                    if (attempt == wfdAttempt) {
                        val msg = "已连上热点但 TCP 握手失败（网关 $targetIp:${offer.port}：${err.message ?: "连接异常"}）${vpnHint(context)}"
                        Log.w(TAG, msg, err)
                        invalidateWfdAttempt()
                        val target = wfdTunnel
                        closeWfd(msg, failed = true, releaseNetwork = true, expected = target, exactTarget = true)
                    }
                }
            }
        }
    }

    private fun remainingMillis(deadlineNanos: Long): Int {
        val remaining = (deadlineNanos - System.nanoTime()) / 1_000_000L
        return remaining.coerceIn(1L, Int.MAX_VALUE.toLong()).toInt()
    }

    /** Maps socket failures to the errno-style labels that immediately identify the cause. */
    private fun describeSocketError(err: Throwable): String {
        val msg = err.message.orEmpty().uppercase()
        return when {
            err is SocketTimeoutException || msg.contains("TIMEDOUT") || msg.contains("TIMEOUT") -> "ETIMEDOUT"
            msg.contains("ENETUNREACH") || err is NoRouteToHostException -> "ENETUNREACH"
            msg.contains("EHOSTUNREACH") -> "EHOSTUNREACH"
            msg.contains("ECONNREFUSED") || err is ConnectException -> "ECONNREFUSED"
            msg.contains("ECONNRESET") -> "ECONNRESET"
            err is UnknownHostException -> "EUNKNOWNHOST"
            err is IOException -> "EIO"
            else -> err.javaClass.simpleName.ifBlank { "ERROR" }
        }
    }

    private fun startWfdReader(tunnel: WfdTunnel, client: uniffi.airloom_core.AirLoomClient) {
        val reader = scope?.launch(Dispatchers.IO) {
            var unexpected = false
            try {
                val input = tunnel.socket.getInputStream()
                val buf = ByteArray(WFD_IO_BUFFER)
                while (isActive) {
                    if (wfdTunnel !== tunnel) break
                    while (
                        isActive && wfdTunnel === tunnel && tunnel.generation != 0UL &&
                        client.wfdRxBackpressured(tunnel.generation, WFD_RX_BACKPRESSURE_WATERMARK)
                    ) {
                        delay(WFD_RX_BACKPRESSURE_POLL_MS)
                    }
                    if (!isActive || wfdTunnel !== tunnel) break
                    val n = input.read(buf)
                    if (n < 0) break
                    if (n == 0) continue
                    if (wfdTunnel !== tunnel) break
                    wfdBytesRead.addAndGet(n.toLong())
                    val accepted = try {
                        // B15: feed only with the generation returned for this
                        // exact socket.
                        client.wfdReceive(tunnel.generation, buf.copyOf(n))
                    } catch (err: Exception) {
                        // Matching-generation fatal feed error: the core has
                        // already cleared exactly this generation and raised
                        // its failure state. Only retire the local tunnel; do
                        // not detach/reset or report the failure a second time.
                        Log.w(TAG, "Wi-Fi Direct frame rejected: ${err.message}")
                        closeWfd(
                            "receive error: ${err.message ?: err.javaClass.simpleName}",
                            failed = false,
                            releaseNetwork = true,
                            expected = tunnel,
                            exactTarget = true,
                            coreRelease = WfdCoreRelease.NONE,
                        )
                        return@launch
                    }
                    if (!accepted) {
                        // Ok(false): the core ignored bytes for a stale
                        // generation. A late old reader can never touch a
                        // newer tunnel. If this tunnel is still current, the
                        // core has already cleared it, so end quietly.
                        if (wfdTunnel === tunnel) {
                            closeWfd(
                                "core released generation",
                                failed = false,
                                releaseNetwork = true,
                                expected = tunnel,
                                exactTarget = true,
                                coreRelease = WfdCoreRelease.NONE,
                            )
                        }
                        return@launch
                    }
                    touchWfd(tunnel)
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (err: Exception) {
                unexpected = true
                Log.i(TAG, "SoftAP read ended: ${err.message}")
            } finally {
                // Socket EOF/error teardown is scoped to this exact tunnel and
                // its generation. closeWfd uses wfdDetach(generation); a stale
                // reader returns immediately without touching a new socket.
                closeWfd(
                    "socket closed",
                    failed = unexpected,
                    releaseNetwork = true,
                    expected = tunnel,
                    exactTarget = true,
                )
            }
        }
        synchronized(wfdLock) {
            if (wfdTunnel === tunnel) {
                wfdJob = reader
            } else {
                reader?.cancel()
            }
        }
    }

    /** Core -> phone encrypted WFD frame. Guarantees socket I/O never hits the main thread. */
    fun onWfdChunk(data: ByteArray) {
        val tunnel = wfdTunnel ?: return
        val socket = tunnel.socket
        // B26: the task captures its own tunnel and runs on that tunnel's
        // dedicated single-thread executor. A blocked write can only stall this
        // socket's writer; reconnect creates a fresh executor.
        val writeNow = Runnable {
            synchronized(socket) {
                if (wfdTunnel === tunnel) {
                    val out = socket.getOutputStream()
                    var offset = 0
                    val step = WFD_IO_BUFFER
                    var written = 0
                    while (offset < data.size) {
                        if (wfdTunnel !== tunnel) break
                        val count = minOf(step, data.size - offset)
                        out.write(data, offset, count)
                        offset += count
                        written += count
                    }
                    out.flush()
                    if (written > 0) {
                        wfdBytesWritten.addAndGet(written.toLong())
                    }
                }
            }
        }
        var writeError: Throwable? = null
        var pending: Future<*>? = null
        try {
            pending = tunnel.writer.submit(writeNow)
            pending.get(WFD_WRITE_TIMEOUT_MS, TimeUnit.MILLISECONDS)
        } catch (err: Throwable) {
            writeError = when (err) {
                is ExecutionException -> err.cause ?: err
                is TimeoutException -> IOException("SoftAP write timed out after ${WFD_WRITE_TIMEOUT_MS}ms")
                else -> err
            }
        }
        if (writeError != null) {
            // A retired tunnel/executor, or an old task finishing after a newer
            // connection was installed, must never report a failure for, or
            // close, the new socket.
            if (wfdTunnel !== tunnel) return
            pending?.cancel(true)
            val cls = writeError::class.java.simpleName.ifBlank { "Throwable" }
            val detail = writeError.message?.takeIf { it.isNotBlank() } ?: writeError.toString()
            Log.w(TAG, "SoftAP write failed ($cls): $detail", writeError)
            // Close this socket, shutdownNow this tunnel's writer (drops queued
            // writes and interrupts the blocked one) and detach only the
            // captured generation from the core.
            closeWfd(
                "write($cls): $detail",
                failed = true,
                releaseNetwork = true,
                expected = tunnel,
                exactTarget = true,
            )
            return
        }
        if (wfdTunnel === tunnel) {
            touchWfd(tunnel)
        }
    }

    /**
     * Renews only the live WFD tunnel's idle lease while the core is making
     * real progress hashing a file for this tunnel. Called on the FFI heartbeat
     * thread; a completed/failed/cancelled hash stops issuing callbacks, and a
     * retired tunnel fails the identity check in [touchWfd].
     */
    fun touchWfdForCore() = touchWfd(wfdTunnel)

    private fun touchWfd(tunnel: WfdTunnel? = wfdTunnel) {
        if (tunnel == null) return
        synchronized(wfdLock) {
            if (wfdTunnel !== tunnel) return
            wfdIdle?.cancel()
            wfdIdle = scope?.launch(Dispatchers.IO) {
                delay(WFD_IDLE_TIMEOUT)
                if (wfdTunnel === tunnel) {
                    Log.i(TAG, "Wi-Fi Direct idle for ${WFD_IDLE_TIMEOUT / 1000}s, releasing")
                    closeWfd(
                        "idle timeout",
                        failed = false,
                        releaseNetwork = true,
                        expected = tunnel,
                        exactTarget = true,
                    )
                }
            }
        }
    }

    private fun retireTunnel(tunnel: WfdTunnel) {
        // shutdownNow drops queued writes and interrupts the running writer;
        // closing this tunnel's socket unblocks a write stuck in the kernel.
        tunnel.writer.shutdownNow()
        runCatching { tunnel.socket.close() }
    }

    /**
     * B15/B26 teardown for one tunnel identity. Old reader/writer callbacks pass
     * their captured [WfdTunnel] via [expected]; if a newer tunnel is current the
     * call returns false before touching anything. Normal EOF/errors release the
     * core with wfdDetach(captured generation); only explicit local stop/switch/
     * peer abort/cancel use wfdReset(). [WfdCoreRelease.NONE] is for a core that
     * already cleared this exact generation. Returns true when this call owned
     * (or legitimately observed no) active tunnel and performed the teardown.
     *
     * B15 reset race: local-clear + core release run inside wfdLifecycleLock,
     * serialized with install -> wfdAttach -> publish. The teardown gate is held
     * from that same wfdLock validation until every shared side effect below is
     * published; RESET callers that queue an IO task reserve it synchronously at
     * request time and pass [resetReserved]. No new tunnel can install/attach
     * while it is held, so an old RESET can never clear a newer generation.
     */
    private fun closeWfd(
        reason: String,
        failed: Boolean,
        only: Socket? = null,
        releaseNetwork: Boolean = false,
        expected: WfdTunnel? = null,
        exactTarget: Boolean = false,
        coreRelease: WfdCoreRelease = WfdCoreRelease.DETACH,
        resetReserved: Boolean = false,
    ): Boolean {
        var teardownTicket = resetReserved
        var reportFailure = failed
        var tunnel: WfdTunnel? = null
        var client: uniffi.airloom_core.AirLoomClient? = null
        try {
            val proceed = synchronized(wfdLifecycleLock) {
                var ok = false
                tunnel = synchronized(wfdLock) {
                    val current = wfdTunnel
                    if (only != null && current?.socket !== only) {
                        null
                    } else if ((expected != null || exactTarget) && current !== expected) {
                        null
                    } else {
                        ok = true
                        wfdIdle?.cancel()
                        wfdIdle = null
                        wfdJob?.cancel()
                        wfdJob = null
                        if (current != null) {
                            // Make the tunnel unreachable for new writers/readers
                            // before touching the core or the old socket.
                            wfdTunnel = null
                            wfdSsid = null
                        }
                        if (coreRelease == WfdCoreRelease.RESET && !teardownTicket) {
                            // Inline authoritative reset (switch/stop/host-prepare
                            // cancel): invalidate old client attempts too.
                            wfdAttempt++
                            wfdTeardownPending++
                            teardownTicket = true
                        }
                        if (!teardownTicket) {
                            // EOF/error/rejected-attach teardown: keep this gate
                            // until teardownHostGroup/releaseSpecifierNetwork etc.
                            // finish so no new connection is hurt by them.
                            wfdTeardownPending++
                            teardownTicket = true
                        }
                        current
                    }
                }
                if (ok) {
                    tunnel?.let { retireTunnel(it) }
                    client = CoreHolder.clientOrNull()
                    when (coreRelease) {
                        WfdCoreRelease.DETACH -> {
                            val activeTunnel = tunnel
                            if (activeTunnel != null) {
                                val generation = activeTunnel.generation
                                if (generation != 0UL) {
                                    val detached = runCatching { client?.wfdDetach(generation) ?: false }
                                        .getOrDefault(false)
                                    // Stale generation: the core has already dropped it
                                    // (fatal feed error/replacement/local reset). Do not
                                    // report another failure for it.
                                    if (!detached) reportFailure = false
                                }
                            }
                        }
                        WfdCoreRelease.RESET -> {
                            // Local stop/switch/peer abort/cancel: global reset is
                            // serialized with attach and the gate is still held.
                            runCatching { client?.wfdReset() }
                        }
                        WfdCoreRelease.NONE -> reportFailure = false
                    }
                }
                ok
            }
            if (!proceed) return false
            // Shared side effects run after releasing wfdLifecycleLock: they may
            // synchronously re-enter NearbyLink callbacks on another thread. The
            // teardown gate stays held until all of them have been published.
            logWfdMetrics(reason, force = failed)
            teardownHostGroup()
            if (reportFailure) {
                runCatching { client?.setWifiDirectFailed(reason) }
            }
            if (releaseNetwork) {
                releaseSpecifierNetwork()
            }
            return true
        } finally {
            if (teardownTicket) releaseWfdTeardown()
        }
    }

    private fun disconnectWifiDirect() {
        invalidateWfdAttempt()
        pendingTimeout?.cancel()
        pendingTimeout = null
        hostPrepareJob?.cancel()
        hostPrepareJob = null
        if (wfdSocket == null && networkCallback == null && hostServerSocket == null &&
            !hostGroupActive && !hostPreparing
        ) {
            return
        }
        // Explicit local radio teardown (also used by stop()).
        closeWfd(
            "stopped",
            failed = false,
            releaseNetwork = true,
            coreRelease = WfdCoreRelease.RESET,
        )
    }

    // -- Android P2P group owner (host) ------------------------------------------------

    /**
     * Creates the Wi-Fi Direct group and waits (inside the shared timeout budget) for
     * the peer's TCP connection + one-time token handshake.
     */
    private suspend fun startHostGroup() {
        val context = appContext ?: return failHost("WFD_CREATE_FAILED: 近场直连启动失败，请稍后重试")
        val client = CoreHolder.clientOrNull() ?: return failHost("WFD_CREATE_FAILED: 近场直连启动失败，请稍后重试")
        Log.i(TAG, "P2P_DIAG ${p2pDiagnostics(context)}")
        val permission = p2pPermissionProblem(context)
        if (permission != null) {
            return failHost(
                "WFD_CREATE_FAILED: $permission [stage=P2P_PERMISSION; ${p2pDiagnostics(context)}]",
            )
        }
        beginWfdMetrics()
        val deadline = System.nanoTime() + WFD_CONNECT_TIMEOUT * 1_000_000L
        val offer = CoreHolder.createWifiDirectOffer(WFD_HOST_IP, WFD_HOST_PORT)
            ?: return failHost("WFD_CREATE_FAILED: 近场直连启动失败，请稍后重试")
        offer.port = WFD_HOST_PORT.toUShort()
        var pair = p2pManagerAndChannel(context, refresh = true)
            ?: return failHost(
                "WFD_CREATE_FAILED: 近场直连启动失败，请确认已开启 Wi-Fi 与“附近设备”权限后重试 " +
                    "[stage=P2P_CHANNEL; ${p2pDiagnostics(context)}]",
            )
        var manager = pair.first
        var channel = pair.second
        // Android 10 initializes its P2P service asynchronously; give the fresh
        // channel a short settle window before inspecting stale groups.
        delay(150L)
        var group = cleanupStaleP2pGroup(manager, channel)
        if (group == null) {
            // Continue with a fresh channel after cleanup. Some OEM Wi-Fi
            // stacks invalidate the old listener/channel when a group is removed.
            p2pManagerAndChannel(context, refresh = true)?.let {
                manager = it.first
                channel = it.second
            }
            // Give the framework time to finish releasing the old interface
            // after the removeGroup callback before asking it to create again.
            delay(400L)
            val outcome = createP2pGroup(context, manager, channel, offer, deadline)
            manager = outcome.manager
            channel = outcome.channel
            val createError = outcome.error
            if (createError != null) {
                invalidateP2pChannel(manager, channel)
                return failHost(createError)
            }
            if (hostStopRequested) {
                hostGroupActive = true
                teardownHostGroup()
                throw CancellationException("Wi-Fi Direct host stop requested")
            }
            hostGroupActive = true
        } else {
            hostGroupActive = true
            Log.i(
                TAG,
                "reusing existing local Wi-Fi Direct group ssid=${group.networkName} " +
                    "freq=${group.frequency} band=${bandLabel(group.frequency)}",
            )
        }
        // createGroup's ActionListener fires before the framework has actually
        // started the hotspot. During that window requestGroupInfo can return
        // no group and requestConnectionInfo can still report isGroupOwner=false.
        // Never fall back to the locally generated placeholder offer: its SSID
        // and passphrase are not the credentials of the system-created group.
        // Wait until the real group is the active GO with its own credentials.
        var readyGroup: WifiP2pGroup? = null
        var readyInfo: WifiP2pInfo? = null
        var readiness = "group=false; info=false"
        while (remainingMs(deadline) > 0L) {
            if (hostStopRequested) {
                teardownHostGroup()
                throw CancellationException("Wi-Fi Direct host stop requested")
            }
            val probeBudget = remainingMs(deadline)
            val candidateGroup = awaitGroupInfo(manager, channel, minOf(probeBudget, 600L))
            val candidateInfo = awaitConnectionInfo(manager, channel, remainingMs(deadline).coerceAtLeast(0L))
            val name = candidateGroup?.networkName.orEmpty()
            val hasPassphrase = !candidateGroup?.passphrase.isNullOrBlank()
            val frequencyNow = candidateGroup?.frequency ?: 0
            val ownerAddress = candidateInfo?.groupOwnerAddress?.hostAddress.orEmpty()
            val activeGo = candidateInfo?.groupFormed == true && candidateInfo.isGroupOwner
            readiness = "group=${candidateGroup != null}; networkName=${name.isNotBlank()}; " +
                "hasPassphrase=$hasPassphrase; frequency=$frequencyNow; " +
                "groupIsOwner=${candidateGroup?.isGroupOwner}; infoFormed=${candidateInfo?.groupFormed}; " +
                "infoIsOwner=${candidateInfo?.isGroupOwner}; ownerIp=${ownerAddress.ifBlank { "none" }}"
            if (candidateGroup != null && name.isNotBlank() && hasPassphrase && frequencyNow > 0 &&
                activeGo && ownerAddress.isNotBlank() && ownerAddress != "0.0.0.0"
            ) {
                readyGroup = candidateGroup
                readyInfo = candidateInfo
                break
            }
            delay(120L)
        }
        val activeGroup = readyGroup
        val activeInfo = readyInfo
        if (activeGroup == null || activeInfo == null) {
            val diagnostic = "stage=P2P_GROUP_READY; $readiness; ${p2pDiagnostics(context)}"
            Log.w(TAG, "P2P_DIAG group did not become ready: $diagnostic")
            return failHost(
                "WFD_CREATE_FAILED: Wi-Fi Direct 建组后热点未就绪，请确认已开启 Wi-Fi 与定位并重试 [$diagnostic]",
            )
        }
        if (hostStopRequested) {
            teardownHostGroup()
            throw CancellationException("Wi-Fi Direct host stop requested")
        }
        // Publish only the credentials read back from the active system group.
        val ssid = activeGroup.networkName.orEmpty()
        val passphrase = activeGroup.passphrase.orEmpty()
        val ownerIp = activeInfo.groupOwnerAddress.hostAddress.orEmpty()
        val frequency = activeGroup.frequency
        offer.ssid = ssid
        offer.passphrase = passphrase
        offer.hostIp = ownerIp
        offer.frequencyMhz = frequency.toUInt()
        offer.port = WFD_HOST_PORT.toUShort()
        activeGroup.owner?.deviceAddress
            ?.takeIf { it.isNotBlank() && it != "02:00:00:00:00:00" }
            ?.let { offer.bssid = it }
        hostOffer = offer
        hostBandLabel = bandLabel(frequency)
        CoreHolder.updateWifiDirectOffer(offer)
        Log.i(
            TAG,
            "Wi-Fi Direct group ready ssid=${offer.ssid} ownerIp=${offer.hostIp} port=$WFD_HOST_PORT " +
                "freq=${offer.frequencyMhz} bssid=${offer.bssid ?: "unknown"} band=$hostBandLabel",
        )
        if (remainingMs(deadline) <= 0L) {
            return failHost("WFD_TIMEOUT: ${WFD_CONNECT_TIMEOUT / 1000} 秒内未能完成 Wi-Fi Direct 建组（band=$hostBandLabel）")
        }
        val server = try {
            ServerSocket().apply {
                reuseAddress = true
                bind(InetSocketAddress("0.0.0.0", WFD_HOST_PORT))
            }
        } catch (err: Exception) {
            return failHost("WFD_UNSUPPORTED: 无法监听 $WFD_HOST_PORT（${err.message ?: err.javaClass.simpleName}）")
        }
        hostServerSocket = server
        if (hostStopRequested) {
            teardownHostGroup()
            throw CancellationException("Wi-Fi Direct host stop requested")
        }
        val acceptDeadline = maxOf(
            deadline,
            System.nanoTime() + WFD_HOST_ACCEPT_TIMEOUT * 1_000_000L,
        )
        val acceptJob = scope?.launch(Dispatchers.IO) { runHostAcceptLoop(offer, client, acceptDeadline) }
        if (acceptJob == null) {
            return failHost("WFD_UNSUPPORTED: 后台作用域不可用")
        }
        hostAcceptJob = acceptJob
        val published = CoreHolder.publishWifiDirectOffer(offer)
        if (!published) {
            return failHost("WFD_UNSUPPORTED: 无法发送 Wi-Fi Direct 凭证（LAN/蓝牙/iroh 控制通道均不可用）")
        }
        Log.i(
            TAG,
            "Wi-Fi Direct credentials published over control channel " +
                "(ssid=${offer.ssid} ip=${offer.hostIp} band=$hostBandLabel)",
        )
    }

    private data class P2pCreateOutcome(
        val manager: WifiP2pManager,
        val channel: WifiP2pManager.Channel,
        val error: String?,
    )

    /**
     * Reuses a real group-owner session left by an interrupted AirLoom attempt,
     * or removes a stale/client group and waits for the framework callback.
     * The platform's own createGroup path can generate SSID/passphrase/band;
     * reusing our local GO keeps those real credentials intact across retries.
     */
    private suspend fun cleanupStaleP2pGroup(
        manager: WifiP2pManager,
        channel: WifiP2pManager.Channel,
    ): WifiP2pGroup? {
        val existing = awaitGroupInfo(manager, channel, 800L)
        if (existing != null) {
            val hasCredentials = !existing.networkName.isNullOrBlank() &&
                !existing.passphrase.isNullOrBlank()
            Log.i(
                TAG,
                "pre-prepare P2P group: owner=${existing.isGroupOwner} " +
                    "freq=${existing.frequency} band=${bandLabel(existing.frequency)} " +
                    "hasCredentials=$hasCredentials ssid=${existing.networkName}",
            )
            if (existing.isGroupOwner && hasCredentials) {
                Log.i(TAG, "pre-prepare P2P: reusing local group-owner session")
                return existing
            }
        }
        val removeCode = awaitAction(1_500L) { listener ->
            runCatching { manager.removeGroup(channel, listener) }
                .onFailure { Log.w(TAG, "removeGroup before prepare threw: ${it.message}") }
        }
        Log.i(
            TAG,
            "pre-prepare P2P cleanup: hadGroup=${existing != null}, " +
                "remove=${removeCode?.let { p2pFailureName(it) } ?: "timeout"}",
        )
        // Give the driver a release window after the removeGroup callback
        // before asking it to create a fresh group on the same interface.
        delay(400L)
        return null
    }

    @SuppressLint("NewApi")
    private suspend fun createP2pGroup(
        context: Context,
        initialManager: WifiP2pManager,
        initialChannel: WifiP2pManager.Channel,
        offer: FfiWifiDirectOffer,
        deadline: Long,
    ): P2pCreateOutcome {
        var manager = initialManager
        var channel = initialChannel
        val errors = mutableListOf<String>()
        fun finish(error: String?): P2pCreateOutcome = P2pCreateOutcome(manager, channel, error)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            // Let the platform choose SSID, passphrase and band first. A
            // pre-seeded 5 GHz config fails with ERROR on many OEM stacks when
            // station mode is active; requestGroupInfo below reads the real
            // credentials generated by the framework. Only fall back to an
            // explicit 2.4 GHz request when the standard API fails.
            val attempts = listOf(
                Triple("标准无频段限制", 0, false),
                Triple("2.4GHz", WifiP2pConfig.GROUP_OWNER_BAND_2GHZ, true),
            )
            for ((index, attempt) in attempts.withIndex()) {
                val remaining = remainingMs(deadline)
                if (remaining <= 0L) break
                val budget = minOf(remaining, 10_000L)
                val code = if (attempt.third) {
                    createGroupWithConfig(manager, channel, offer, attempt.second, budget)
                } else {
                    awaitAction(budget) { listener -> manager.createGroup(channel, listener) }
                }
                when (code) {
                    P2P_SUCCESS -> {
                        Log.i(
                            TAG,
                            "Wi-Fi Direct group created (strategy=${attempt.first}, " +
                                "requestedBand=${attempt.second}, msLeft=${remainingMs(deadline)})",
                        )
                        return finish(null)
                    }
                    null -> errors += "${attempt.first} 超时"
                    else -> errors += "${attempt.first} 失败(${p2pFailureName(code)})"
                }
                Log.w(TAG, "createGroup ${attempt.first} failed: ${errors.last()}")
                if (code == WifiP2pManager.P2P_UNSUPPORTED || code == WifiP2pManager.NO_SERVICE_REQUESTS) {
                    break
                }
                if (index < attempts.lastIndex) {
                    // ERROR/BUSY often means this cached channel or a partial
                    // group is stale. Drop the channel and reinitialize before
                    // the next strategy instead of reusing a dead channel.
                    if (code == WifiP2pManager.ERROR || code == WifiP2pManager.BUSY || code == P2P_INVOKE_FAILED) {
                        invalidateP2pChannel(manager, channel)
                        val fresh = p2pManagerAndChannel(context, refresh = true)
                        if (fresh != null) {
                            manager = fresh.first
                            channel = fresh.second
                            delay(400L)
                        } else {
                            errors += "通道重建失败"
                            break
                        }
                    }
                    if (remainingMs(deadline) > 1_200L) {
                        val removeCode = awaitAction(1_500L) { listener ->
                            runCatching { manager.removeGroup(channel, listener) }
                        }
                        Log.i(
                            TAG,
                            "createGroup fallback cleanup: remove=" +
                                (removeCode?.let { p2pFailureName(it) } ?: "timeout"),
                        )
                        delay(400L)
                    }
                }
            }
            val allUnsupported = errors.isNotEmpty() &&
                errors.all { "P2P_UNSUPPORTED" in it }
            val locationHint = if (isSystemLocationDisabled(context)) {
                "；检测到系统定位已关闭，部分系统会限制近场直连，请开启定位后重试"
            } else {
                ""
            }
            val diagnostic = "stage=P2P_CREATE_GROUP; " +
                "attempts=${errors.joinToString(" | ")}; ${p2pDiagnostics(context)}"
            Log.w(TAG, "P2P_DIAG create failed: $diagnostic")
            val message = if (allUnsupported) {
                "WFD_UNSUPPORTED: 当前系统或设备不支持 Wi-Fi Direct 近场直连 [$diagnostic]"
            } else {
                "WFD_CREATE_FAILED: 近场直连启动失败，可能受当前系统或 Wi-Fi 限制$locationHint [$diagnostic]"
            }
            return finish(message)
        }
        val code = awaitAction(remainingMs(deadline)) { listener -> manager.createGroup(channel, listener) }
        return if (code == P2P_SUCCESS) {
            Log.i(TAG, "Wi-Fi Direct group created (Android 9 default band)")
            finish(null)
        } else {
            val p2pUnsupported = code == WifiP2pManager.P2P_UNSUPPORTED || code == WifiP2pManager.NO_SERVICE_REQUESTS
            finish(
                if (p2pUnsupported) {
                    "WFD_UNSUPPORTED: 当前系统或设备不支持 Wi-Fi Direct 近场直连"
                } else {
                    "WFD_CREATE_FAILED: 近场直连启动失败，可能受当前系统或 Wi-Fi 限制"
                },
            )
        }
    }

    @SuppressLint("NewApi")
    private suspend fun createGroupWithConfig(
        manager: WifiP2pManager,
        channel: WifiP2pManager.Channel,
        offer: FfiWifiDirectOffer,
        band: Int,
        timeoutMs: Long,
    ): Int? {
        val config = try {
            WifiP2pConfig.Builder()
                .setNetworkName(offer.ssid)
                .setPassphrase(offer.passphrase)
                .setGroupOperatingBand(band)
                .build()
        } catch (err: Exception) {
            Log.w(TAG, "Wi-Fi P2P config rejected for band=$band: ${err.message}")
            return P2P_INVOKE_FAILED
        }
        return awaitAction(timeoutMs) { listener -> manager.createGroup(channel, config, listener) }
    }

    /**
     * Bridges one WifiP2pManager action callback to a coroutine with a bounded
     * wait. Returns [P2P_SUCCESS], a manager failure reason, [P2P_INVOKE_FAILED],
     * or null on timeout. Cancellation propagates untouched.
     */
    private suspend fun awaitAction(
        timeoutMs: Long,
        block: (WifiP2pManager.ActionListener) -> Unit,
    ): Int? {
        if (timeoutMs <= 0L) return null
        return withTimeoutOrNull(timeoutMs) {
            suspendCancellableCoroutine<Int> { cont ->
                val listener = object : WifiP2pManager.ActionListener {
                    override fun onSuccess() {
                        if (cont.isActive) cont.resume(P2P_SUCCESS)
                    }

                    override fun onFailure(reason: Int) {
                        if (cont.isActive) cont.resume(reason)
                    }
                }
                try {
                    block(listener)
                } catch (err: Exception) {
                    Log.w(TAG, "P2P action invocation failed: ${err.message}")
                    if (cont.isActive) cont.resume(P2P_INVOKE_FAILED)
                }
            }
        }
    }

    private suspend fun awaitGroupInfo(
        manager: WifiP2pManager,
        channel: WifiP2pManager.Channel,
        timeoutMs: Long,
    ): WifiP2pGroup? {
        if (timeoutMs <= 0L) return null
        return withTimeoutOrNull(timeoutMs) {
            suspendCancellableCoroutine<WifiP2pGroup?> { cont ->
                try {
                    manager.requestGroupInfo(channel) { group ->
                        if (cont.isActive) cont.resume(group)
                    }
                } catch (err: Exception) {
                    Log.w(TAG, "requestGroupInfo failed: ${err.message}")
                    if (cont.isActive) cont.resume(null)
                }
            }
        }
    }

    private suspend fun awaitConnectionInfo(
        manager: WifiP2pManager,
        channel: WifiP2pManager.Channel,
        timeoutMs: Long,
    ): WifiP2pInfo? {
        if (timeoutMs <= 0L) return null
        return withTimeoutOrNull(timeoutMs) {
            suspendCancellableCoroutine<WifiP2pInfo?> { cont ->
                try {
                    manager.requestConnectionInfo(channel) { info ->
                        if (cont.isActive) cont.resume(info)
                    }
                } catch (err: Exception) {
                    Log.w(TAG, "requestConnectionInfo failed: ${err.message}")
                    if (cont.isActive) cont.resume(null)
                }
            }
        }
    }

    /**
     * Returns the cached P2P channel unless [refresh] is requested. A channel
     * can silently die when Wi-Fi/P2P restarts; retries therefore initialize a
     * fresh one and old callbacks are ignored via the unique token.
     */
    private fun p2pManagerAndChannel(
        context: Context,
        refresh: Boolean = false,
    ): Pair<WifiP2pManager, WifiP2pManager.Channel>? {
        if (!refresh) {
            synchronized(p2pLock) {
                val existingManager = p2pManager
                val existingChannel = p2pChannel
                if (existingManager != null && existingChannel != null) return existingManager to existingChannel
            }
        }
        return try {
            val manager = context.applicationContext.getSystemService(WifiP2pManager::class.java) ?: return null
            val token = Any()
            val listener = WifiP2pManager.ChannelListener {
                Log.w(TAG, "WifiP2pManager channel disconnected; dropping cached channel")
                synchronized(p2pLock) {
                    if (p2pChannelToken === token) {
                        p2pManager = null
                        p2pChannel = null
                        p2pChannelToken = null
                    }
                }
            }
            val channel = manager.initialize(
                context.applicationContext,
                Looper.getMainLooper(),
                listener,
            ) ?: return null
            synchronized(p2pLock) {
                p2pManager = manager
                p2pChannel = channel
                p2pChannelToken = token
            }
            manager to channel
        } catch (err: Exception) {
            Log.w(TAG, "WifiP2pManager initialize failed: ${err.message}")
            null
        }
    }

    private fun invalidateP2pChannel(manager: WifiP2pManager, channel: WifiP2pManager.Channel) {
        synchronized(p2pLock) {
            if (p2pManager === manager && p2pChannel === channel) {
                p2pManager = null
                p2pChannel = null
                p2pChannelToken = null
            }
        }
    }

    private suspend fun runHostAcceptLoop(
        offer: FfiWifiDirectOffer,
        client: uniffi.airloom_core.AirLoomClient,
        deadline: Long,
    ) {
        val server = hostServerSocket ?: return
        val jobContext = currentCoroutineContext()
        var lastError: String? = null
        try {
            while (true) {
                // An authoritative stop/teardown owns the lifecycle lock or has
                // a pending ticket; do not accept/attach a fresh peer meanwhile.
                if (hostStopRequested || isWfdTeardownPending()) return
                val remaining = remainingMs(deadline)
                if (remaining <= 0L) break
                server.soTimeout = minOf(remaining, 500L).toInt().coerceAtLeast(1)
                val socket = try {
                    server.accept()
                } catch (timeout: SocketTimeoutException) {
                    continue
                } catch (err: IOException) {
                    if (!jobContext.isActive) return
                    lastError = err.message
                    break
                }
                if (hostStopRequested || isWfdTeardownPending()) {
                    runCatching { socket.close() }
                    return
                }
                val attached = try {
                    completeHostHandshake(socket, offer, client, deadline)
                } catch (err: Exception) {
                    runCatching { socket.close() }
                    Log.w(TAG, "Wi-Fi Direct host handshake failed: ${err.message}")
                    false
                }
                if (attached) return
            }
            if (jobContext.isActive && hostGroupActive && !hostStopRequested && !isWfdTeardownPending()) {
                val detail = lastError?.takeIf { it.isNotBlank() }?.let { "，$it" } ?: ""
                failHost("WFD_TIMEOUT: ${WFD_CONNECT_TIMEOUT / 1000} 秒内未建立 Wi-Fi Direct 链路（band=$hostBandLabel$detail）")
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (err: Exception) {
            if (jobContext.isActive) {
                failHost("WFD_ACCEPT_FAILED: Wi-Fi Direct 监听异常：${err.message ?: err.javaClass.simpleName}")
            }
        }
    }

    /**
     * One incoming peer connection: read exactly the one-time token, verify it,
     * answer with AIRLOOM-WFD/1, then attach the core tunnel and start pumping.
     */
    private fun completeHostHandshake(
        socket: Socket,
        offer: FfiWifiDirectOffer,
        client: uniffi.airloom_core.AirLoomClient,
        deadline: Long,
    ): Boolean {
        val readBudget = minOf(remainingMs(deadline), TCP_HANDSHAKE_TIMEOUT)
        if (readBudget <= 0L) {
            runCatching { socket.close() }
            return false
        }
        socket.soTimeout = readBudget.toInt().coerceAtLeast(1)
        val tokenBytes = offer.token.toByteArray(Charsets.US_ASCII)
        val input = socket.getInputStream()
        val buf = ByteArray(tokenBytes.size)
        var got = 0
        while (got < tokenBytes.size) {
            val n = input.read(buf, got, tokenBytes.size - got)
            if (n < 0) throw IOException("对端在令牌握手完成前关闭")
            got += n
        }
        if (!buf.contentEquals(tokenBytes)) {
            Log.w(TAG, "rejecting Wi-Fi Direct peer: token mismatch")
            runCatching { socket.close() }
            return false
        }
        if (System.nanoTime() > deadline) {
            runCatching { socket.close() }
            return false
        }
        socket.soTimeout = 0
        runCatching {
            socket.tcpNoDelay = true
            socket.sendBufferSize = WFD_SOCKET_BUFFER
            socket.receiveBufferSize = WFD_SOCKET_BUFFER
        }
        val output = socket.getOutputStream()
        output.write("$WFD_GREETING\n".toByteArray(Charsets.US_ASCII))
        output.flush()
        val tunnel = WfdTunnel(socket, wfdWriterSeq.incrementAndGet())
        var hostAttachRejected: Exception? = null
        // B15 reset race: host install -> wfdAttach -> publish is serialized
        // with client installs and with closeWfd's detach/reset under the same
        // lifecycle lock. Teardown side effects stay outside this block.
        synchronized(wfdLifecycleLock) {
            var superseded: WfdTunnel? = null
            val accepted = synchronized(wfdLock) {
                if (!hostGroupActive || hostServerSocket == null ||
                    hostStopRequested || wfdTeardownPending > 0
                ) {
                    false
                } else {
                    val prior = wfdTunnel
                    if (prior != null && prior !== tunnel) superseded = prior
                    wfdTunnel = tunnel
                    wfdSsid = offer.ssid
                    wfdInboundHost = true
                    wfdPeerIp = runCatching { socket.inetAddress?.hostAddress }
                        .getOrNull()?.substringBefore('%')?.ifBlank { null }
                        ?: "对端未返回地址"
                    wfdBytesRead.set(0)
                    wfdBytesWritten.set(0)
                    wfdTcpReadyAtNanos = System.nanoTime()
                    wfdBandLabel = bandLabel(offer.frequencyMhz.toInt())
                    wfdAttempt++
                    true
                }
            }
            if (!accepted) {
                runCatching { socket.close() }
                return true
            }
            superseded?.let { prior ->
                // Defensive: only the previous tunnel's resources are retired.
                wfdIdle?.cancel()
                wfdIdle = null
                wfdJob?.cancel()
                wfdJob = null
                retireTunnel(prior)
                val priorGeneration = prior.generation
                if (priorGeneration != 0UL) {
                    runCatching { client.wfdDetach(priorGeneration) }
                }
            }
            // B15/B16: bind this accepted socket to the generation returned by the
            // core. A late rejection is cleaned up after releasing the lifecycle
            // lock (closeWfd's re-entrant call would otherwise keep its shared
            // side effects, including callbacks, under this outer lock).
            val generation = try {
                client.wfdAttach(offer.token, true)
            } catch (err: Exception) {
                hostAttachRejected = err
                null
            }
            if (generation != null) {
                tunnel.generation = generation
                val stillCurrent = synchronized(wfdLock) {
                    wfdTunnel === tunnel && wfdTeardownPending == 0 && !hostStopRequested
                }
                if (!stillCurrent) {
                    // Stop/switch raced the attach: detach ONLY this call's
                    // generation, never reset a newer connection.
                    runCatching { client.wfdDetach(generation) }
                    synchronized(wfdLock) {
                        if (wfdTunnel === tunnel) {
                            wfdTunnel = null
                            wfdSsid = null
                        }
                    }
                    retireTunnel(tunnel)
                    return true
                }
                touchWfd(tunnel)
                val setupMs = ((System.nanoTime() - wfdSetupStartNanos) / 1_000_000L).coerceAtLeast(0L)
                Log.i(
                    TAG,
                    "Wi-Fi Direct host tunnel ready peer=${socket.inetAddress?.hostAddress} band=$wfdBandLabel setup_ms=$setupMs",
                )
                startWfdReader(tunnel, client)
            }
        }
        val rejectError = hostAttachRejected
        if (rejectError != null) {
            val detail = rejectError.message ?: rejectError.javaClass.simpleName
            Log.w(TAG, "Wi-Fi Direct host attach rejected: $detail")
            invalidateWfdAttempt()
            closeWfd(
                "wfdAttach rejected: $detail",
                failed = false,
                releaseNetwork = true,
                expected = tunnel,
                exactTarget = true,
                coreRelease = WfdCoreRelease.NONE,
            )
            // Exit the accept loop: this attempt is finished.
            return true
        }
        return true
    }

    private fun failHost(reason: String) {
        Log.w(TAG, reason)
        invalidateWfdAttempt()
        pendingTimeout?.cancel()
        pendingTimeout = null
        val target = wfdTunnel
        closeWfd(
            reason,
            failed = true,
            releaseNetwork = true,
            expected = target,
            exactTarget = true,
        )
    }

    /** Closes the listening socket, removes the P2P group and clears the core offer. */
    private fun teardownHostGroup() {
        val wasPreparing = hostPreparing
        val hadHost = hostGroupActive || wfdInboundHost || hostServerSocket != null ||
            hostAcceptJob != null || hostPreparing || hostStopRequested
        wfdInboundHost = false
        hostGroupActive = false
        hostPreparing = false
        if (!hadHost) return
        hostServerSocket?.let { runCatching { it.close() } }
        hostServerSocket = null
        hostAcceptJob?.cancel()
        hostAcceptJob = null
        hostOffer = null
        val manager = p2pManager
        val channel = p2pChannel
        if (manager != null && channel != null) {
            runCatching {
                manager.removeGroup(
                    channel,
                    object : WifiP2pManager.ActionListener {
                        override fun onSuccess() {
                            Log.i(TAG, "Wi-Fi Direct group removed")
                        }

                        override fun onFailure(reason: Int) {
                            Log.w(TAG, "removeGroup failed: ${p2pFailureName(reason)}")
                        }
                    },
                )
            }.onFailure { Log.w(TAG, "removeGroup invocation failed: ${it.message}") }
        }
        runCatching { CoreHolder.clearWifiDirectOffer() }
        // Keep the stop flag while the prepare coroutine is still unwinding so it
        // can remove a group whose create callback arrives late.
        if (!wasPreparing) hostStopRequested = false
    }

    /**
     * Runtime permissions needed before asking the framework to create a P2P group.
     * Android 13+ still checks precise location on some OEM builds even when
     * NEARBY_WIFI_DEVICES is granted; include coarse location as required when
     * requesting precise location on Android 12+.
     */
    fun wifiDirectRuntimePermissions(): List<String> {
        val permissions = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= 33) {
            permissions += Manifest.permission.NEARBY_WIFI_DEVICES
        }
        permissions += Manifest.permission.ACCESS_FINE_LOCATION
        permissions += Manifest.permission.ACCESS_COARSE_LOCATION
        return permissions
    }

    fun hasWifiDirectRuntimePermissions(context: Context): Boolean =
        wifiDirectRuntimePermissions().all { permission ->
            ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED
        }

    private fun p2pPermissionProblem(context: Context): String? {
        val granted = { permission: String ->
            ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED
        }
        if (Build.VERSION.SDK_INT >= 33 &&
            !granted(Manifest.permission.NEARBY_WIFI_DEVICES)
        ) {
            return "未授予“附近设备”权限（NEARBY_WIFI_DEVICES）；请同时允许精确位置，Wi-Fi Direct 建组需要这两项权限"
        }
        if (!granted(Manifest.permission.ACCESS_FINE_LOCATION)) {
            return "未授予精确位置权限（ACCESS_FINE_LOCATION）；Wi-Fi Direct 创建群组仍会校验此权限"
        }
        if (Build.VERSION.SDK_INT < 33) {
            // Android 9-12 only return P2P groups when system location is on.
            val locationEnabled = runCatching {
                context.getSystemService(LocationManager::class.java)?.isLocationEnabled == true
            }.getOrDefault(false)
            if (!locationEnabled) {
                return "请先打开系统定位服务，Android 9-12 创建 Wi-Fi Direct 群组需要定位服务"
            }
        }
        if (!isWifiEnabled(context)) {
            return "请先打开手机 Wi-Fi 开关（无需连接路由器）以使用零流量直连"
        }
        return null
    }

    private fun isSystemLocationDisabled(context: Context): Boolean = runCatching {
        context.getSystemService(LocationManager::class.java)?.isLocationEnabled == false
    }.getOrDefault(false)

    /** Lightweight, privacy-safe WFD diagnostics: permission/radio flags only, never credentials. */
    private fun p2pDiagnostics(context: Context): String {
        fun granted(permission: String): Boolean =
            ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED
        return "sdk=${Build.VERSION.SDK_INT} " +
            "nearbyWifi=${granted(Manifest.permission.NEARBY_WIFI_DEVICES)} " +
            "fineLocation=${granted(Manifest.permission.ACCESS_FINE_LOCATION)} " +
            "locationEnabled=${!isSystemLocationDisabled(context)} " +
            "wifiEnabled=${isWifiEnabled(context)}"
    }

    private fun p2pFailureName(code: Int): String = when (code) {
        P2P_INVOKE_FAILED -> "调用异常"
        WifiP2pManager.P2P_UNSUPPORTED -> "P2P_UNSUPPORTED"
        WifiP2pManager.BUSY -> "BUSY"
        WifiP2pManager.ERROR -> "ERROR"
        WifiP2pManager.NO_SERVICE_REQUESTS -> "NO_SERVICE_REQUESTS"
        else -> "code=$code"
    }

    private fun bandLabel(frequencyMhz: Int): String = when {
        frequencyMhz >= 4900 -> "5GHz"
        frequencyMhz in 1..2500 -> "2.4GHz"
        else -> "unknown"
    }

    private fun remainingMs(deadlineNanos: Long): Long =
        ((deadlineNanos - System.nanoTime()) / 1_000_000L).coerceAtLeast(0L)

    private fun beginWfdMetrics() {
        wfdMetricsLogged = false
        wfdSetupStartNanos = System.nanoTime()
        wfdTcpReadyAtNanos = 0L
        wfdBandLabel = "unknown"
        wfdBytesRead.set(0)
        wfdBytesWritten.set(0)
        wfdPeerIp = null
        // Do not attribute an older tunnel's counters/IP to this new attempt.
        lastWfdBytesSent = 0L
        lastWfdBytesReceived = 0L
        lastWfdPeerIp = null
        lastWfdClosedAtNanos = 0L
        lastWfdReadyAtNanos = 0L
    }

    /**
     * Privacy-safe snapshot of the most recently closed WFD tunnel for the
     * zero-traffic error's optional details: application bytes sent by this
     * phone, peer address (no credentials), and time since the tunnel closed.
     * Returns null when this attempt never had a tunnel to measure.
     */
    fun lastWfdDiagnostic(): String? {
        val closedAt = lastWfdClosedAtNanos
        if (closedAt == 0L) return null
        val elapsedMs = ((System.nanoTime() - closedAt) / 1_000_000L).coerceAtLeast(0L)
        val peer = lastWfdPeerIp ?: "未建立 TCP 连接"
        return "bytes_sent=${lastWfdBytesSent}, bytes_received=${lastWfdBytesReceived}, " +
            "peer_ip=$peer, disconnect_elapsed_ms=$elapsedMs, tcp_ready=${lastWfdReadyAtNanos != 0L}"
    }

    /**
     * Emits one WFD_METRICS line: setup ms (prepare/join start -> TCP ready),
     * band, and average MB/s across bytes read+written while the tunnel lived.
     */
    private fun logWfdMetrics(reason: String, force: Boolean) {
        if (wfdMetricsLogged) return
        val start = wfdSetupStartNanos
        if (start == 0L) return
        val readyAt = wfdTcpReadyAtNanos
        if (readyAt == 0L && !force) return
        val now = System.nanoTime()
        val setupMs = (if (readyAt != 0L) readyAt - start else now - start) / 1_000_000L
        val elapsedMs = if (readyAt != 0L) ((now - readyAt) / 1_000_000L).coerceAtLeast(1L) else 0L
        val bytes = wfdBytesRead.get() + wfdBytesWritten.get()
        val mbps = if (elapsedMs > 0L) {
            (bytes.toDouble() / (1024.0 * 1024.0)) / (elapsedMs.toDouble() / 1000.0)
        } else {
            0.0
        }
        Log.i(
            TAG,
            String.format(
                Locale.US,
                "WFD_METRICS setup_ms=%d band=%s avg_mb_s=%.2f bytes=%d elapsed_ms=%d tcp_ready=%s reason=%s",
                setupMs,
                wfdBandLabel,
                mbps,
                bytes,
                elapsedMs,
                if (readyAt != 0L) "true" else "false",
                reason,
            ),
        )
        wfdMetricsLogged = true
        lastWfdBytesSent = wfdBytesWritten.get()
        lastWfdBytesReceived = wfdBytesRead.get()
        lastWfdPeerIp = wfdPeerIp
        lastWfdClosedAtNanos = now
        lastWfdReadyAtNanos = readyAt
        wfdSetupStartNanos = 0L
    }

    private fun networkPermissionProblem(): String? {
        val context = appContext ?: return "应用上下文不可用"
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.CHANGE_NETWORK_STATE) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return "修改网络状态权限未授予"
        }
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.CHANGE_WIFI_STATE) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return "修改 Wi-Fi 状态权限未授予"
        }
        return null
    }

    private fun isWifiEnabled(context: Context): Boolean {
        val wm = context.applicationContext.getSystemService(WifiManager::class.java) ?: return false
        return runCatching { wm.isWifiEnabled }.getOrDefault(false)
    }

    private fun isVpnActive(context: Context): Boolean {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return false
        return cm.allNetworks.any { network ->
            cm.getNetworkCapabilities(network)?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true
        }
    }

    private fun vpnHint(context: Context): String =
        if (isVpnActive(context)) {
            "。若开启了 VPN，请将轻络加入分应用代理白名单或暂时关闭 VPN"
        } else {
            ""
        }

    private fun failWfd(reason: String) {
        Log.w(TAG, reason)
        invalidateWfdAttempt()
        pendingTimeout?.cancel()
        pendingTimeout = null
        val target = wfdTunnel
        closeWfd(
            reason,
            failed = true,
            releaseNetwork = true,
            expected = target,
            exactTarget = true,
        )
    }

    private fun invalidateWfdAttempt() {
        synchronized(wfdLock) { wfdAttempt++ }
    }

    private fun rejectWfd(reason: String) {
        Log.w(TAG, reason)
        CoreHolder.clientOrNull()?.setWifiDirectFailed(reason)
    }
}
