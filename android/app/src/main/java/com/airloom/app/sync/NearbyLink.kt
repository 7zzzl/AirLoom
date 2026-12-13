package com.airloom.app.sync

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothStatusCodes
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.wifi.WifiInfo
import android.net.wifi.p2p.WifiP2pConfig
import android.net.wifi.p2p.WifiP2pInfo
import android.net.wifi.p2p.WifiP2pManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelUuid
import android.util.Log
import androidx.core.content.ContextCompat
import com.airloom.app.data.AppSettings
import com.airloom.app.util.sha256Hex
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import uniffi.airloom_core.FfiWifiDirectOffer
import java.net.InetSocketAddress
import java.net.Socket
import java.security.MessageDigest
import java.util.ArrayDeque
import java.util.UUID

/**
 * Phone side of the near-field links:
 *
 * * BLE GATT client for clipboard text, notifications and control frames.
 * * On-demand Wi-Fi Direct join for images/files. Large sockets are created
 *   from the direct network's [Network.getSocketFactory] so Android cannot
 *   silently route them over 5G.
 *
 * Both links are optional. If Bluetooth is off, the host lacks the peripheral
 * role, or Wi-Fi Direct is unavailable, iroh keeps working unchanged.
 */
object NearbyLink {
    private const val TAG = "AirLoomNearby"
    private val SERVICE_UUID = UUID.fromString("8f1d2a10-7c4b-4e0a-9b11-6f0d5c2a3e71")
    private val WRITE_UUID = UUID.fromString("8f1d2a11-7c4b-4e0a-9b11-6f0d5c2a3e71")
    private val CCCD_UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
    private const val TARGET_MTU = 517

    private val main = Handler(Looper.getMainLooper())
    private var appContext: Context? = null
    private var scope: CoroutineScope? = null
    private var scanJob: Job? = null
    private var scanTimeout: Job? = null
    private var activeScan: ScanCallback? = null
    @Volatile private var gatt: BluetoothGatt? = null
    @Volatile private var writeChar: BluetoothGattCharacteristic? = null
    @Volatile private var connectedDevice: BluetoothDevice? = null
    private var mtu = 23
    private val writeQueue = ArrayDeque<ByteArray>()
    @Volatile private var writing = false

    private var p2p: WifiP2pManager? = null
    private var p2pChannel: WifiP2pManager.Channel? = null
    private var p2pReceiver: BroadcastReceiver? = null
    private var pendingOffer: FfiWifiDirectOffer? = null
    private var pendingTimeout: Job? = null
    @Volatile private var wfdSocket: Socket? = null
    private var wfdJob: Job? = null
    private var wfdIdle: Job? = null
    @Volatile private var wfdSsid: String? = null

    fun start(context: Context, scope: CoroutineScope) {
        appContext = context.applicationContext
        this.scope = scope
        if (!hasBluetoothPermission(context)) {
            Log.i(TAG, "Bluetooth permissions missing; staying on iroh")
            return
        }
        scanJob?.cancel()
        scanJob = scope.launch(Dispatchers.IO) {
            var delayMs = 1_000L
            while (isActive) {
                if (gatt == null) scanOnce()
                delay(delayMs)
                delayMs = (delayMs * 2).coerceAtMost(30_000L)
            }
        }
    }

    fun stop() {
        scanJob?.cancel()
        scanJob = null
        runCatching { gatt?.disconnect(); gatt?.close() }
        gatt = null
        writeChar = null
        connectedDevice = null
        writeQueue.clear()
        writing = false
        CoreHolder.clientOrNull()?.nearbyDetach()
        disconnectWifiDirect()
    }

    /** UI hook when the file card opens or a file is dragged in. */
    fun prepareHighSpeed() {
        val context = appContext ?: return
        if (!hasBluetoothPermission(context)) return
        CoreHolder.clientOrNull()?.prepareHighSpeedChannel()
    }

