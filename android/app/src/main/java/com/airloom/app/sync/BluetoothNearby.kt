package com.airloom.app.sync

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.PendingIntent
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothClass
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothServerSocket
import android.bluetooth.BluetoothSocket
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.BluetoothLeAdvertiser
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import android.os.Handler
import android.os.Looper
import android.os.ParcelUuid
import android.util.Log
import androidx.core.content.ContextCompat
import com.airloom.app.BuildConfig
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.IOException
import java.io.OutputStream
import java.util.UUID
import kotlin.coroutines.coroutineContext

/**
 * Phone side of the phase-2 Bluetooth link.
 *
 * The phone is the RFCOMM server: it advertises the pairing token in BLE
 * service data and waits for the paired PC to open a secure RFCOMM socket.
 * The token is the only thing on air - the advertised device name and the TX
 * power field are disabled, so no model name or "AirLoom" string is visible to
 * a nearby scanner.
 *
 * All framed payloads are produced and consumed by the Rust core
 * ([CoreHolder.clientOrNull]); this object only moves bytes between the core
 * and the socket, so a malformed peer can at worst break the framing that the
 * core already authenticates.
 */
object BluetoothNearby {
    private const val TAG = "AirLoomBt"
    private const val SERVICE_NAME = "AirLoom"
    private const val TOKEN_HEX_LENGTH = 20
    /** Manufacturer-data company id for our compact advertisement. */
    private const val COMPANY_ID = 0xFFFF
    private const val AD_KIND_PAIRING = 0x01
    private const val AD_KIND_TOKEN = 0x02
    private const val AD_KIND_PC_BEACON = 0x03
    /** Explicit broadcast action for PendingIntent hardware-filtered BLE scan. */
    val ACTION_BLE_SCAN = "${BuildConfig.APPLICATION_ID}.sync.ACTION_PC_BLE_SCAN"
    private const val SCAN_REQUEST_CODE = 4209
    private const val BT_WAKE_DEBOUNCE_MS = 5_000L
    /** Short high-sensitivity BLE scan window triggered on foreground / unlock / manual reconnect. */
    private const val BURST_SCAN_MS = 5_500L
    /** ALRM (4) + kind (1) + 10-byte token = 15 bytes. */
    private const val PAYLOAD_LENGTH = 15
    private const val MAX_MTU = 16_384

    /** Upper bound for the first (pairing bootstrap or BtLink hello) frame. */
    private const val MAX_BOOTSTRAP_FRAME = 65_536

    /** Upper refresh cap for the advertised payload; the core owns rotation
     * (15-minute near-field token windows, random pairing marker per round). */
    private const val ADVERTISE_ROTATE_MS = 15 * 60 * 1000L

    /** How often the token/permission snapshot is refreshed when idle. */
    private const val TOKEN_POLL_MS = 15_000L

    /** Faster marker refresh cadence while the pairing dialog is active. */
    private const val PAIRING_POLL_MS = 3_000L

    /** Advertising pauses this long after an RFCOMM drop before resuming. */
    private const val ADVERTISE_RESTART_DELAY_MS = 1_000L

    /** Reconnect delays after an accept/read failure: 1s, 3s, 5s, 10s. */
    private val BACKOFF_MS = longArrayOf(1_000L, 3_000L, 5_000L, 10_000L)

    /** Send a lightweight RFCOMM ping if no bytes arrive within 4s, and close if silent for 10s. */
    private const val KEEPALIVE_IDLE_MS = 4_000L
    private const val KEEPALIVE_TIMEOUT_MS = 10_000L

    /** 有界写队列容量：核心回调只入队不阻塞，慢速 RFCOMM 由独立单线程按序写出。 */
    private const val WRITE_QUEUE_CAPACITY = 256

    /** Used only when the core has not published its UUID yet (e.g. old core). */
    private const val FALLBACK_SERVICE_UUID = "8f0a2c9d-4b6e-4f1a-9e2d-7c5b3a1d0e64"

    /** Status surfaced by the 蓝牙近场 settings row. */
    enum class State(val label: String) {
        NO_PERMISSION("权限未授予"),
        UNPAIRED("未完成系统蓝牙配对"),
        WAITING("等待电脑连接"),
        CONNECTED("已连接"),
    }

    /**
     * Realtime diagnostics for the settings row: one line answers "where is it
     * stuck: system bonding, BLE advertising, RFCOMM, and the last error code.
     */
    data class Diagnostics(
        val systemPaired: Boolean = false,
        val bondedName: String? = null,
        val advertising: Boolean = false,
        val advertisingError: String? = null,
        val rfcomm: Boolean = false,
        val tokenPrefix: String = "",
        val pairing: Boolean = false,
        val message: String? = null,
    )

    private val _state = MutableStateFlow(State.UNPAIRED)
    val state: StateFlow<State> = _state.asStateFlow()

    private val _diag = MutableStateFlow(Diagnostics())
    val diag: StateFlow<Diagnostics> = _diag.asStateFlow()

    @Volatile private var appContext: Context? = null
    private var scope: CoroutineScope? = null
    private var housekeeping: Job? = null

    @Volatile private var permissionOk = false
    @Volatile private var paired = false
    @Volatile private var connected = false

    /**
     * While pairing, the 10-byte advertised payload is a fresh random discovery
     * marker from the core (never derived from the 6-digit code), so the PC can
     * find this phone for system pairing without leaking offline-guessable data.
     */
    @Volatile private var pairingMode = false

    // -- BLE advertiser -------------------------------------------------------------------
    private val advertiseLock = Any()
    private val mainHandler = Handler(Looper.getMainLooper())
    private var advertiser: BluetoothLeAdvertiser? = null
    private var advertiseCallback: AdvertiseCallback? = null
    private var advertisedToken: String? = null
    private var advertisedAt = 0L

    // -- BLE hardware PendingIntent scanner ----------------------------------------------
    private val scanLock = Any()
    @Volatile private var hardwareScanning = false
    @Volatile private var scanFilterKey: String? = null
    @Volatile private var lastWakeSentAt = 0L
    private var burstScanCallback: ScanCallback? = null
    private var burstScanJob: Job? = null

    // -- System pairing -------------------------------------------------------------------
    @Volatile private var bonded = false
    /** When the RFCOMM link last dropped; advertising resumes 3s later. */
    @Volatile private var lastBtDropAt = 0L

    // -- RFCOMM server --------------------------------------------------------------------
    @Volatile private var running = false
    /** Incremented on every (re)start so older accept loops exit on their own. */
    @Volatile private var acceptEpoch = 0L
    private var serverThread: Thread? = null
    @Volatile private var serverSocket: BluetoothServerSocket? = null
    @Volatile private var clientSocket: BluetoothSocket? = null
    @Volatile private var output: OutputStream? = null
    /** 每次 RFCOMM 会话绑定递增；旧会话的 finally 不得影响新会话。 */
    @Volatile private var connectionGeneration = 0L
    @Volatile private var lastRxAt = 0L
    @Volatile private var pingSent = false
    /**
     * 仅用于原子读取/替换 clientSocket、output 与 generation 引用。
     * 绝不跨阻塞 write/read 持有，保证 stop()/closeClientSocket() 能立即
     * 取得引用并直接 close socket 打断阻塞 IO。
     */
    private val writeLock = Any()

