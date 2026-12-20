package com.airloom.app.ui

import android.Manifest
import android.content.pm.PackageManager
import android.util.Base64
import android.util.Log
import android.util.Size
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import com.airloom.app.sync.BluetoothNearby
import com.airloom.app.sync.CoreHolder
import com.airloom.app.ui.components.AirLoomDialog
import com.airloom.app.ui.components.AirLoomDialogTextField
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirBlueSoft
import com.airloom.app.ui.theme.AirCanvas
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirHairline
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.AirSub
import com.airloom.app.ui.theme.airCard
import com.airloom.app.util.SystemSettingsNavigator
import com.airloom.app.util.findActivity
import com.airloom.app.util.runCatchingCancellable
import com.google.mlkit.vision.barcode.BarcodeScannerOptions
import com.google.mlkit.vision.barcode.BarcodeScanning
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.common.InputImage
import kotlinx.coroutines.CancellableContinuation
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import org.json.JSONObject
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.coroutines.resume

private const val PAIR_V1_PREFIX = "airloom://pair/v1/"
private const val STAGE2_WAIT_MS = 35_000L
private const val TAG = "AirLoomPairing"

private sealed interface PairQrResult {
    data class Ok(
        val name: String,
        val code: String,
        val rawPayload: String,
        val pcBtMac: String?,
    ) : PairQrResult
    data class Error(val title: String, val message: String) : PairQrResult
}

private fun isSixDigitCode(code: String): Boolean =
    code.length == 6 && code.all { it in '0'..'9' }

private fun decodePairQrBody(body: String): String? {
    val variants = listOf(
        Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP,
        Base64.URL_SAFE or Base64.NO_WRAP,
    )
    for (flags in variants) {
        val decoded = runCatching { Base64.decode(body, flags) }.getOrNull() ?: continue
        return String(decoded, Charsets.UTF_8)
    }
    return null
}

private fun parsePairQr(raw: String): PairQrResult {
    val text = raw.trim()
    if (!text.startsWith(PAIR_V1_PREFIX)) {
        return PairQrResult.Error("这不是轻络配对码", "请扫描电脑屏幕上轻络生成的配对二维码。")
    }
    val body = text.removePrefix(PAIR_V1_PREFIX).trim()
    val json = decodePairQrBody(body)
    val obj = json?.let { runCatching { JSONObject(it) }.getOrNull() }
    if (obj == null) {
        return PairQrResult.Error("这不是轻络配对码", "二维码内容无法解析，请刷新电脑上的轻络二维码后重新扫码。")
    }
    val version = obj.optInt("version", -1)
    val name = obj.optString("device_name", "").trim()
    val code = obj.optString("pair_code", "").trim()
    val nodeId = obj.optString("node_id", "").trim()
    val addresses = obj.optJSONArray("direct_addresses")
    val relay = obj.optString("relay_url", "").trim()
    val hasReachability = (addresses?.length() ?: 0) > 0 || relay.isNotEmpty()
    if (version != 1 || name.isEmpty() || !isSixDigitCode(code) || nodeId.isEmpty() || !hasReachability) {
        return PairQrResult.Error("这不是轻络配对码", "请扫描电脑屏幕上轻络生成的配对二维码。")
    }
    val btMac = obj.optString("bt_mac", "").trim().takeIf { it.isNotEmpty() }
    return PairQrResult.Ok(name, code, text, btMac)
}

/**
 * Desktop pairing: scan the PC's v1 QR (which carries the PC LAN addresses,
 * iroh relay, Bluetooth address and pairing token) or enter the 6-digit code.
 * The QR path connects over LAN/iroh first, exchanges the phone's Bluetooth
 * identity, and then lets the PC open the Windows Bluetooth pairing prompt.
 *
 * The prompt and every notice are AirLoom's own light dialog; the scanner is
 * a separate full-screen light sheet. Pairing state stays owned here.
 */