    @SuppressLint("MissingPermission")
    private fun scanOnce() {
        val context = appContext ?: return
        if (activeScan != null) return
        val adapter = context.getSystemService(BluetoothManager::class.java)?.adapter ?: return
        if (!adapter.isEnabled) return
        val scanner = adapter.bluetoothLeScanner ?: return
        val settings = ScanSettings.Builder()
            .setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY)
            .build()
        val callback = object : ScanCallback() {
            override fun onScanResult(callbackType: Int, result: ScanResult) {
                val device = result.device ?: return
                if (connectedDevice?.address == device.address) return
                stopScan(scanner, this)
                connect(device, result)
            }

            override fun onScanFailed(errorCode: Int) {
                Log.w(TAG, "BLE scan failed: $errorCode")
                stopScan(scanner, this)
            }
        }
        activeScan = callback
        // The host advertises its UUID inside a service-data section so the
        // whole legacy payload stays within 31 bytes; scan unfiltered and
        // validate the service data below.
        runCatching { scanner.startScan(null, settings, callback) }
            .onFailure {
                Log.w(TAG, "startScan: ${it.message}")
                activeScan = null
            }
        scanTimeout?.cancel()
        scanTimeout = scope?.launch(Dispatchers.IO) {
            delay(6_000)
            stopScan(scanner, callback)
        }
    }

    @SuppressLint("MissingPermission")
    private fun stopScan(scanner: android.bluetooth.le.BluetoothLeScanner, callback: ScanCallback) {
        if (activeScan !== callback) return
        activeScan = null
        scanTimeout?.cancel()
        runCatching { scanner.stopScan(callback) }
    }

    @SuppressLint("MissingPermission")
    private fun connect(device: BluetoothDevice, result: ScanResult) {
        val context = appContext ?: return
        val serviceData = result.scanRecord?.getServiceData(ParcelUuid(SERVICE_UUID))
        if (serviceData == null || serviceData.size < 8) return
        val badge = serviceData.copyOf(8)
        val expected = expectedBadge()
        if (expected == null || !badge.contentEquals(expected)) {
            Log.i(TAG, "ignoring AirLoom host without a matching paired badge")
            return
        }
        connectedDevice = device
        gatt = device.connectGatt(context, false, gattCallback, BluetoothDevice.TRANSPORT_LE)
    }

    private fun expectedBadge(): ByteArray? {
        val hostId = CoreHolder.trustedPeerHint() ?: return null
        val digest = MessageDigest.getInstance("SHA-256")
            .digest(("airloom-ble-badge-v1" + hostId).toByteArray())
        return digest.copyOf(8)
    }

    private val gattCallback = object : BluetoothGattCallback() {
        @SuppressLint("MissingPermission")
        override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, newState: Int) {
            if (newState == BluetoothProfile.STATE_CONNECTED) {
                gatt.requestMtu(TARGET_MTU)
            } else {
                abandonGatt(gatt)
                closeWfd("BLE disconnected", true, releaseGroup = true)
                CoreHolder.clientOrNull()?.nearbyDetach()
            }
        }

        @SuppressLint("MissingPermission")
        override fun onMtuChanged(gatt: BluetoothGatt, mtu: Int, status: Int) {
            this@NearbyLink.mtu = mtu.coerceAtLeast(23)
            gatt.discoverServices()
        }

        @SuppressLint("MissingPermission")
        override fun onServicesDiscovered(gatt: BluetoothGatt, status: Int) {
            if (status != BluetoothGatt.GATT_SUCCESS) {
                Log.w(TAG, "service discovery failed: $status")
                abandonGatt(gatt)
                return
            }
            val service = gatt.getService(SERVICE_UUID)
            val characteristic = service?.getCharacteristic(WRITE_UUID)
            if (characteristic == null) {
                Log.w(TAG, "AirLoom GATT service or characteristic missing")
                abandonGatt(gatt)
                return
            }
            writeChar = characteristic
            gatt.setCharacteristicNotification(characteristic, true)
            val descriptor = characteristic.getDescriptor(CCCD_UUID)
            if (descriptor != null) {
                if (Build.VERSION.SDK_INT >= 33) {
                    gatt.writeDescriptor(
                        descriptor,
                        BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE,
                    )
                } else {
                    @Suppress("DEPRECATION")
                    descriptor.value = BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
                    @Suppress("DEPRECATION")
                    gatt.writeDescriptor(descriptor)
                }
            }
            runCatching {
                CoreHolder.refreshStatus()
                val hint = CoreHolder.trustedPeerHint()
                // ATT reserves three bytes of every notification/write.
                CoreHolder.clientOrNull()?.nearbyAttach(
                    (this@NearbyLink.mtu - 3).coerceAtLeast(20).toUShort(),
                    hint,
                )
            }.onFailure { Log.w(TAG, "nearbyAttach: ${it.message}") }
        }

        override fun onCharacteristicWrite(
            gatt: BluetoothGatt,
            characteristic: BluetoothGattCharacteristic,
            status: Int,
        ) {
            writing = false
            drainWrites()
        }

        @Deprecated("Deprecated in Java")
        @Suppress("DEPRECATION")
        override fun onCharacteristicChanged(
            gatt: BluetoothGatt,
            characteristic: BluetoothGattCharacteristic,
        ) {
            val value = characteristic.value ?: return
            CoreHolder.clientOrNull()?.nearbyReceive(value)
        }

        override fun onCharacteristicChanged(
            gatt: BluetoothGatt,
            characteristic: BluetoothGattCharacteristic,
            value: ByteArray,
        ) {
            CoreHolder.clientOrNull()?.nearbyReceive(value)
        }
    }

    /** Drops a half-open GATT connection so the scan loop can retry. */
    @SuppressLint("MissingPermission")
    private fun abandonGatt(target: BluetoothGatt) {
        runCatching {
            target.disconnect()
            target.close()
        }
        if (gatt === target) gatt = null
        if (connectedDevice?.address == target.device.address) connectedDevice = null
        writeChar = null
        writeQueue.clear()
        writing = false
    }

    /** Called by the core callback after it encrypts one fragment. */
    fun sendChunk(data: ByteArray) {
        main.post {
            if (writeChar == null) return@post
            writeQueue.addLast(data)
            drainWrites()
        }
    }

    @SuppressLint("MissingPermission")
    private fun drainWrites() {
        if (writing || writeChar == null) return
        val next = writeQueue.pollFirst() ?: return
        val gatt = gatt ?: return
        val characteristic = writeChar ?: return
        writing = true
        val ok = if (Build.VERSION.SDK_INT >= 33) {
            gatt.writeCharacteristic(
                characteristic,
                next,
                BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT,
            ) == BluetoothStatusCodes.SUCCESS
        } else {
            @Suppress("DEPRECATION")
            characteristic.writeType = BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT
            @Suppress("DEPRECATION")
            characteristic.value = next
            @Suppress("DEPRECATION")
            gatt.writeCharacteristic(characteristic)
        }
        if (!ok) {
            writing = false
            main.postDelayed({ drainWrites() }, 50)
        }
    }

    /** BLE offer for the host's on-demand access point. */
    fun onWifiDirectOffer(offer: FfiWifiDirectOffer) {
        if (Build.VERSION.SDK_INT < 29) {
            CoreHolder.clientOrNull()?.setWifiDirectFailed("Android 10+ is required")
            return
        }
        if (!hasWifiDirectPermission()) {
            CoreHolder.clientOrNull()?.setWifiDirectFailed("nearby Wi-Fi permission missing")
            return
        }
        main.post {
            if (wfdSocket?.isConnected == true && wfdSsid == offer.ssid) {
                // The host republished the same access point while a transfer
                // is running; keep the authenticated socket instead of
                // tearing the group down and reconnecting.
                touchWfd()
                return@post
            }
            pendingOffer = offer
            connectWifiDirect(offer)
        }
    }

    @SuppressLint("MissingPermission")
    private fun ensureP2p(): Boolean {
        if (p2p != null && p2pChannel != null) return true
        val context = appContext ?: return false
        val manager = context.getSystemService(WifiP2pManager::class.java) ?: return false
        val channel = manager.initialize(context, Looper.getMainLooper()) {
            Log.w(TAG, "Wi-Fi Direct channel lost")
        } ?: return false
        p2p = manager
        p2pChannel = channel
        return true
    }

    @SuppressLint("MissingPermission")
    private fun connectWifiDirect(offer: FfiWifiDirectOffer) {
        if (!ensureP2p()) {
            CoreHolder.clientOrNull()?.setWifiDirectFailed("Wi-Fi Direct service unavailable")
            return
        }
        val manager = p2p ?: return
        val channel = p2pChannel ?: return
        val config = try {
            WifiP2pConfig.Builder()
                .setNetworkName(offer.ssid)
                .setPassphrase(offer.passphrase)
                .build()
        } catch (err: Exception) {
            CoreHolder.clientOrNull()?.setWifiDirectFailed("credentials: ${err.message}")
            return
        }
        registerP2pReceiver(offer)
        manager.connect(channel, config, object : WifiP2pManager.ActionListener {
            override fun onSuccess() {
                Log.i(TAG, "Wi-Fi Direct join requested for ${offer.ssid}")
            }

            override fun onFailure(reason: Int) {
                CoreHolder.clientOrNull()?.setWifiDirectFailed("Wi-Fi Direct join: $reason")
                unregisterP2pReceiver()
            }
        })
        pendingTimeout?.cancel()
        pendingTimeout = scope?.launch(Dispatchers.IO) {
            delay(8_000)
            if (pendingOffer != null) {
                CoreHolder.clientOrNull()?.setWifiDirectFailed("Wi-Fi Direct join timeout")
                unregisterP2pReceiver()
            }
        }
    }

    private fun registerP2pReceiver(offer: FfiWifiDirectOffer) {
        unregisterP2pReceiver()
        val context = appContext ?: return
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                if (intent.action != WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION) return
                val info: WifiP2pInfo = if (Build.VERSION.SDK_INT >= 33) {
                    intent.getParcelableExtra(
                        WifiP2pManager.EXTRA_WIFI_P2P_INFO,
                        WifiP2pInfo::class.java,
                    )
                } else {
                    @Suppress("DEPRECATION")
                    intent.getParcelableExtra(WifiP2pManager.EXTRA_WIFI_P2P_INFO)
                } ?: return
                if (!info.groupFormed) return
                unregisterP2pReceiver()
                pendingOffer = null
                pendingTimeout?.cancel()
                verifyDataLink(offer)
            }
        }
        val filter = IntentFilter(WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION)
        if (Build.VERSION.SDK_INT >= 33) {
            context.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            @Suppress("DEPRECATION")
            context.registerReceiver(receiver, filter)
        }
        p2pReceiver = receiver
    }

    private fun unregisterP2pReceiver() {
        val context = appContext ?: return
        val receiver = p2pReceiver ?: return
        runCatching { context.unregisterReceiver(receiver) }
        p2pReceiver = null
    }

    /**
     * Authenticates the direct socket, then hands it to the core as the
     * encrypted Data transport. The socket is bound to the Wi-Fi Direct
     * [Network] for its whole lifetime, so payload can never fall back to 5G.
     */
    private fun verifyDataLink(offer: FfiWifiDirectOffer) {
        val context = appContext ?: return
        val client = CoreHolder.clientOrNull() ?: return
        scope?.launch(Dispatchers.IO) {
            closeWfd("replaced", false)
            val network = findDirectNetwork(context, offer)
            if (network == null) {
                client.setWifiDirectFailed("no direct network")
                closeWfd("no direct network", false, releaseGroup = true)
                return@launch
            }
            runCatching {
                val socket = network.socketFactory.createSocket()
                socket.connect(InetSocketAddress(offer.hostIp, offer.port.toInt()), 3_000)
                socket.soTimeout = 3_000
                socket.getOutputStream().write(offer.token.toByteArray())
                // Read the greeting one byte at a time: a BufferedReader could
                // swallow the first tunnel frame that follows the newline.
                val input = socket.getInputStream()
                val greeting = StringBuilder()
                while (greeting.length < 32) {
                    val next = input.read()
                    if (next < 0) break
                    greeting.append(next.toChar())
                    if (next == '\n'.code) break
                }
                check(greeting.trim() == "AIRLOOM-WFD/1") { "unexpected greeting" }
                socket.soTimeout = 0
                wfdSocket = socket
                wfdSsid = offer.ssid
                client.wfdAttach(offer.token, false)
                touchWfd()
                Log.i(TAG, "Wi-Fi Direct data tunnel ready on $network")
                startWfdReader(socket, client)
            }.onFailure {
                closeWfd("data link: ${it.message}", true, releaseGroup = true)
            }
        }
    }

    private fun startWfdReader(socket: Socket, client: uniffi.airloom_core.AirLoomClient) {
        wfdJob = scope?.launch(Dispatchers.IO) {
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
                Log.i(TAG, "Wi-Fi Direct read ended: ${err.message}")
            } finally {
                closeWfd("socket closed", true, socket, releaseGroup = true)
            }
        }
    }

    /** Core -> phone encrypted WFD frame. Called on the core callback thread. */
    fun onWfdChunk(data: ByteArray) {
        val socket = wfdSocket ?: return
        runCatching {
            synchronized(socket) {
                socket.getOutputStream().write(data)
                socket.getOutputStream().flush()
            }
            touchWfd()
        }.onFailure {
            closeWfd("write: ${it.message}", true, socket, releaseGroup = true)
        }
    }

    private fun touchWfd() {
        wfdIdle?.cancel()
        wfdIdle = scope?.launch(Dispatchers.IO) {
            delay(30_000)
            if (wfdSocket != null) {
                Log.i(TAG, "Wi-Fi Direct idle for 30s, releasing")
                closeWfd("idle timeout", true, releaseGroup = true)
            }
        }
    }

    private fun closeWfd(
        reason: String,
        failed: Boolean,
        only: Socket? = null,
        releaseGroup: Boolean = false,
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
        if (releaseGroup) {
            runCatching {
                val manager = p2p ?: return@runCatching
                val channel = p2pChannel ?: return@runCatching
                manager.removeGroup(channel, null)
            }
        }
    }

    @Suppress("DEPRECATION")
    private fun findDirectNetwork(context: Context, offer: FfiWifiDirectOffer): Network? {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return null
        val candidates = cm.allNetworks.toList()
        // SSID is location-sensitive and may be redacted with
        // neverForLocation, so fall through to the group-owner address that is
        // already in the offer. Never use the active mobile network: a match
        // must be the p2p interface or the offer's host address.
        return candidates.firstOrNull { network ->
            val info = cm.getNetworkCapabilities(network)?.transportInfo as? WifiInfo
            val name = info?.ssid?.trim('"') ?: ""
            name == offer.ssid || (name.isNotEmpty() && name.contains(offer.ssid))
        } ?: candidates.firstOrNull { network ->
            val link = cm.getLinkProperties(network) ?: return@firstOrNull false
            link.interfaceName?.startsWith("p2p") == true ||
                link.linkAddresses.any { it.address.hostAddress == offer.hostIp } ||
                link.routes.any { it.gateway?.hostAddress == offer.hostIp }
        }
    }

    private fun disconnectWifiDirect() {
        unregisterP2pReceiver()
        pendingTimeout?.cancel()
        pendingOffer = null
        closeWfd("stopped", false, releaseGroup = true)
    }

    private fun hasBluetoothPermission(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < 31) return true
        return ContextCompat.checkSelfPermission(context, Manifest.permission.BLUETOOTH_SCAN) ==
            PackageManager.PERMISSION_GRANTED &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.BLUETOOTH_CONNECT) ==
            PackageManager.PERMISSION_GRANTED
    }

    private fun hasWifiDirectPermission(): Boolean {
        if (Build.VERSION.SDK_INT < 33) return true
        val context = appContext ?: return false
        return ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.NEARBY_WIFI_DEVICES,
        ) == PackageManager.PERMISSION_GRANTED
    }
}