    /** 一次会话的一条待发送帧；generation/socket 用于丢弃重连后的陈旧帧。 */
    private class OutboundFrame(
        val generation: Long,
        val socket: BluetoothSocket,
        val stream: OutputStream,
        val data: ByteArray,
    )

    private val writeQueue = RfcommWriteQueue<OutboundFrame>(WRITE_QUEUE_CAPACITY) { frame ->
        writeQueuedFrame(frame)
    }
    /** Watches the system Bluetooth switch so advertising/listening resume after it is turned back on. */
    private var bluetoothStateReceiver: BroadcastReceiver? = null
    /** Set on STATE_ON so acceptLoop clears its backoff and skips any pending sleep. */
    @Volatile private var resetAcceptBackoff = false

    /** True when this Android version / user grants everything the link needs. */
    fun hasPermissions(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < 31) return true
        return granted(context, Manifest.permission.BLUETOOTH_ADVERTISE) &&
            granted(context, Manifest.permission.BLUETOOTH_CONNECT)
    }

    private fun hasScanPermission(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < 31) return true
        return granted(context, Manifest.permission.BLUETOOTH_SCAN)
    }

    /**
     * The runtime permissions the onboarding dialog asks for. Advertising only
     * needs ADVERTISE + CONNECT; SCAN is included because the same prompt also
     * covers the system pairing flow.
     */
    fun requiredPermissions(): Array<String> =
        if (Build.VERSION.SDK_INT < 31) {
            emptyArray()
        } else {
            arrayOf(
                Manifest.permission.BLUETOOTH_ADVERTISE,
                Manifest.permission.BLUETOOTH_CONNECT,
                Manifest.permission.BLUETOOTH_SCAN,
            )
        }

    private fun granted(context: Context, permission: String): Boolean =
        ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED

    /** True when the core already holds a pairing token. */
    fun isPaired(): Boolean = currentToken().length == TOKEN_HEX_LENGTH

    /**
     * Starts advertising + the RFCOMM server. Idempotent: calling it again only
     * refreshes the context/scope and kicks advertising.
     *
     * Never requests a permission; without them the state becomes
     * [State.NO_PERMISSION] and the UI offers the onboarding dialog.
     */
    @Synchronized
    fun start(context: Context, scope: CoroutineScope) {
        appContext = context.applicationContext
        this.scope = scope
        registerBluetoothStateReceiver(context.applicationContext)
        refreshFlags()
        updateState()
        if (running) {
            if (!connected && permissionOk && (paired || pairingMode)) maybeAdvertise()
            return
        }
        running = true
        housekeeping = scope.launch(Dispatchers.IO) { housekeepingLoop() }
        startAcceptLoop()
        if (!connected && permissionOk && (paired || pairingMode)) {
            maybeAdvertise()
        } else {
            stopAdvertising()
        }
        ensureHardwareScan()
        Log.i(TAG, "Bluetooth near-field started (permission=$permissionOk paired=$paired)")
    }

    /** Stops advertising, hardware scan, closes the socket and detaches the core transport. */
    @Synchronized
    fun stop() {
        running = false
        acceptEpoch += 1
        unregisterBluetoothStateReceiver()
        housekeeping?.cancel()
        housekeeping = null
        stopAdvertising()
        stopHardwareScan()
        closeClientSocket("stopped")
        runCatching { serverSocket?.close() }
        serverSocket = null
        serverThread?.interrupt()
        serverThread = null
        connected = false
        lastBtDropAt = 0L
        updateState()
        Log.i(TAG, "Bluetooth near-field stopped")
    }

    private fun startAcceptLoop() {
        acceptEpoch += 1
        val epoch = acceptEpoch
        serverThread = Thread({ acceptLoop(epoch) }, "AirLoom-rfcomm").apply {
            isDaemon = true
            start()
        }
    }

    private fun registerBluetoothStateReceiver(context: Context) {
        if (bluetoothStateReceiver != null) return
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context?, intent: Intent?) {
                if (intent?.action != BluetoothAdapter.ACTION_STATE_CHANGED) return
                val state = intent.getIntExtra(BluetoothAdapter.EXTRA_STATE, BluetoothAdapter.ERROR)
                handleAdapterState(state)
            }
        }
        runCatching {
            ContextCompat.registerReceiver(
                context,
                receiver,
                IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED),
                ContextCompat.RECEIVER_EXPORTED,
            )
        }.onFailure {
            Log.w(TAG, "registerReceiver(ACTION_STATE_CHANGED) failed: ${it.message}")
            return
        }
        bluetoothStateReceiver = receiver
    }

    private fun unregisterBluetoothStateReceiver() {
        val receiver = bluetoothStateReceiver ?: return
        bluetoothStateReceiver = null
        runCatching { appContext?.unregisterReceiver(receiver) }
    }

    private fun handleAdapterState(state: Int) {
        when (state) {
            BluetoothAdapter.STATE_TURNING_OFF, BluetoothAdapter.STATE_OFF -> {
                Log.i(TAG, "bluetooth adapter state=$state; stopping advertising, scan and sockets")
                stopAdvertising()
                stopHardwareScan()
                closeClientSocket("bluetooth off")
                runCatching { serverSocket?.close() }
                serverSocket = null
                connected = false
                lastBtDropAt = 0L
                refreshFlags()
                _diag.value = _diag.value.copy(
                    advertising = false,
                    rfcomm = false,
                    message = "蓝牙已关闭",
                )
                updateState()
            }

            BluetoothAdapter.STATE_ON -> {
                if (!running) return
                Log.i(TAG, "bluetooth adapter state=ON; resuming listening and advertising")
                lastBtDropAt = 0L
                resetAcceptBackoff = true
                _diag.value = _diag.value.copy(message = "蓝牙已开启，正在恢复监听与广播")
                refreshFlags()
                updateState()
                val thread = serverThread
                if (thread == null || !thread.isAlive) {
                    startAcceptLoop()
                } else {
                    thread.interrupt()
                }
                if (!connected) {
                    if (paired || pairingMode) maybeAdvertise() else stopAdvertising()
                    ensureHardwareScan()
                    startBurstScan("bluetooth_on")
                }
                scope?.launch(Dispatchers.IO) {
                    delay(500L)
                    if (!running || connected) return@launch
                    val ctx = appContext ?: return@launch
                    val adapterNow = adapter(ctx)
                    if (adapterNow?.isEnabled == true) {
                        if (serverSocket == null && clientSocket == null) {
                            val activeThread = serverThread
                            if (activeThread == null || !activeThread.isAlive) {
                                startAcceptLoop()
                            } else {
                                activeThread.interrupt()
                            }
                        }
                        if ((pairingMode || paired) && advertisedAt == 0L) maybeAdvertise()
                        ensureHardwareScan()
                    }
                }
                scope?.launch(Dispatchers.IO) {
                    delay(1_000L)
                    if (running && !connected) {
                        if ((pairingMode || paired) && advertisedAt == 0L) maybeAdvertise()
                        ensureHardwareScan()
                    }
                }
            }
        }
    }

    /** Settings 重新绑定: tear the link down and start clean. */
    fun restart() {
        val context = appContext ?: return
        val scope = scope ?: return
        stop()
        start(context, scope)
    }

    /** Core -> phone framed bytes: 入队后由独立写线程按序写出，绝不阻塞核心回调。 */
    fun onCoreBytes(data: ByteArray) {
        val frame = synchronized(writeLock) {
            val stream = output
            val socket = clientSocket
            if (stream == null || socket == null) {
                null
            } else {
                OutboundFrame(connectionGeneration, socket, stream, data)
            }
        }
        if (frame == null) {
            Log.d(TAG, "dropping ${data.size} bytes with no RFCOMM peer")
            CoreHolder.reportBluetoothIoFailure()
            return
        }
        if (!writeQueue.offer(frame)) {
            Log.w(TAG, "RFCOMM write queue overflow; closing half-open socket")
            val wasCurrent = closeClientSocket("write queue overflow", frame.socket)
            if (wasCurrent) {
                CoreHolder.reportBluetoothIoFailure()
            }
        }
    }

    /** 由独立写线程按序执行；阻塞 IO 全程不持 writeLock。 */
    private fun writeQueuedFrame(frame: OutboundFrame) {
        val stillCurrent = synchronized(writeLock) {
            connectionGeneration == frame.generation &&
                clientSocket === frame.socket &&
                output === frame.stream
        }
        if (!stillCurrent) return
        try {
            // 阻塞写入发生在 writeLock 之外；close/stop 直接 close socket
            // 即可打断这里并让 catch 完成清理。
            frame.stream.write(frame.data)
            frame.stream.flush()
        } catch (err: Exception) {
            if (err !is IOException) {
                Log.w(TAG, "RFCOMM write error: ${err.message}")
            } else {
                Log.i(TAG, "RFCOMM write ended: ${err.message}")
            }
            // 只关闭本次写入失败的那个会话；若已重连到新 socket，绝不能误杀新会话。
            val wasCurrent = closeClientSocket("write failed", frame.socket)
            if (wasCurrent) {
                CoreHolder.reportBluetoothIoFailure()
            } else {
                Log.i(TAG, "ignoring stale RFCOMM write failure")
            }
        }
    }

    /** Core says the framed link was authenticated (true) or went away (false). */
    fun onCoreState(connectedNow: Boolean) {
        if (connectedNow) {
            markConnected()
        } else if (connected) {
            connected = false
            updateState()
            closeClientSocket("core detached")
            if (paired || pairingMode) maybeAdvertise() else stopAdvertising()
            ensureHardwareScan()
        }
    }

    // -- Housekeeping ---------------------------------------------------------------------

    private suspend fun housekeepingLoop() {
        while (coroutineContext.isActive) {
            val context = appContext ?: return
            val pollDelay = if (pairingMode) PAIRING_POLL_MS else TOKEN_POLL_MS
            refreshFlags()
            updateState()
            val adapterNow = adapter(context)
            if (adapterNow == null || !adapterNow.isEnabled) {
                // Safety net: never believe we are still advertising/scanning while
                // the Bluetooth switch is off.
                stopAdvertising()
                stopHardwareScan()
                if (clientSocket != null) closeClientSocket("bluetooth off")
                if (serverSocket != null) {
                    runCatching { serverSocket?.close() }
                    serverSocket = null
                }
                _diag.value = _diag.value.copy(advertising = false, rfcomm = false, message = "蓝牙已关闭")
                refreshFlags()
                updateState()
                delay(pollDelay)
                continue
            }
            if (!permissionOk || (!paired && !pairingMode)) {
                stopAdvertising()
                stopHardwareScan()
            } else if (!connected) {
                if (serverSocket == null && clientSocket == null) {
                    val activeThread = serverThread
                    if (activeThread == null || !activeThread.isAlive) {
                        startAcceptLoop()
                    } else {
                        activeThread.interrupt()
                    }
                }
                ensureHardwareScan()
                if (pairingMode) {
                    val sinceDrop = System.currentTimeMillis() - lastBtDropAt
                    if (lastBtDropAt != 0L && sinceDrop < ADVERTISE_RESTART_DELAY_MS) {
                        delay((ADVERTISE_RESTART_DELAY_MS - sinceDrop).coerceAtLeast(100L))
                        continue
                    }
                }
                if (pairingMode || paired) {
                    // Re-read the core's current 10-byte payload on every poll (3s
                    // during pairing, normal idle cadence otherwise). The core
                    // rotates tokens on its own schedule, and we also refresh at
                    // ADVERTISE_ROTATE_MS (15 minutes).
                    val token = currentAdvertiseToken()
                    if (token.length != TOKEN_HEX_LENGTH) {
                        stopAdvertising()
                    } else {
                        val stale = advertisedAt == 0L ||
                            token != advertisedToken ||
                            System.currentTimeMillis() - advertisedAt >= ADVERTISE_ROTATE_MS
                        if (stale) startAdvertising(token)
                    }
                } else {
                    stopAdvertising()
                }
            }
            val needFastRetry = !connected && permissionOk && (pairingMode || paired) && advertisedAt == 0L
            delay(if (needFastRetry) PAIRING_POLL_MS else pollDelay)
        }
    }

    private fun refreshFlags() {
        val context = appContext ?: return
        permissionOk = hasPermissions(context)
        paired = currentToken().length == TOKEN_HEX_LENGTH
        bonded = bondedComputer(context) != null
        refreshDiag()
    }

    private fun updateState() {
        _state.value = when {
            !permissionOk -> State.NO_PERMISSION
            connected -> State.CONNECTED
            paired || pairingMode -> State.WAITING
            else -> State.UNPAIRED
        }
        refreshDiag()
    }

    /** Snapshot the diagnostics row from the current flags and link state. */
    private fun refreshDiag() {
        val context = appContext ?: return
        val computer = bondedComputer(context)
        _diag.value = _diag.value.copy(
            systemPaired = computer != null,
            bondedName = runCatching { computer?.name }.getOrNull(),
            rfcomm = connected,
            tokenPrefix = currentToken().take(8),
        )
    }

    private fun markConnected() {
        connected = true
        stopAdvertising()
        stopBurstScan()
        stopHardwareScan()
        updateState()
    }

    private fun currentToken(): String {
        val token = runCatching { CoreHolder.clientOrNull()?.nearbyToken() }.getOrNull().orEmpty()
        return token.trim()
    }

    /**
     * The 10-byte payload to advertise right now: only the core's pairing
     * marker while pairing, and the normal near-field token otherwise.
     *
     * While pairing, never fall back to the ordinary token as a "marker": it
     * would be advertised connectable with kind 0x01 and leak the private
     * near-field token. An empty/invalid marker means "do not advertise".
     */
    private fun currentAdvertiseToken(): String {
        if (pairingMode) {
            val marker = runCatching { CoreHolder.clientOrNull()?.pairingMarkerNow() }.getOrNull()
            if (marker != null && marker.size == TOKEN_HEX_LENGTH / 2) return bytesToHex(marker)
            return ""
        }
        return currentToken()
    }

    private fun bytesToHex(bytes: ByteArray): String {
        val out = StringBuilder(bytes.size * 2)
        val digits = "0123456789abcdef"
        for (b in bytes) {
            val value = b.toInt() and 0xFF
            out.append(digits[value ushr 4]).append(digits[value and 0x0F])
        }
        return out.toString()
    }

    private fun serviceUuid(): UUID? {
        val raw = runCatching { CoreHolder.clientOrNull()?.bluetoothServiceUuid() }
            .getOrNull()
            ?.takeIf { it.isNotBlank() }
            ?: FALLBACK_SERVICE_UUID
        return runCatching { UUID.fromString(raw) }.getOrNull()
    }

    /** Strict hex -> 10 raw bytes; null when the token is not a phase-2 token. */
    private fun tokenBytes(hex: String): ByteArray? {
        if (hex.length != TOKEN_HEX_LENGTH) return null
        val bytes = ByteArray(TOKEN_HEX_LENGTH / 2)
        for (i in bytes.indices) {
            val high = hex[i * 2].digitToIntOrNull(16) ?: return null
            val low = hex[i * 2 + 1].digitToIntOrNull(16) ?: return null
            bytes[i] = ((high shl 4) or low).toByte()
        }
        return bytes
    }

    // -- System pairing -------------------------------------------------------------------

    /** The computer this phone is bonded with, if any (OS-level pairing). */
    @SuppressLint("MissingPermission")
    private fun bondedComputer(context: Context): BluetoothDevice? {
        if (!hasPermissions(context)) return null
        return runCatching {
            adapter(context)
                ?.bondedDevices
                ?.firstOrNull {
                    it.bluetoothClass?.majorDeviceClass == BluetoothClass.Device.Major.COMPUTER
                }
        }.getOrNull()
    }

    // -- BLE advertising ------------------------------------------------------------------

    @SuppressLint("MissingPermission")
    private fun startAdvertising(token: String) {
        val context = appContext ?: return
        val tokenRaw = tokenBytes(token)
        if (tokenRaw == null) {
            // Never leave a previous payload (especially the normal near-field
            // token) advertising when the payload for this mode is unavailable.
            stopAdvertising()
            return
        }
        val adapter = adapter(context) ?: return
        if (!adapter.isEnabled) {
            Log.i(TAG, "adapter disabled; not advertising")
            return
        }
        // Strict 15-byte manufacturer payload: ALRM + kind + 10-byte token.
        // Kind 0x01 is a random per-round pairing discovery marker (not a code
        // proof or code-derived HMAC), 0x02 the normal rotating near-field token. The PC only wakes on this
        // exact shape; device names and UUIDs are never put on the air.
        val kind = if (pairingMode) AD_KIND_PAIRING else AD_KIND_TOKEN
        val payload = ByteArray(PAYLOAD_LENGTH)
        payload[0] = 0x41
        payload[1] = 0x4C
        payload[2] = 0x52
        payload[3] = 0x4D
        payload[4] = kind.toByte()
        tokenRaw.copyInto(payload, destinationOffset = 5)
        synchronized(advertiseLock) {
            stopAdvertisingLocked()
            val leAdvertiser = runCatching { adapter.bluetoothLeAdvertiser }.getOrNull()
            if (leAdvertiser == null) {
                Log.w(TAG, "this device has no BLE advertiser")
                _diag.value = _diag.value.copy(advertising = false, advertisingError = "本机没有 BLE 广播器")
                return
            }
            advertiser = leAdvertiser
            advertise(context, leAdvertiser, payload, token, kind)
        }
    }

    @SuppressLint("MissingPermission")
    private fun advertise(
        context: Context,
        leAdvertiser: BluetoothLeAdvertiser,
        payload: ByteArray,
        token: String,
        kind: Int,
    ) {
        val data = AdvertiseData.Builder()
            .setIncludeDeviceName(false)
            .setIncludeTxPowerLevel(false)
            .addManufacturerData(COMPANY_ID, payload)
            .build()
        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_BALANCED)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
            // Only the temporary pairing marker is connectable so Windows can
            // run its own Bluetooth pairing against this phone. Normal
            // near-field advertising stays non-connectable and private.
            .setConnectable(kind == AD_KIND_PAIRING)
            .setTimeout(0)
            .build()
        val callback = object : AdvertiseCallback() {
            override fun onStartSuccess(settingsInEffect: AdvertiseSettings) {
                if (advertiseCallback !== this) return
                _diag.value = _diag.value.copy(advertising = true, advertisingError = null)
                Log.i(TAG, "advertising kind=${kind} token=${token.take(4)} (mode=BALANCED)")
            }

            override fun onStartFailure(errorCode: Int) {
                if (advertiseCallback !== this) return
                val reason = advertiseErrorName(errorCode)
                Log.e(TAG, "BLE advertise failed: code=$errorCode ($reason)")
                advertiseCallback = null
                advertisedToken = null
                advertisedAt = 0L
                _diag.value = _diag.value.copy(advertising = false, advertisingError = reason)
            }
        }
        advertiseCallback = callback
        advertisedToken = token
        advertisedAt = System.currentTimeMillis()
        val started = runCatching { leAdvertiser.startAdvertising(settings, data, callback) }
            .onFailure { Log.w(TAG, "startAdvertising: ${it.message}") }
            .isSuccess
        if (!started && advertiseCallback === callback) {
            advertiseCallback = null
            advertisedToken = null
            advertisedAt = 0L
            _diag.value = _diag.value.copy(advertising = false, advertisingError = "系统拒绝启动蓝牙广播")
        }
    }

    private fun advertiseErrorName(code: Int): String = when (code) {
        AdvertiseCallback.ADVERTISE_FAILED_DATA_TOO_LARGE -> "广播数据超过 31 字节"
        AdvertiseCallback.ADVERTISE_FAILED_TOO_MANY_ADVERTISERS -> "广播通道被占用"
        AdvertiseCallback.ADVERTISE_FAILED_ALREADY_STARTED -> "广播已在运行"
        AdvertiseCallback.ADVERTISE_FAILED_INTERNAL_ERROR -> "蓝牙广播内部错误"
        AdvertiseCallback.ADVERTISE_FAILED_FEATURE_UNSUPPORTED -> "本机不支持 BLE 广播"
        else -> "广播失败 code=$code"
    }

    private fun stopAdvertising() {
        synchronized(advertiseLock) { stopAdvertisingLocked() }
    }

    private fun stopAdvertisingLocked() {
        val leAdvertiser = advertiser
        val callback = advertiseCallback
        advertiser = null
        advertiseCallback = null
        advertisedToken = null
        advertisedAt = 0L
        if (leAdvertiser != null && callback != null) {
            runCatching { leAdvertiser.stopAdvertising(callback) }
        }
        _diag.value = _diag.value.copy(advertising = false)
    }

    private fun scanPendingIntent(context: Context): PendingIntent =
        PendingIntent.getBroadcast(
            context,
            SCAN_REQUEST_CODE,
            Intent(context, BleScanReceiver::class.java).setAction(ACTION_BLE_SCAN),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE,
        )

    /** Starts hardware-filtered LOW_POWER PendingIntent scan for the paired PC's beacon. */
    @SuppressLint("MissingPermission")
    private fun ensureHardwareScan() {
        val context = appContext ?: return
        if (!running || connected || !paired || !permissionOk || !hasScanPermission(context)) {
            stopHardwareScan()
            return
        }
        val adapterNow = adapter(context)
        if (adapterNow == null || !adapterNow.isEnabled) {
            stopHardwareScan()
            return
        }
        val scanner = runCatching { adapterNow.bluetoothLeScanner }.getOrNull() ?: return
        val nodeId = CoreHolder.trustedPeerNodeId()?.trim().orEmpty()
        val pcIdRaw = if (nodeId.length >= TOKEN_HEX_LENGTH) {
            tokenBytes(nodeId.take(TOKEN_HEX_LENGTH))
        } else {
            null
        }
        val filterKey = if (pcIdRaw != null) "pc:${nodeId.take(TOKEN_HEX_LENGTH)}" else "prefix"
        synchronized(scanLock) {
            if (hardwareScanning && scanFilterKey == filterKey) return
            if (hardwareScanning) {
                runCatching { scanner.stopScan(scanPendingIntent(context)) }
                hardwareScanning = false
                scanFilterKey = null
            }
            val payload = if (pcIdRaw != null) ByteArray(PAYLOAD_LENGTH) else ByteArray(5)
            payload[0] = 0x41
            payload[1] = 0x4C
            payload[2] = 0x52
            payload[3] = 0x4D
            payload[4] = AD_KIND_PC_BEACON.toByte()
            if (pcIdRaw != null) {
                pcIdRaw.copyInto(payload, destinationOffset = 5)
            }
            val mask = ByteArray(payload.size) { 0xFF.toByte() }
            val filter = ScanFilter.Builder()
                .setManufacturerData(COMPANY_ID, payload, mask)
                .build()
            val settings = ScanSettings.Builder()
                .setScanMode(ScanSettings.SCAN_MODE_LOW_POWER)
                .build()
            val started = runCatching {
                scanner.startScan(listOf(filter), settings, scanPendingIntent(context))
            }.onFailure { err ->
                Log.w(TAG, "PendingIntent startScan failed: ${err.message}")
            }.isSuccess
            if (started) {
                hardwareScanning = true
                scanFilterKey = filterKey
                Log.i(TAG, "PendingIntent BLE scan started ($filterKey)")
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun startBurstScan(reason: String) {
        val context = appContext ?: return
        if (!running || connected || !paired || !permissionOk || !hasScanPermission(context)) {
            return
        }
        val adapterNow = adapter(context)
        if (adapterNow == null || !adapterNow.isEnabled) return
        val scanner = runCatching { adapterNow.bluetoothLeScanner }.getOrNull() ?: return
        val nodeId = CoreHolder.trustedPeerNodeId()?.trim().orEmpty()
        val pcIdRaw = if (nodeId.length >= TOKEN_HEX_LENGTH) {
            tokenBytes(nodeId.take(TOKEN_HEX_LENGTH))
        } else {
            null
        }
        val payload = if (pcIdRaw != null) ByteArray(PAYLOAD_LENGTH) else ByteArray(5)
        payload[0] = 0x41
        payload[1] = 0x4C
        payload[2] = 0x52
        payload[3] = 0x4D
        payload[4] = AD_KIND_PC_BEACON.toByte()
        if (pcIdRaw != null) {
            pcIdRaw.copyInto(payload, destinationOffset = 5)
        }
        val mask = ByteArray(payload.size) { 0xFF.toByte() }
        val filter = ScanFilter.Builder()
            .setManufacturerData(COMPANY_ID, payload, mask)
            .build()
        val settings = ScanSettings.Builder()
            .setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY)
            .build()
        val callback = object : ScanCallback() {
            override fun onScanResult(callbackType: Int, result: ScanResult?) {
                stopBurstScan()
                onPcBeaconSeen(context)
            }

            override fun onBatchScanResults(results: MutableList<ScanResult>?) {
                if (results.isNullOrEmpty()) return
                stopBurstScan()
                onPcBeaconSeen(context)
            }

            override fun onScanFailed(errorCode: Int) {
                Log.d(TAG, "burst LOW_LATENCY scan failed: $errorCode")
                synchronized(scanLock) {
                    if (burstScanCallback === this) {
                        burstScanCallback = null
                        burstScanJob?.cancel()
                        burstScanJob = null
                    }
                }
            }
        }
        synchronized(scanLock) {
            burstScanJob?.cancel()
            burstScanJob = null
            burstScanCallback?.let { old ->
                if (hasScanPermission(context)) {
                    runCatching { scanner.stopScan(old) }
                }
            }
            burstScanCallback = null
            val started = runCatching {
                scanner.startScan(listOf(filter), settings, callback)
            }.onFailure { err ->
                Log.d(TAG, "burst LOW_LATENCY startScan failed: ${err.message}")
            }.isSuccess
            if (started) {
                burstScanCallback = callback
                burstScanJob = scope?.launch(Dispatchers.IO) {
                    delay(BURST_SCAN_MS)
                    stopBurstScan()
                }
                Log.i(TAG, "started ${BURST_SCAN_MS}ms LOW_LATENCY BLE burst scan ($reason)")
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun stopBurstScan() {
        val context = appContext ?: return
        synchronized(scanLock) {
            burstScanJob?.cancel()
            burstScanJob = null
            val callback = burstScanCallback ?: return
            burstScanCallback = null
            val scanner = runCatching { adapter(context)?.bluetoothLeScanner }.getOrNull()
            if (scanner != null && hasScanPermission(context)) {
                runCatching { scanner.stopScan(callback) }
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun stopHardwareScan() {
        stopBurstScan()
        val context = appContext ?: return
        synchronized(scanLock) {
            if (!hardwareScanning) return
            hardwareScanning = false
            scanFilterKey = null
            val scanner = runCatching { adapter(context)?.bluetoothLeScanner }.getOrNull()
            if (scanner != null && hasScanPermission(context)) {
                runCatching { scanner.stopScan(scanPendingIntent(context)) }
            }
            Log.i(TAG, "PendingIntent BLE scan stopped")
        }
    }

    private fun triggerBtWakeDebounced() {
        if (!running || connected || !paired) return
        val now = System.currentTimeMillis()
        if (now - lastWakeSentAt < BT_WAKE_DEBOUNCE_MS) return
        lastWakeSentAt = now
        Log.i(TAG, "sending BtWake to desktop over iroh")
        CoreHolder.sendBtWake()
    }

    /** Called by [BleScanReceiver] when hardware-filtered BLE detects the paired PC beacon. */
    fun onPcBeaconSeen(context: Context, onComplete: () -> Unit = {}) {
        val app = context.applicationContext
        val workScope = scope ?: CoroutineScope(SupervisorJob() + Dispatchers.IO)
        workScope.launch(Dispatchers.IO) {
            try {
                CoreHolder.attach(app)
                runCatching { CoreHolder.ensureClient() }
                if (!running) {
                    start(app, workScope)
                }
                if (connected) return@launch
                refreshFlags()
                updateState()
                val adapterNow = adapter(app)
                if (!permissionOk || !paired || adapterNow == null || !adapterNow.isEnabled) return@launch
                if (serverSocket == null && clientSocket == null) {
                    val thread = serverThread
                    if (thread == null || !thread.isAlive) {
                        startAcceptLoop()
                    } else {
                        thread.interrupt()
                    }
                }
                triggerBtWakeDebounced()
            } finally {
                onComplete()
            }
        }
    }

    /** Called when iroh comes online while RFCOMM is waiting: nudge desktop to dial. */
    fun onIrohOnlineWake() {
        if (!running || connected || !paired) return
        if (serverSocket != null) {
            triggerBtWakeDebounced()
        }
    }

    /**
     * Advertise the pairing marker in pairing mode, or the ordinary private
     * rotating token (`kind=0x02`, non-connectable) while already paired.
     */
    private fun maybeAdvertise() {
        if (!running || connected || !permissionOk || (!paired && !pairingMode)) {
            stopAdvertising()
            return
        }
        val token = currentAdvertiseToken()
        if (token.length != TOKEN_HEX_LENGTH) {
            stopAdvertising()
            return
        }
        startAdvertising(token)
    }

    /**
     * Enter pairing mode: switch advertising to the core's 10-byte pairing
     * marker (refreshed by the housekeeping poll) and start advertising if the
     * link is not already running. The normal near-field token resumes after
     * [stopPairingMarker] or after a successful pairing.
     */
    @Synchronized
    fun startPairingMarker() {
        val entering = !pairingMode
        pairingMode = true
        val context = appContext
        val runningScope = scope
        if (!running && context != null && runningScope != null) {
            start(context, runningScope)
            return
        }
        if (running && entering && runningScope != null) {
            housekeeping?.cancel()
            housekeeping = runningScope.launch(Dispatchers.IO) { housekeepingLoop() }
        }
        refreshFlags()
        updateState()
        if (!connected) maybeAdvertise()
    }

    fun isConnected(): Boolean = connected

    /** Switches from pairing-marker advertising to hardware-filtered PC beacon scan. */
    fun onPeerPaired() {
        if (!running) return
        refreshFlags()
        updateState()
        if (!connected && permissionOk && (paired || pairingMode)) {
            maybeAdvertise()
            ensureHardwareScan()
            if (serverSocket != null) triggerBtWakeDebounced()
        }
    }

    /** Wakes RFCOMM accept loop, hardware scan, and iroh BtWake immediately. */
    fun reconnectNow() {
        val context = appContext ?: return
        val runningScope = scope ?: return
        lastBtDropAt = 0L
        resetAcceptBackoff = true
        if (!running) {
            start(context, runningScope)
            return
        }
        refreshFlags()
        updateState()
        val thread = serverThread
        if (thread == null || !thread.isAlive) {
            startAcceptLoop()
        } else {
            thread.interrupt()
        }
        if (!connected && permissionOk && (paired || pairingMode)) {
            maybeAdvertise()
            ensureHardwareScan()
            if (paired) {
                startBurstScan("manual_reconnect")
                triggerBtWakeDebounced()
            }
        }
    }

    /** Ensures RFCOMM listener & PendingIntent scan recover cleanly on foreground resume. */
    fun onAppForeground() {
        val context = appContext ?: return
        if (!running) {
            scope?.let { start(context, it) }
            return
        }
        if (connected) return
        refreshFlags()
        updateState()
        val adapterNow = adapter(context)
        if (!permissionOk || adapterNow == null || !adapterNow.isEnabled) return
        if (!paired && !pairingMode) return

        val thread = serverThread
        if (serverSocket == null || thread == null || !thread.isAlive) {
            lastBtDropAt = 0L
            resetAcceptBackoff = true
            runCatching { serverSocket?.close() }
            serverSocket = null
            if (thread == null || !thread.isAlive) {
                startAcceptLoop()
            } else {
                thread.interrupt()
            }
        }

        ensureHardwareScan()
        maybeAdvertise()
        if (!pairingMode) {
            if (paired) startBurstScan("foreground_or_unlock")
            if (serverSocket != null) triggerBtWakeDebounced()
        }
    }

    /** Leave pairing mode; switch from marker advertising to hardware PC beacon scan. */
    @Synchronized
    fun stopPairingMarker() {
        if (!pairingMode) return
        pairingMode = false
        stopAdvertising()
        if (!running) {
            updateState()
            return
        }
        refreshFlags()
        if (connected) {
            updateState()
            return
        }
        ensureHardwareScan()
        // Resume the ordinary non-connectable near-field token when paired.
        maybeAdvertise()
        updateState()
    }

    // -- RFCOMM server --------------------------------------------------------------------

    /**
     * Best-effort local classic Bluetooth address for the stage-1 handshake.
     * Android 10+ usually hides the real address from apps; when it does, the
     * PC falls back to the BLE address captured from the pairing advertisement.
     */
    @SuppressLint("MissingPermission")
    fun localBluetoothAddress(context: Context): String? {
        val candidates = mutableListOf<String?>()
        if (hasPermissions(context)) {
            val adapter = adapter(context)
            if (adapter != null) {
                runCatching { candidates.add(adapter.address) }
            }
        }
        runCatching {
            candidates.add(
                Settings.Secure.getString(context.contentResolver, "bluetooth_address"),
            )
        }
        return candidates.asSequence()
            .filterNotNull()
            .map { it.trim().uppercase() }
            .firstOrNull(::isRealBluetoothAddress)
    }

    private fun isRealBluetoothAddress(mac: String): Boolean {
        if (!Regex("^([0-9A-F]{2}:){5}[0-9A-F]{2}$").matches(mac)) return false
        return mac != "02:00:00:00:00:00" && mac != "00:00:00:00:00:00" && mac != "FF:FF:FF:FF:FF:FF"
    }

    /**
     * Stable app-scoped BLE identifier sent to the PC. It is deliberately not
     * MAC-shaped: the PC uses the actual BLE address captured from the pairing
     * advertisement for the WinRT pair request.
     */
    fun localBleId(context: Context): String {
        val prefs = context.applicationContext
            .getSharedPreferences("airloom_settings", Context.MODE_PRIVATE)
        prefs.getString("ble_pairing_id", null)?.takeIf { it.isNotBlank() }?.let { return it }
        val id = UUID.randomUUID().toString()
        prefs.edit().putString("ble_pairing_id", id).apply()
        return id
    }

    /**
     * Ask the OS to make the phone discoverable so Windows can initiate the
     * system pairing. The phone never starts bonding itself: Android→Windows
     * SSP is rejected as a key mismatch on the Windows side. Windows initiates
     * the pairing after the phone becomes discoverable, and the user confirms
     * the system dialogs on both sides.
     */
    fun requestDiscoverable(context: Context, seconds: Int = 60): Boolean {
        if (!hasPermissions(context)) return false
        val adapter = adapter(context)
        if (adapter == null || !adapter.isEnabled) return false
        return runCatching {
            val intent = Intent(BluetoothAdapter.ACTION_REQUEST_DISCOVERABLE).apply {
                putExtra(BluetoothAdapter.EXTRA_DISCOVERABLE_DURATION, seconds.coerceIn(1, 300))
                if (context !is Activity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
            true
        }.getOrDefault(false)
    }

    /** True while the system has the phone in discoverable (connectable) mode. */
    fun isDiscoverable(context: Context): Boolean {
        if (!hasPermissions(context)) return false
        val adapter = adapter(context) ?: return false
        return runCatching {
            adapter.scanMode == BluetoothAdapter.SCAN_MODE_CONNECTABLE_DISCOVERABLE
        }.getOrDefault(false)
    }

    /** True when the phone is already system-paired with the desktop MAC from the QR. */
    fun isBonded(mac: String): Boolean {
        val context = appContext ?: return false
        if (!hasPermissions(context)) return false
        val adapter = adapter(context) ?: return false
        return runCatching {
            adapter.bondedDevices.any { it.address.equals(mac, ignoreCase = true) }
        }.getOrDefault(false)
    }

    @SuppressLint("MissingPermission")
    private fun openServerSocket(adapter: BluetoothAdapter, uuid: UUID): BluetoothServerSocket? {
        var listenError: String? = null
        val server = runCatching { adapter.listenUsingRfcommWithServiceRecord(SERVICE_NAME, uuid) }
            .onFailure {
                Log.w(TAG, "RFCOMM listen failed: ${it.message}")
                listenError = it.message ?: it.javaClass.simpleName
            }
            .getOrNull()
        if (server == null) {
            _diag.value = _diag.value.copy(message = "RFCOMM 监听失败: ${listenError ?: "未知错误"}")
            return null
        }
        serverSocket = server
        _diag.value = _diag.value.copy(message = "RFCOMM 监听中")
        Log.i(TAG, "RFCOMM listening as $SERVICE_NAME")
        if (paired && !connected) triggerBtWakeDebounced()
        return server
    }

    private fun acceptLoop(epoch: Long) {
        var backoffIndex = 0
        while (running && epoch == acceptEpoch) {
            // Clear any stale interrupt flag left by reconnectNow() / STATE_ON
            // while a connection was tearing down so sleep/accept runs cleanly.
            Thread.interrupted()
            if (resetAcceptBackoff) {
                resetAcceptBackoff = false
                backoffIndex = 0
            }
            val context = appContext ?: break
            if (!hasPermissions(context)) {
                sleep(BACKOFF_MS[0])
                continue
            }
            val adapter = adapter(context)
            if (adapter == null || !adapter.isEnabled) {
                Log.i(TAG, "adapter unavailable; waiting for STATE_ON to resume RFCOMM listen")
                backoffIndex = 0
                sleep(TOKEN_POLL_MS)
                continue
            }
            val uuid = serviceUuid() ?: break
            val existing = serverSocket
            val server = if (existing != null) {
                existing
            } else {
                val created = openServerSocket(adapter, uuid)
                if (created == null) {
                    sleep(BACKOFF_MS[backoffIndex])
                    backoffIndex = (backoffIndex + 1).coerceAtMost(BACKOFF_MS.lastIndex)
                    continue
                }
                created
            }
            var acceptFailed = false
            var acceptedSocket: BluetoothSocket? = null
            try {
                val socket = server.accept()
                backoffIndex = 0
                if (socket == null) continue
                if (!running) {
                    runCatching { socket.close() }
                    break
                }
                acceptedSocket = socket
            } catch (err: IOException) {
                if (running) Log.i(TAG, "RFCOMM accept ended: ${err.message}")
                acceptFailed = true
                backoffIndex = (backoffIndex + 1).coerceAtMost(BACKOFF_MS.lastIndex)
            } catch (err: SecurityException) {
                Log.w(TAG, "RFCOMM accept denied: ${err.message}")
                acceptFailed = true
                backoffIndex = (backoffIndex + 1).coerceAtMost(BACKOFF_MS.lastIndex)
            } catch (err: Exception) {
                if (running) Log.w(TAG, "RFCOMM accept error: ${err.message}")
                acceptFailed = true
                backoffIndex = (backoffIndex + 1).coerceAtMost(BACKOFF_MS.lastIndex)
            } finally {
                // Close the listening server socket immediately once accept() returns
                // (or fails) so SDP teardown never collides with rebuild after disconnect.
                runCatching { server.close() }
                if (serverSocket === server) serverSocket = null
            }
            if (acceptedSocket != null) {
                handleConnection(acceptedSocket)
            } else if (running && acceptFailed) {
                sleep(BACKOFF_MS[backoffIndex])
            }
        }
    }

    private fun handleConnection(socket: BluetoothSocket) {
        val client = CoreHolder.clientOrNull()
        if (client == null) {
            Log.w(TAG, "core missing; closing RFCOMM peer")
            runCatching { socket.close() }
            return
        }
        val out = try {
            socket.outputStream
        } catch (err: IOException) {
            Log.i(TAG, "RFCOMM output stream unavailable: ${err.message}")
            runCatching { socket.close() }
            return
        }
        var keepaliveJob: Job? = null
        var oldSocket: BluetoothSocket? = null
        val myGeneration = synchronized(writeLock) {
            oldSocket = clientSocket?.takeIf { it !== socket }
            connectionGeneration += 1
            clientSocket = socket
            output = out
            connectionGeneration
        }
        oldSocket?.let { runCatching { it.close() } }
        try {
            lastRxAt = System.currentTimeMillis()
            pingSent = false
            keepaliveJob = scope?.launch(Dispatchers.IO) {
                while (isActive && running && connectionGeneration == myGeneration && clientSocket === socket) {
                    delay(1_000L)
                    val idle = System.currentTimeMillis() - lastRxAt
                    if (idle >= KEEPALIVE_TIMEOUT_MS) {
                        Log.w(TAG, "RFCOMM keepalive timeout (${idle}ms); closing half-open socket")
                        closeClientSocket("keepalive timeout", socket)
                        break
                    }
                    if (connected && idle >= KEEPALIVE_IDLE_MS && !pingSent) {
                        pingSent = true
                        runCatching { client.btPing() }
                    }
                }
            }
            // One buffered reader for the whole session so bytes between the
            // first frame and the BtLink stream are never lost.
            val input = DataInputStream(BufferedInputStream(socket.inputStream))
            val first = readBootstrapFrame(input)
            if (first == null) {
                Log.i(TAG, "RFCOMM peer closed before bootstrap")
                return
            }
            lastRxAt = System.currentTimeMillis()
            val peerAddr = runCatching { socket.remoteDevice?.address }.getOrNull().orEmpty()
            val reply = try {
                client.btPairAnswer(peerAddr, first)
            } catch (err: Exception) {
                Log.w(TAG, "btPairAnswer: ${err.message}")
                return
            }
            if (reply != null) {
                // Pairing bootstrap: answer the PC, then host the encrypted
                // link. The PC's BtLink client hello follows in the stream.
                // 此时尚未挂载核心输出；同步写入不持 writeLock，close/stop 可打断。
                writeFrame(out, reply)
                lastRxAt = System.currentTimeMillis()
                // Proof only proves the phone knows the six-digit code. Do not
                // enter the paired read loop or attach until the PC has also
                // proved the code in its Confirm frame bound to this challenge.
                val confirmPayload = readBootstrapFrame(input)
                if (confirmPayload == null) {
                    Log.i(TAG, "RFCOMM peer closed before pairing confirmation")
                    return
                }
                lastRxAt = System.currentTimeMillis()
                val confirmed = try {
                    client.btPairConfirm(peerAddr, confirmPayload)
                } catch (err: Exception) {
                    Log.w(TAG, "btPairConfirm: ${err.message}")
                    return
                }
                if (!confirmed) {
                    Log.w(TAG, "btPairConfirm rejected the PC proof")
                    return
                }
                val initial = runCatching { client.btAttach(MAX_MTU.toUShort(), null) }
                    .onFailure { Log.w(TAG, "btAttach: ${it.message}") }
                    .getOrDefault(ByteArray(0))
                if (initial.isNotEmpty()) {
                    out.write(initial)
                    out.flush()
                }
                markConnected()
            } else {
                // Already-paired reconnection: the first frame is the PC's
                // BtLink client hello. Attach as host and feed it as-is.
                val initial = runCatching { client.btAttach(MAX_MTU.toUShort(), null) }
                    .onFailure { Log.w(TAG, "btAttach: ${it.message}") }
                    .getOrDefault(ByteArray(0))
                if (initial.isNotEmpty()) {
                    out.write(initial)
                    out.flush()
                }
                markConnected()
                client.btFeed(framed(first))
            }
            if (!runCatching { client.btReady() }.getOrDefault(false)) {
                Log.w(TAG, "core reports the Bluetooth link not ready")
            }
            Log.i(TAG, "RFCOMM peer connected")
            val buffer = ByteArray(16 * 1024)
            while (running) {
                val read = input.read(buffer)
                if (read < 0) break
                if (read == 0) continue
                lastRxAt = System.currentTimeMillis()
                pingSent = false
                client.btFeed(buffer.copyOf(read))
            }
        } catch (err: IOException) {
            if (running) Log.i(TAG, "RFCOMM read ended: ${err.message}")
        } catch (err: Exception) {
            Log.w(TAG, "RFCOMM session error: ${err.message}")
        } finally {
            keepaliveJob?.cancel()
            val isCurrentGeneration = connectionGeneration == myGeneration
            if (isCurrentGeneration) {
                synchronized(writeLock) {
                    if (clientSocket === socket) {
                        clientSocket = null
                        output = null
                    }
                }
            }
            runCatching { socket.close() }
            if (!isCurrentGeneration) {
                Log.i(TAG, "stale RFCOMM session ended; keeping active session")
                return
            }
            connected = false
            lastBtDropAt = 0L
            runCatching { CoreHolder.clientOrNull()?.btDetach() }
            // Re-publish the RFCOMM SDP listener immediately on disconnect if
            // Bluetooth is still on, so BLE advertising and PC dials find it right away.
            val ctx = appContext
            val adapterNow = ctx?.let { adapter(it) }
            val uuid = serviceUuid()
            if (running && ctx != null && hasPermissions(ctx) && adapterNow?.isEnabled == true && uuid != null && serverSocket == null) {
                openServerSocket(adapterNow, uuid)
            }
            updateState()
            Log.i(TAG, "RFCOMM peer disconnected")
            ensureHardwareScan()
            maybeAdvertise()
        }
    }

    /** Read one 4-byte big-endian length-prefixed frame; null on clean EOF. */
    private fun readBootstrapFrame(input: DataInputStream): ByteArray? {
        val header = ByteArray(4)
        var read = 0
        while (read < 4) {
            val n = input.read(header, read, 4 - read)
            if (n < 0) {
                if (read == 0) return null
                throw IOException("truncated bootstrap length")
            }
            read += n
        }
        val length = ((header[0].toInt() and 0xFF) shl 24) or
            ((header[1].toInt() and 0xFF) shl 16) or
            ((header[2].toInt() and 0xFF) shl 8) or
            (header[3].toInt() and 0xFF)
        if (length < 1 || length > MAX_BOOTSTRAP_FRAME) {
            throw IOException("bootstrap frame length $length out of range")
        }
        val payload = ByteArray(length)
        input.readFully(payload)
        return payload
    }

    /** Prefix a payload with its 4-byte big-endian length, as BtLink frames do. */
    private fun framed(payload: ByteArray): ByteArray {
        val length = payload.size
        val frame = ByteArray(4 + length)
        frame[0] = (length ushr 24).toByte()
        frame[1] = (length ushr 16).toByte()
        frame[2] = (length ushr 8).toByte()
        frame[3] = length.toByte()
        System.arraycopy(payload, 0, frame, 4, length)
        return frame
    }

    private fun writeFrame(out: OutputStream, payload: ByteArray) {
        out.write(framed(payload))
        out.flush()
    }

    /**
     * 关闭当前 RFCOMM 会话；传入 [expected] 时仅当它仍是当前会话才清理字段，
     * 否则只关闭旧 socket，避免旧回调误关重连后的新会话。返回是否关闭了当前会话。
     */
    private fun closeClientSocket(reason: String, expected: BluetoothSocket? = null): Boolean {
        var currentToClose: BluetoothSocket? = null
        var staleToClose: BluetoothSocket? = null
        synchronized(writeLock) {
            val current = clientSocket
            if (current != null && (expected == null || current === expected)) {
                Log.i(TAG, "closing RFCOMM: $reason")
                clientSocket = null
                output = null
                currentToClose = current
            } else if (expected != null && current !== expected) {
                staleToClose = expected
            }
        }
        currentToClose?.let { runCatching { it.close() } }
        staleToClose?.let { runCatching { it.close() } }
        return currentToClose != null
    }

    private fun adapter(context: Context): BluetoothAdapter? =
        context.getSystemService(BluetoothManager::class.java)?.adapter

    private fun sleep(millis: Long) {
        if (resetAcceptBackoff) return
        try {
            Thread.sleep(millis)
        } catch (err: InterruptedException) {
            // Woken by a Bluetooth state change: fall through so acceptLoop
            // retries immediately instead of finishing the backoff sleep.
        }
    }
}