@Composable
fun PairingDialog(onDismiss: () -> Unit, onPaired: () -> Unit, onToast: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    var scanning by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var stage by remember { mutableStateOf<String?>(null) }
    var targetName by remember { mutableStateOf<String?>(null) }
    var errorTitle by remember { mutableStateOf<String?>(null) }
    var errorText by remember { mutableStateOf("") }
    var manualCode by remember { mutableStateOf("") }

    // AirLoomDialog collapses itself after its confirm action. Starting a pairing
    // from this prompt's own confirm button must reopen a fresh busy card, so the
    // prompt is keyed by a generation that only advances on that confirm path.
    var promptGeneration by remember { mutableStateOf(0) }
    val permissionWaiter = remember { arrayOfNulls<CancellableContinuation<Boolean>>(1) }

    /** Scanner-layer-safe error: close the scanner first, then show a dialog ABOVE everything. */
    fun showError(title: String, text: String) {
        scanning = false
        errorTitle = title
        errorText = text
    }

    fun cleanupPairing() {
        BluetoothNearby.stopPairingMarker()
        CoreHolder.clearPairingCode()
    }

    val permissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        val waiter = permissionWaiter[0]
        permissionWaiter[0] = null
        val ok = BluetoothNearby.hasPermissions(context)
        if (waiter != null && waiter.isActive) waiter.resume(ok)
    }

    suspend fun ensureBluetoothPermission(): Boolean {
        if (BluetoothNearby.hasPermissions(context)) return true
        return suspendCancellableCoroutine { cont ->
            permissionWaiter[0] = cont
            cont.invokeOnCancellation {
                if (permissionWaiter[0] === cont) permissionWaiter[0] = null
            }
            permissionLauncher.launch(BluetoothNearby.requiredPermissions())
        }
    }

    fun launchPairing(
        pcName: String?,
        rawCode: String,
        rawPayload: String? = null,
        pcBtMac: String? = null,
    ) {
        val code = rawCode.trim()
        if (!isSixDigitCode(code)) {
            showError("配对码格式不正确", "请输入 6 位数字配对码。")
            return
        }
        busy = true
        stage = null
        targetName = pcName?.trim()?.takeIf { it.isNotEmpty() }
        errorTitle = null
        scope.launch {
            try {
                if (rawPayload != null) {
                    // Stage 1: connect over LAN/iroh, send phone identity and
                    // write app-level trust. Bluetooth is not required here.
                    stage = "正在交换信息"
                    val localMac = runCatching { BluetoothNearby.localBluetoothAddress(context) }.getOrNull()
                    val bleId = BluetoothNearby.localBleId(context)
                    runCatchingCancellable { CoreHolder.setLocalBtIdentity(localMac, bleId) }
                    val networkAttempt = runCatchingCancellable { CoreHolder.pairWithText(rawPayload) }
                    val network = networkAttempt.getOrElse { err ->
                        Log.w(TAG, "stage-1 network pairing failed", err)
                        cleanupPairing()
                        busy = false
                        stage = null
                        showError("无法完成网络配对", CoreHolder.exceptionMessage(err))
                        return@launch
                    }
                    // Success is only real when this phone committed the same
                    // peer that the computer accepted. Never show "已配对" just
                    // because the coroutine happened not to throw.
                    val trustedNow = runCatchingCancellable { CoreHolder.trustedPeers() }
                        .getOrNull().orEmpty()
                    if (trustedNow.none { it.nodeId.equals(network.nodeId, ignoreCase = true) }) {
                        Log.w(TAG, "stage-1 response not persisted in local trust store: ${network.nodeId}")
                        cleanupPairing()
                        busy = false
                        stage = null
                        showError(
                            "配对未保存",
                            "电脑已接受请求，但本机没有保存这台电脑的配对信息。请重试；若电脑端仍显示已配对，请先在电脑端忘记设备后重新扫码。",
                        )
                        return@launch
                    }

                    // Stage 2: the PC opens the Windows Bluetooth pairing
                    // prompt. This is best-effort: app trust already exists, so
                    // a denied permission or a Bluetooth timeout still succeeds.
                    stage = "正在准备蓝牙配对"
                    var bluetoothStarted = false
                    if (ensureBluetoothPermission()) {
                        // Already paired with this PC: do not open the 120 s
                        // discoverable window and do not wait for the other
                        // side to pair. The desktop already has the classic
                        // address (trusted MAC or Win32 paired table), so it
                        // can dial RFCOMM immediately after stage 1.
                        val alreadyBonded = runCatching {
                            if (pcBtMac != null) {
                                BluetoothNearby.isBonded(pcBtMac)
                            } else {
                                BluetoothNearby.diag.value.systemPaired
                            }
                        }.getOrDefault(false)
                        if (alreadyBonded) {
                            Log.i(TAG, "Bluetooth already bonded; skipping discoverable window")
                        } else {
                            val started = runCatchingCancellable {
                                CoreHolder.setPairingCode(code)
                                BluetoothNearby.startPairingMarker()
                                BluetoothNearby.requestDiscoverable(context, 120)
                            }
                            if (started.isSuccess) {
                                bluetoothStarted = true
                                stage = "请在弹窗确认蓝牙配对"
                            } else {
                                Log.w(TAG, "Bluetooth pairing stage unavailable", started.exceptionOrNull())
                            }
                        }
                    } else {
                        Log.w(TAG, "Bluetooth permission not granted; keeping app-level pairing")
                    }

                    if (bluetoothStarted) {
                        var waited = 0L
                        while (waited < STAGE2_WAIT_MS) {
                            delay(600L)
                            waited += 600L
                            val bonded = runCatching {
                                if (pcBtMac != null) {
                                    BluetoothNearby.isBonded(pcBtMac)
                                } else {
                                    BluetoothNearby.diag.value.systemPaired
                                }
                            }.getOrDefault(false)
                            if (bonded) break
                        }
                    }

                    cleanupPairing()
                    busy = false
                    stage = "配对成功"
                    onToast("已配对")
                    onPaired()
                    return@launch
                }

                // Manual 6-digit path: no network payload, so the PC first
                // initiates Windows pairing from the phone's BLE marker and
                // then bootstraps app trust over RFCOMM.
                if (!ensureBluetoothPermission()) {
                    busy = false
                    showError("需要蓝牙权限", "需要蓝牙权限才能配对")
                    return@launch
                }
                val localMac = runCatching { BluetoothNearby.localBluetoothAddress(context) }.getOrNull()
                val bleId = BluetoothNearby.localBleId(context)
                runCatchingCancellable { CoreHolder.setLocalBtIdentity(localMac, bleId) }
                if (!BluetoothNearby.requestDiscoverable(context, 120)) {
                    busy = false
                    showError(
                        "需要允许被附近设备发现",
                        "请确认手机蓝牙已开启，并在系统弹窗中允许本机「可被发现」后重试。",
                    )
                    return@launch
                }
                val started = runCatchingCancellable {
                    CoreHolder.setPairingCode(code)
                    BluetoothNearby.startPairingMarker()
                }
                if (started.isFailure) {
                    cleanupPairing()
                    busy = false
                    showError(
                        "配对失败",
                        started.exceptionOrNull()?.let { CoreHolder.exceptionMessage(it) } ?: "请稍后重试。",
                    )
                    return@launch
                }
                stage = "请在弹窗确认蓝牙配对"
                var waited = 0L
                var paired = false
                while (waited < 90_000L) {
                    delay(600L)
                    waited += 600L
                    val d = BluetoothNearby.diag.value
                    stage = when {
                        d.systemPaired -> "已完成系统配对，正在建立蓝牙连接…"
                        d.advertising -> "请在弹窗确认蓝牙配对"
                        d.advertisingError != null -> "蓝牙广播未开启，请确认蓝牙和附近设备权限"
                        else -> "正在准备蓝牙配对…"
                    }
                    // A manual pairing succeeds only when the live peer is in
                    // this phone's trust store. The old check treated any cached
                    // or merely-connected peer as success, so an old/untrusted
                    // device could flash a green dot while the pairing prompt
                    // remained open. Refresh both snapshots before deciding.
                    CoreHolder.refreshStatus()
                    val peers = runCatchingCancellable { CoreHolder.trustedPeers() }.getOrNull().orEmpty()
                    val livePeer = CoreHolder.status.value?.peer
                    if (livePeer != null && livePeer.online &&
                        peers.any { it.nodeId.equals(livePeer.nodeId, ignoreCase = true) }
                    ) {
                        paired = true
                        break
                    }
                }
                busy = false
                if (paired) {
                    cleanupPairing()
                    stage = "配对成功"
                    onToast("已配对")
                    onPaired()
                } else {
                    cleanupPairing()
                    stage = null
                    showError(
                        "配对超时",
                        "配对超时：请确认手机蓝牙已开启，电脑端轻络配对窗口保持打开，然后重新扫码或输入配对码。",
                    )
                }
            } catch (err: CancellationException) {
                cleanupPairing()
                busy = false
                throw err
            } catch (err: Throwable) {
                Log.w(TAG, "pairing failed", err)
                cleanupPairing()
                busy = false
                stage = null
                showError("配对失败", CoreHolder.exceptionMessage(err))
            }
        }
    }

    DisposableEffect(Unit) {
        onDispose { cleanupPairing() }
    }

    // Standard pairing prompt: shared light AirLoom dialog, blue primary action
    // ("开始配对"), restrained gray "关闭". A successful start advances the
    // generation so the same action opens the busy card instead of vanishing.
    key(promptGeneration) {
        AirLoomDialog(
            onDismissRequest = onDismiss,
            title = "配对设备",
            confirmText = if (busy) "配对中…" else "开始配对",
            onConfirm = {
                launchPairing(null, manualCode)
                promptGeneration++
            },
            dismissText = "关闭",
            confirmEnabled = !busy && manualCode.isNotEmpty(),
        ) {
            Text(
                text = "扫描电脑上的轻络配对二维码，或输入 6 位配对码。",
                color = AirSub,
                fontSize = 13.sp,
                lineHeight = 19.sp,
            )
            Spacer(Modifier.height(10.dp))
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(Color(0xFFF5F7FA), RoundedCornerShape(10.dp))
                    .padding(horizontal = 12.dp, vertical = 9.dp),
            ) {
                Text(
                    text = "请先在系统设置中完成手机与电脑的蓝牙配对，再扫码或输入配对码。",
                    color = Color(0xFF475569),
                    fontSize = 12.sp,
                    lineHeight = 18.sp,
                )
            }
            targetName?.let { name ->
                Spacer(Modifier.height(10.dp))
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(AirCanvas, RoundedCornerShape(10.dp))
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                ) {
                    Text(
                        text = "配对的电脑：${name.take(32)}",
                        color = AirSub,
                        fontSize = 12.sp,
                    )
                }
            }
            val statusText = if (busy) stage ?: "正在配对…" else stage
            if (statusText != null) {
                Spacer(Modifier.height(10.dp))
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(AirBlueSoft, RoundedCornerShape(12.dp))
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                ) {
                    Text(
                        text = statusText,
                        color = AirBlue,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                        lineHeight = 18.sp,
                    )
                }
            }
            if (!busy) {
                Spacer(Modifier.height(14.dp))
                PairingSoftButton(
                    text = "扫码配对",
                    onClick = { scanning = true },
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(10.dp))
                AirLoomDialogTextField(
                    value = manualCode,
                    onValueChange = { input ->
                        manualCode = input.filter { it.isDigit() }.take(6)
                    },
                    placeholder = "输入 6 位配对码",
                )
            }
        }
    }

    if (scanning) {
        QrScannerDialog(
            onDismiss = { scanning = false },
            onResult = { text ->
                scope.launch {
                    scanning = false
                    when (val parsed = parsePairQr(text)) {
                        is PairQrResult.Ok -> {
                            manualCode = parsed.code
                            launchPairing(parsed.name, parsed.code, parsed.rawPayload, parsed.pcBtMac)
                        }
                        is PairQrResult.Error -> showError(parsed.title, parsed.message)
                    }
                }
            },
        )
    }

    // Top-most error notice: declared last so it always sits above the scanner
    // and the pairing prompt. "重新扫码" is the filled action; "知道了", back and
    // scrim only dismiss the notice (AirLoomDialog routes both the cancel button
    // and scrim/back to onDismissRequest, so it stays a pure close action).
    val title = errorTitle
    if (title != null) {
        AirLoomDialog(
            onDismissRequest = { errorTitle = null },
            title = title,
            confirmText = "重新扫码",
            onConfirm = {
                errorTitle = null
                scanning = true
            },
            dismissText = "知道了",
        ) {
            Text(
                text = errorText,
                color = AirSub,
                fontSize = 13.sp,
                lineHeight = 19.sp,
            )
        }
    }
}

