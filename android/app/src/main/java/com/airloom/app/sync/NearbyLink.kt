package com.airloom.app.sync

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.MacAddress
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.net.wifi.WifiNetworkSpecifier
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import uniffi.airloom_core.FfiWifiDirectOffer
import java.io.IOException
import java.net.ConnectException
import java.net.Inet4Address
import java.net.InetSocketAddress
import java.net.NoRouteToHostException
import java.net.Socket
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import java.util.concurrent.ExecutionException
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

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

    /** Timeout waiting for the user to accept the system Wi-Fi confirmation dialog (60s < 70s core < 80s PC). */
    private const val WIFI_JOIN_TIMEOUT = 60_000L
    private const val TCP_HANDSHAKE_TIMEOUT = 5_000L
    /** Short DHCP/route settle window after `onAvailable`: retry each connect failure instead of waiting the big timeout. */
    private const val WFD_CONNECT_RETRIES = 8
    private const val WFD_CONNECT_RETRY_DELAY_MS = 400L
    /** Larger per-write allowance keeps weak-signal WFD transfers alive through short stalls. */
    private const val WFD_WRITE_TIMEOUT_MS = 30_000L
    private const val WFD_SOCKET_BUFFER = 1024 * 1024
    private const val WFD_IDLE_TIMEOUT = 45_000L
    private const val SOFTAP_GATEWAY_FALLBACK = "192.168.137.1"

    private val main = Handler(Looper.getMainLooper())
    private var appContext: Context? = null
    private var scope: CoroutineScope? = null

    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    @Volatile private var activeNetwork: Network? = null
    /** Network the whole process is temporarily bound to, so Rust/other sockets never leak onto 5G. */
    @Volatile private var processBoundNetwork: Network? = null
    private var pendingTimeout: Job? = null
    @Volatile private var wfdSocket: Socket? = null
    private var wfdJob: Job? = null
    private var wfdIdle: Job? = null
    @Volatile private var wfdAttempt = 0L
    private val wfdLock = Any()
    private val wfdConnectMutex = Mutex()
    @Volatile private var wfdSsid: String? = null
    @Volatile private var pendingSsid: String? = null
    @Volatile private var wfdStage: String = "尚未发起"
    private val wfdWriteExecutor = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "airloom-wfd-writer").apply { isDaemon = true }
    }

    fun start(context: Context, scope: CoroutineScope) {
        appContext = context.applicationContext
        this.scope = scope
        BluetoothNearby.start(context, scope)
    }

    fun stop() {
        BluetoothNearby.stop()
        disconnectWifiDirect()
    }

    /** UI hook when the file card opens or a file is dragged in. */
    fun prepareHighSpeed() {
        if (appContext == null) return
        if (!preflightCheckOrReject(silent = false)) return
        CoreHolder.clientOrNull()?.prepareHighSpeedChannel()
    }

    /**
     * Checks whether Wi-Fi and required runtime state are enabled before asking
     * the desktop to open its SoftAP.
     */
    fun preflightCheckOrReject(silent: Boolean = false): Boolean {
        val context = appContext ?: return false
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            if (!silent) rejectWfd("WFD_UNSUPPORTED: 局部高速直连需要 Android 10 及以上系统")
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

    /** Probe whether the temporary Wi-Fi Direct tunnel is alive and reusable right now. */
    fun isWfdWarm(): Boolean {
        val sock = wfdSocket
        val net = activeNetwork
        val context = appContext
        val client = CoreHolder.clientOrNull()
        if (sock == null || net == null || context == null || client == null) {
            return false
        }
        val cm = context.getSystemService(ConnectivityManager::class.java)
        val networkAlive = cm?.getNetworkCapabilities(net)
            ?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true
        val socketAlive = sock.isConnected && !sock.isClosed
        val coreReady = client.status().wifiDirectActive ||
            CoreHolder.status.value?.channel == "wifi_direct"
        if (networkAlive && socketAlive && coreReady) {
            touchWfd()
            return true
        }
        Log.i(TAG, "stale WFD link cleaned up (net=$networkAlive sock=$socketAlive core=$coreReady)")
        invalidateWfdAttempt()
        closeWfd("stale wfd cleanup", failed = false, only = sock, releaseNetwork = true)
        return false
    }

    /** Extends the warm idle window after a file completes so sequential files reuse immediately. */
    fun touchAfterTransfer() {
        if (isWfdWarm()) {
            Log.i(TAG, "keeping Wi-Fi Direct warm for 45s reuse")
            touchWfd()
        }
    }

    /** 电脑发来的临时热点凭据：用 WifiNetworkSpecifier 发起单次确认直连。 */
    fun onWifiDirectOffer(offer: FfiWifiDirectOffer) {
        if (!preflightCheckOrReject(silent = false)) {
            return
        }
        val targetScope = scope ?: CoroutineScope(Dispatchers.Main)
        targetScope.launch(Dispatchers.Main) {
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
        // Only tear down an active socket (or an already settled callback without
        // a pending retry dialog); never abort a freshly started requestNetwork.
        if (activeSock == null && !staleIdleCallback) return
        Log.i(TAG, "releasing temporary SoftAP after transfer finished")
        invalidateWfdAttempt()
        pendingTimeout?.cancel()
        pendingTimeout = null
        closeWfd("transfer finished", failed = false, releaseNetwork = true)
    }

    /** User cancelled the waiting overlay: stop requesting the temporary SoftAP. */
    fun cancelWait() {
        if (networkCallback == null && wfdSocket == null) return
        invalidateWfdAttempt()
        pendingTimeout?.cancel()
        pendingTimeout = null
        closeWfd("用户已取消局部直连", failed = true, releaseNetwork = true)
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
            delay(WIFI_JOIN_TIMEOUT)
            val expired = synchronized(wfdLock) {
                if (attempt != wfdAttempt || wfdSocket != null) {
                    false
                } else {
                    wfdAttempt++
                    true
                }
            }
            if (expired) {
                Log.w(TAG, "WifiNetworkSpecifier timed out after ${WIFI_JOIN_TIMEOUT}ms (stage=$wfdStage)")
                failWfd("等待连接热点 ${offer.ssid} 超时（60 秒未完成；阶段：$wfdStage）${vpnHint(context)}")
            }
        }

        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                if (attempt != wfdAttempt) return
                activeNetwork = network
                pendingTimeout?.cancel()
                pendingTimeout = null
                // Force every socket in this process onto the temporary hotspot
                // network before the handshake, so no OEM can silently route the
                // transfer over the 5G cellular default network.
                bindProcessToNetwork(cm, network)
                val link = runCatching { cm.getLinkProperties(network) }.getOrNull()
                val authority = resolveGatewayIp(cm, network, offer.hostIp)
                val ifName = link?.interfaceName
                val dhcpGw = link?.dhcpServerAddress?.hostAddress
                wfdStage = "已连入局部网络(${ifName ?: "wifi"})，正在握手中 ${authority}:${offer.port}"
                Log.i(
                    TAG,
                    "WifiNetworkSpecifier available: network=$network if=$ifName gateway=$authority " +
                        "dhcp=$dhcpGw routes=[${link?.routes?.joinToString { it.toString() } ?: ""}] " +
                        "bssid=$usingBssid",
                )
                verifyDataLink(network, authority, offer, attempt)
            }

            override fun onUnavailable() {
                if (attempt != wfdAttempt) return
                if (usingBssid && bssidFallbackRemaining) {
                    Log.i(TAG, "WifiNetworkSpecifier with BSSID $parsedBssid unavailable; falling back to SSID-only")
                    wfdStage = "定向 BSSID 未命中，正在回退常规热点搜索"
                    pendingTimeout?.cancel()
                    pendingTimeout = null
                    scope?.launch(Dispatchers.Main) {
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
            }

            override fun onLost(network: Network) {
                if (activeNetwork == network) {
                    Log.i(TAG, "WifiNetworkSpecifier network lost")
                    closeWfd("临时直连热点已断开", failed = true, releaseNetwork = true)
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
                    cm.requestNetwork(request, callback)
                    Log.i(TAG, "requested WifiNetworkSpecifier for ssid=${offer.ssid} bssid=${parsedBssid?.toString() ?: "none"}")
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

    private fun resolveGatewayIp(
        cm: ConnectivityManager,
        network: Network,
        offerHostIp: String,
    ): String {
        val link = runCatching { cm.getLinkProperties(network) }.getOrNull()
        val dhcp = link?.dhcpServerAddress?.hostAddress?.takeIf { it.isNotBlank() }
        if (dhcp != null) return dhcp
        val routeGw = link?.routes
            ?.firstOrNull { it.isDefaultRoute && it.gateway is Inet4Address }
            ?.gateway
            ?.hostAddress
            ?.takeIf { it.isNotBlank() }
        if (routeGw != null) return routeGw
        return offerHostIp.takeIf { it.isNotBlank() } ?: SOFTAP_GATEWAY_FALLBACK
    }

    private fun releaseSpecifierNetwork(): Boolean {
        clearProcessNetworkBinding()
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
            closeWfd("replaced", failed = false, releaseNetwork = false)
            var rawSocket: Socket? = null
            var attached = false
            var targetIp = authority
            runCatching {
                val cm = context.getSystemService(ConnectivityManager::class.java)
                // Wait briefly for DHCP address/route on the fresh SoftAP interface,
                // retrying every 400ms instead of burning the whole handshake timeout.
                var lastErr: Exception? = null
                var lastErrorDetail = "未尝试连接"
                var connectedSocket: Socket? = null
                for (retry in 0 until WFD_CONNECT_RETRIES) {
                    if (attempt != wfdAttempt) break
                    if (cm != null) {
                        targetIp = resolveGatewayIp(cm, network, offer.hostIp)
                    }
                    val handshakeDeadline = System.nanoTime() + TCP_HANDSHAKE_TIMEOUT * 1_000_000L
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
                        if (retry < WFD_CONNECT_RETRIES - 1) delay(WFD_CONNECT_RETRY_DELAY_MS)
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
                val handshakeDeadline = System.nanoTime() + TCP_HANDSHAKE_TIMEOUT * 1_000_000L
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
                val accepted = synchronized(wfdLock) {
                    if (attempt != wfdAttempt) {
                        false
                    } else {
                        socket.soTimeout = 0
                        runCatching {
                            socket.tcpNoDelay = true
                            socket.sendBufferSize = WFD_SOCKET_BUFFER
                            socket.receiveBufferSize = WFD_SOCKET_BUFFER
                        }
                        wfdSocket = socket
                        wfdSsid = offer.ssid
                        wfdAttempt++
                        true
                    }
                }
                if (!accepted) {
                    runCatching { socket.close() }
                    Log.i(TAG, "SoftAP attempt superseded; discarded socket")
                    return@launch
                }
                attached = true
                client.wfdAttach(offer.token, false)
                touchWfd()
                Log.i(TAG, "SoftAP data tunnel ready on $network via $targetIp:${offer.port}")
                startWfdReader(socket, client)
            }.onFailure {
                runCatching { rawSocket?.close() }
                if (attached || attempt == wfdAttempt) {
                    val msg = "已连上热点但 TCP 握手失败（网关 $targetIp:${offer.port}：${it.message ?: "连接异常"}）${vpnHint(context)}"
                    Log.w(TAG, msg, it)
                    invalidateWfdAttempt()
                    closeWfd(msg, failed = true, releaseNetwork = true)
                }
            }
        }
    }

    private fun remainingMillis(deadlineNanos: Long): Int {
        val remaining = (deadlineNanos - System.nanoTime()) / 1_000_000L
        return remaining.coerceIn(1L, Int.MAX_VALUE.toLong()).toInt()
    }

    /** Binds the whole process to the hotspot network so even Rust-side sockets use it. */
    private fun bindProcessToNetwork(cm: ConnectivityManager, network: Network) {
        if (processBoundNetwork === network) return
        try {
            if (cm.bindProcessToNetwork(network)) {
                processBoundNetwork = network
                Log.i(TAG, "process default network bound to temporary hotspot $network")
            } else {
                Log.w(TAG, "bindProcessToNetwork returned false for $network")
            }
        } catch (err: SecurityException) {
            Log.w(TAG, "bindProcessToNetwork denied: ${err.message}")
        } catch (err: Exception) {
            Log.w(TAG, "bindProcessToNetwork failed: ${describeSocketError(err)} ${err.message}")
        }
    }

    /** Restores the system default network after the hotspot transfer ends. */
    private fun clearProcessNetworkBinding() {
        val bound = processBoundNetwork ?: return
        processBoundNetwork = null
        val cm = appContext?.getSystemService(ConnectivityManager::class.java)
        try {
            cm?.bindProcessToNetwork(null)
            Log.i(TAG, "process default network restored (was $bound)")
        } catch (err: Exception) {
            Log.w(TAG, "restore process network failed: ${err.message}")
        }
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

    private fun startWfdReader(socket: Socket, client: uniffi.airloom_core.AirLoomClient) {
        wfdJob = scope?.launch(Dispatchers.IO) {
            var unexpected = false
            try {
                val input = socket.getInputStream()
                val buf = ByteArray(64 * 1024)
                while (isActive) {
                    val n = input.read(buf)
                    if (n < 0) break
                    if (n == 0) continue
                    touchWfd()
                    client.wfdReceive(buf.copyOf(n))
                }
            } catch (err: Exception) {
                unexpected = true
                Log.i(TAG, "SoftAP read ended: ${err.message}")
            } finally {
                closeWfd("socket closed", failed = unexpected, only = socket, releaseNetwork = true)
            }
        }
    }

    /** Core -> phone encrypted WFD frame. Guarantees socket I/O never hits the main thread. */
    fun onWfdChunk(data: ByteArray) {
        val socket = wfdSocket ?: return
        val writeNow = {
            synchronized(socket) {
                if (wfdSocket === socket) {
                    val out = socket.getOutputStream()
                    var offset = 0
                    val step = 64 * 1024
                    while (offset < data.size) {
                        if (wfdSocket !== socket) break
                        val count = minOf(step, data.size - offset)
                        out.write(data, offset, count)
                        offset += count
                    }
                    out.flush()
                }
            }
        }
        var writeError: Throwable? = null
        try {
            wfdWriteExecutor.submit<Unit> { writeNow() }.get(WFD_WRITE_TIMEOUT_MS, TimeUnit.MILLISECONDS)
        } catch (err: Throwable) {
            writeError = when (err) {
                is ExecutionException -> err.cause ?: err
                is TimeoutException -> java.io.IOException("SoftAP write timed out after ${WFD_WRITE_TIMEOUT_MS}ms")
                else -> err
            }
        }
        if (writeError != null) {
            if (wfdSocket !== socket) return
            val cls = writeError::class.java.simpleName.ifBlank { "Throwable" }
            val detail = writeError.message?.takeIf { it.isNotBlank() } ?: writeError.toString()
            Log.w(TAG, "SoftAP write failed ($cls): $detail", writeError)
            closeWfd("write($cls): $detail", failed = true, only = socket, releaseNetwork = true)
            return
        }
        if (wfdSocket === socket) {
            touchWfd()
        }
    }

    private fun touchWfd() {
        wfdIdle?.cancel()
        wfdIdle = scope?.launch(Dispatchers.IO) {
            delay(WFD_IDLE_TIMEOUT)
            if (wfdSocket != null) {
                Log.i(TAG, "SoftAP idle for 45s, releasing")
                closeWfd("idle timeout", failed = false, releaseNetwork = true)
            }
        }
    }

    private fun closeWfd(
        reason: String,
        failed: Boolean,
        only: Socket? = null,
        releaseNetwork: Boolean = false,
    ) {
        if (only != null && wfdSocket !== only) return
        wfdIdle?.cancel()
        wfdIdle = null
        wfdJob?.cancel()
        wfdJob = null
        val socket = wfdSocket
        wfdSocket = null
        wfdSsid = null
        runCatching { socket?.close() }
        CoreHolder.clientOrNull()?.wfdDetach()
        if (failed) {
            CoreHolder.clientOrNull()?.setWifiDirectFailed(reason)
        }
        if (releaseNetwork) {
            releaseSpecifierNetwork()
        }
    }

    private fun disconnectWifiDirect() {
        invalidateWfdAttempt()
        pendingTimeout?.cancel()
        pendingTimeout = null
        closeWfd("stopped", failed = false, releaseNetwork = true)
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
            "。若开启了 VPN，请将 AirLoom 加入分应用代理白名单或暂时关闭 VPN"
        } else {
            ""
        }

    private fun failWfd(reason: String) {
        Log.w(TAG, reason)
        invalidateWfdAttempt()
        pendingTimeout?.cancel()
        pendingTimeout = null
        closeWfd(reason, failed = true, releaseNetwork = true)
    }

    private fun invalidateWfdAttempt() {
        synchronized(wfdLock) { wfdAttempt++ }
    }

    private fun rejectWfd(reason: String) {
        Log.w(TAG, reason)
        CoreHolder.clientOrNull()?.setWifiDirectFailed(reason)
    }
}