/** Full-screen light AirLoom sheet hosting the CameraX + ML Kit QR scanner. */
@Composable
fun QrScannerDialog(onDismiss: () -> Unit, onResult: (String) -> Unit) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val executor = remember { Executors.newSingleThreadExecutor() }
    val scanner = remember {
        BarcodeScanning.getClient(
            BarcodeScannerOptions.Builder()
                .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
                .build(),
        )
    }
    var granted by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED,
        )
    }
    var permissionDenied by remember { mutableStateOf(false) }
    var scannerError by remember { mutableStateOf<String?>(null) }
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        granted = ok
        permissionDenied = !ok
        if (!ok) {
            val activity = context.findActivity()
            val permanent = activity != null &&
                !ActivityCompat.shouldShowRequestPermissionRationale(activity, Manifest.permission.CAMERA)
            if (permanent) SystemSettingsNavigator.openAppDetails(context)
        }
    }
    LaunchedEffect(Unit) {
        if (!granted) launcher.launch(Manifest.permission.CAMERA)
    }
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                granted = ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                    PackageManager.PERMISSION_GRANTED
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
    // Plain atomics (not Compose state): the analyzer thread only delivers once
    // and never after the sheet was dismissed.
    val delivered = remember { AtomicBoolean(false) }
    val alive = remember { AtomicBoolean(true) }
    val boundProvider = remember { arrayOfNulls<ProcessCameraProvider>(1) }
    val dismissScanner: () -> Unit = {
        alive.set(false)
        onDismiss()
    }

    Dialog(
        onDismissRequest = dismissScanner,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            decorFitsSystemWindows = false,
        ),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(AirCanvas),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .safeDrawingPadding()
                    .padding(horizontal = 20.dp, vertical = 12.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            text = "扫描电脑端二维码",
                            color = AirInk,
                            fontSize = 19.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Spacer(Modifier.height(3.dp))
                        Text(
                            text = "对准电脑上轻络显示的配对二维码",
                            color = AirSub,
                            fontSize = 12.5.sp,
                        )
                    }
                    Spacer(Modifier.width(12.dp))
                    ScannerCloseButton(onDismiss = dismissScanner)
                }
                Spacer(Modifier.height(16.dp))
                BoxWithConstraints(
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                    contentAlignment = Alignment.Center,
                ) {
                    if (granted) {
                        val side = minOf(maxWidth, maxHeight, 420.dp)
                        Box(
                            modifier = Modifier
                                .size(side)
                                .airCard(shape = RoundedCornerShape(26.dp), elevation = 12.dp)
                                .padding(5.dp)
                                .clip(RoundedCornerShape(21.dp))
                                .background(Color(0xFFE7ECF3)),
                            contentAlignment = Alignment.Center,
                        ) {
                            AndroidView(
                                factory = { ctx ->
                                    // TextureView-backed mode so the rounded viewfinder clip is respected.
                                    PreviewView(ctx).apply {
                                        scaleType = PreviewView.ScaleType.FILL_CENTER
                                        implementationMode = PreviewView.ImplementationMode.COMPATIBLE
                                    }
                                },
                                modifier = Modifier.fillMaxSize(),
                                update = { previewView ->
                                    val providerFuture = ProcessCameraProvider.getInstance(context)
                                    providerFuture.addListener({
                                        if (!alive.get()) return@addListener
                                        val setup = runCatchingCancellable {
                                            val provider = providerFuture.get()
                                            boundProvider[0] = provider
                                            val preview = Preview.Builder().build().also {
                                                it.surfaceProvider = previewView.surfaceProvider
                                            }
                                            val analysis = ImageAnalysis.Builder()
                                                .setTargetResolution(Size(1280, 720))
                                                .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                                                .build()
                                            analysis.setAnalyzer(executor) { proxy: ImageProxy ->
                                                processImage(proxy, scanner) { value ->
                                                    if (value != null && alive.get() &&
                                                        delivered.compareAndSet(false, true)
                                                    ) {
                                                        onResult(value)
                                                    }
                                                }
                                            }
                                            provider.unbindAll()
                                            provider.bindToLifecycle(
                                                lifecycleOwner,
                                                CameraSelector.DEFAULT_BACK_CAMERA,
                                                preview,
                                                analysis,
                                            )
                                        }
                                        setup.onFailure { err ->
                                            Log.w(TAG, "QR scanner setup failed", err)
                                            if (alive.get()) {
                                                scannerError = "相机或扫码组件启动失败，请重启应用后重试。"
                                            }
                                        }
                                    }, ContextCompat.getMainExecutor(context))
                                },
                                onRelease = {
                                    runCatching { boundProvider[0]?.unbindAll() }
                                },
                            )
                            scannerError?.let { message ->
                                Column(
                                    modifier = Modifier
                                        .fillMaxSize()
                                        .background(Color(0xFFF1F4F8))
                                        .padding(18.dp),
                                    verticalArrangement = Arrangement.Center,
                                    horizontalAlignment = Alignment.CenterHorizontally,
                                ) {
                                    Text(
                                        text = message,
                                        color = AirSub,
                                        fontSize = 13.sp,
                                        lineHeight = 19.sp,
                                        textAlign = TextAlign.Center,
                                    )
                                }
                            }
                        }
                    } else {
                        Column(
                            modifier = Modifier
                                .widthIn(max = 340.dp)
                                .fillMaxWidth()
                                .airCard(shape = RoundedCornerShape(24.dp), elevation = 12.dp)
                                .verticalScroll(rememberScrollState())
                                .padding(horizontal = 22.dp, vertical = 24.dp),
                            horizontalAlignment = Alignment.CenterHorizontally,
                        ) {
                            Text(
                                text = "需要相机权限",
                                color = AirInk,
                                fontSize = 15.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Spacer(Modifier.height(8.dp))
                            Text(
                                text = if (permissionDenied) {
                                    "需要相机权限才能扫码。请在系统设置中为轻络开启相机权限，然后返回此页面。"
                                } else {
                                    "正在请求相机权限，请在系统弹窗中允许使用相机。"
                                },
                                color = AirSub,
                                fontSize = 13.sp,
                                lineHeight = 20.sp,
                                textAlign = TextAlign.Center,
                            )
                            if (permissionDenied) {
                                Spacer(Modifier.height(14.dp))
                                PairingSoftButton(
                                    text = "前往系统设置",
                                    onClick = {
                                        SystemSettingsNavigator.openAppDetails(context)
                                    },
                                    modifier = Modifier.fillMaxWidth(),
                                )
                            }
                        }
                    }
                }
                Spacer(Modifier.height(16.dp))
                PairingQuietButton(
                    text = "取消",
                    onClick = dismissScanner,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }
    }
    DisposableEffect(Unit) {
        onDispose {
            alive.set(false)
            runCatching { boundProvider[0]?.unbindAll() }
            runCatching { scanner.close() }
            runCatchingCancellable { executor.shutdown() }
        }
    }
}

/** Light-blue soft action used inside the pairing dialogs (never a dark capsule). */
@Composable
private fun PairingSoftButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val interaction = remember { MutableInteractionSource() }
    val shape = RoundedCornerShape(12.dp)
    Box(
        modifier = modifier
            .heightIn(min = 46.dp)
            .airPressScale(interaction, pressedScale = 0.97f)
            .background(AirBlueSoft, shape)
            .border(1.dp, AirBlue.copy(alpha = 0.22f), shape)
            .clickable(
                interactionSource = interaction,
                indication = null,
                onClick = onClick,
            )
            .padding(horizontal = 16.dp, vertical = 11.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = text,
            color = AirBlue,
            fontSize = 14.sp,
            fontWeight = FontWeight.SemiBold,
        )
    }
}

/** Restrained light-gray action for cancel/close on the full-screen scanner. */
@Composable
private fun PairingQuietButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val interaction = remember { MutableInteractionSource() }
    val shape = RoundedCornerShape(14.dp)
    Box(
        modifier = modifier
            .heightIn(min = 48.dp)
            .airPressScale(interaction, pressedScale = 0.97f)
            .background(Color(0xFFE8EDF4), shape)
            .clickable(
                interactionSource = interaction,
                indication = null,
                onClick = onClick,
            )
            .padding(horizontal = 18.dp, vertical = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = text,
            color = AirSub,
            fontSize = 14.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

/** Round light close control in the scanner header; 40dp touch target. */
@Composable
private fun ScannerCloseButton(onDismiss: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    Box(
        modifier = Modifier
            .size(40.dp)
            .airPressScale(interaction, pressedScale = 0.94f)
            .clip(CircleShape)
            .background(AirCard)
            .border(1.dp, AirHairline, CircleShape)
            .clickable(
                interactionSource = interaction,
                indication = null,
                onClick = onDismiss,
            ),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            imageVector = Icons.Filled.Close,
            contentDescription = "关闭扫码",
            tint = AirSub,
            modifier = Modifier.size(18.dp),
        )
    }
}

@androidx.annotation.OptIn(androidx.camera.core.ExperimentalGetImage::class)
private fun processImage(proxy: ImageProxy, scanner: com.google.mlkit.vision.barcode.BarcodeScanner, cb: (String?) -> Unit) {
    val media = proxy.image
    if (media == null) {
        proxy.close()
        cb(null)
        return
    }
    val image = InputImage.fromMediaImage(media, proxy.imageInfo.rotationDegrees)
    scanner.process(image)
        .addOnSuccessListener { barcodes ->
            cb(barcodes.firstOrNull()?.rawValue)
        }
        .addOnFailureListener { err ->
            Log.w(TAG, "barcode scan failed", err)
            cb(null)
        }
        .addOnCompleteListener { proxy.close() }
}
