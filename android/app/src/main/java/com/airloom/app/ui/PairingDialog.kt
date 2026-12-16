package com.airloom.app.ui

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.provider.Settings
import android.util.Base64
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
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.core.content.ContextCompat
import com.airloom.app.sync.BluetoothNearby
import com.airloom.app.sync.CoreHolder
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
import kotlin.coroutines.resume

private const val PAIR_V2_PREFIX = "airloom://pair/v2/"
private const val PAIR_QR_CLOCK_SKEW_MS = 5_000L

private sealed interface PairQrResult {
    data class Ok(val name: String, val code: String) : PairQrResult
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
    if (!text.startsWith(PAIR_V2_PREFIX)) {
        return PairQrResult.Error("这不是 AirLoom 配对码", "请扫描电脑屏幕上 AirLoom 生成的配对二维码。")
    }
    val body = text.removePrefix(PAIR_V2_PREFIX).trim()
    val json = decodePairQrBody(body)
    val obj = json?.let { runCatching { JSONObject(it) }.getOrNull() }
    if (obj == null) {
        return PairQrResult.Error("这不是 AirLoom 配对码", "二维码内容无法解析，请刷新电脑上的 AirLoom 二维码后重新扫码。")
    }
    val version = obj.optInt("v", -1)
    val name = obj.optString("name", "").trim()
    val code = obj.optString("code", "").trim()
    val expiresAt = obj.optLong("exp", 0L)
    if (version != 2 || name.isEmpty() || !isSixDigitCode(code) || expiresAt <= 0L) {
        return PairQrResult.Error("这不是 AirLoom 配对码", "请扫描电脑屏幕上 AirLoom 生成的配对二维码。")
    }
    if (expiresAt <= System.currentTimeMillis() - PAIR_QR_CLOCK_SKEW_MS) {
        return PairQrResult.Error("二维码已过期", "二维码已过期，请刷新电脑上的 AirLoom 二维码后重新扫码")
    }
    return PairQrResult.Ok(name, code)
}

/**
 * Desktop pairing: scan the PC's QR (`airloom://pair/v2/…`) or type its 6-digit
 * code. The phone advertises a pairing marker, becomes discoverable, and waits
 * for the PC to pair at the OS level and send its encrypted RFCOMM bootstrap.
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

    fun launchPairing(pcName: String?, rawCode: String) {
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
                if (!ensureBluetoothPermission()) {
                    busy = false
                    showError("需要蓝牙权限", "需要蓝牙权限才能配对")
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
                fun currentStage(): String {
                    val d = BluetoothNearby.diag.value
                    val sb = StringBuilder()
                    if (d.systemPaired) {
                        sb.append("已检测到电脑系统配对，正在等待电脑通过蓝牙连接并校验配对码…")
                    } else {
                        sb.append(
                            "请先在电脑上完成系统蓝牙配对：Windows 设置 → 蓝牙和其他设备 → 添加设备 → 选择本机（手机和电脑的配对框都点「配对/允许」），完成后这里会自动继续",
                        )
                    }
                    d.advertisingError?.let { sb.append("\n蓝牙广播异常：").append(it) }
                    if (!d.advertising && d.advertisingError == null) {
                        sb.append("\n蓝牙广播未开启：请确认已授予「附近设备」权限")
                    }
                    return sb.toString()
                }
                stage = currentStage()
                var waited = 0L
                var paired = false
                while (waited < 90_000L) {
                    delay(600L)
                    waited += 600L
                    stage = currentStage()
                    val peers = runCatchingCancellable { CoreHolder.trustedPeers() }.getOrNull()
                    if (!peers.isNullOrEmpty() || CoreHolder.status.value?.peer != null) {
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
                        "配对超时：请确认已在 Windows 设置里完成系统蓝牙配对（手机和电脑的配对框都点「配对/允许」），且电脑端 AirLoom 的配对窗口保持打开，然后重新扫码或输入配对码",
                    )
                }
            } catch (err: CancellationException) {
                cleanupPairing()
                busy = false
                throw err
            }
        }
    }

    DisposableEffect(Unit) {
        onDispose { cleanupPairing() }
    }

    Dialog(onDismissRequest = onDismiss) {
        Surface(
            shape = RoundedCornerShape(24.dp),
            color = Color.White,
            shadowElevation = 12.dp,
        ) {
            Column(
                Modifier.padding(22.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text("配对设备", color = Color(0xFF111827), fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
                Spacer(Modifier.height(4.dp))
                Text(
                    "打开电脑上的 AirLoom 点「配对」显示二维码。先在 Windows 设置 → 蓝牙和其他设备 里手动配对手机（两端都点「配对/允许」），再扫码或在下方输入配对码。",
                    color = Color(0xFF6B7280),
                    fontSize = 12.sp,
                )
                if (targetName != null) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        "配对的电脑：${targetName!!.take(32)}",
                        color = Color(0xFF6B7280),
                        fontSize = 12.sp,
                    )
                }
                if (stage != null) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        stage!!,
                        color = Color(0xFF111827),
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
                Spacer(Modifier.height(16.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(onClick = { scanning = true }, enabled = !busy) {
                        Text(if (busy) "配对中…" else "扫码配对")
                    }
                }
                Spacer(Modifier.height(10.dp))
                OutlinedTextField(
                    value = manualCode,
                    onValueChange = { input ->
                        manualCode = input.filter { it.isDigit() }.take(6)
                    },
                    enabled = !busy,
                    singleLine = true,
                    label = { Text("输入配对码") },
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(8.dp))
                Button(
                    onClick = { launchPairing(null, manualCode) },
                    enabled = !busy && manualCode.isNotEmpty(),
                    colors = androidx.compose.material3.ButtonDefaults.buttonColors(containerColor = Color(0xFF111827)),
                ) { Text(if (busy) "配对中…" else "开始配对") }
                Spacer(Modifier.height(4.dp))
                TextButton(onClick = {
                    runCatching {
                        context.startActivity(
                            Intent(Settings.ACTION_BLUETOOTH_SETTINGS)
                                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                        )
                    }
                }) { Text("打开手机蓝牙设置") }
                TextButton(onClick = onDismiss) { Text("关闭") }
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
                            launchPairing(parsed.name, parsed.code)
                        }
                        is PairQrResult.Error -> showError(parsed.title, parsed.message)
                    }
                }
            },
        )
    }

    // Top-most error dialog: declared last so it always sits above the scanner and this dialog.
    val title = errorTitle
    if (title != null) {
        AlertDialog(
            onDismissRequest = { errorTitle = null },
            shape = RoundedCornerShape(20.dp),
            containerColor = Color.White,
            title = { Text(title, color = Color(0xFF111827), fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = { Text(errorText, color = Color(0xFF6B7280), fontSize = 13.sp) },
            confirmButton = {
                Button(
                    onClick = { errorTitle = null },
                    colors = androidx.compose.material3.ButtonDefaults.buttonColors(containerColor = Color(0xFF111827)),
                ) { Text("知道了") }
            },
            dismissButton = {
                TextButton(onClick = {
                    errorTitle = null
                    scanning = true
                }) { Text("重新扫码") }
            },
        )
    }
}

/** CameraX + ML Kit barcode scanner dialog. */
@Composable
fun QrScannerDialog(onDismiss: () -> Unit, onResult: (String) -> Unit) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val executor = remember { Executors.newSingleThreadExecutor() }
    var granted by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED,
        )
    }
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        granted = ok
        if (!ok) onDismiss()
    }
    LaunchedEffect(Unit) {
        if (!granted) launcher.launch(Manifest.permission.CAMERA)
    }
    var delivered by remember { mutableStateOf(false) }

    Dialog(onDismissRequest = onDismiss) {
        Surface(
            shape = RoundedCornerShape(24.dp),
            color = Color.White,
            shadowElevation = 12.dp,
        ) {
            Column(Modifier.padding(16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                Text("扫描电脑端二维码", color = Color(0xFF111827), fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                Spacer(Modifier.height(10.dp))
                Box(Modifier.size(260.dp).background(Color(0xFFF3F4F6))) {
                    if (granted) {
                        AndroidView(
                            factory = { ctx ->
                                PreviewView(ctx).apply { scaleType = PreviewView.ScaleType.FILL_CENTER }
                            },
                            modifier = Modifier.fillMaxSize(),
                            update = { previewView ->
                                val providerFuture = ProcessCameraProvider.getInstance(context)
                                providerFuture.addListener({
                                    runCatchingCancellable {
                                        val provider = providerFuture.get()
                                        val preview = Preview.Builder().build().also {
                                            it.surfaceProvider = previewView.surfaceProvider
                                        }
                                        val options = BarcodeScannerOptions.Builder()
                                            .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
                                            .build()
                                        val scanner = BarcodeScanning.getClient(options)
                                        val analysis = ImageAnalysis.Builder()
                                            .setTargetResolution(Size(1280, 720))
                                            .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                                            .build()
                                        analysis.setAnalyzer(executor) { proxy: ImageProxy ->
                                            processImage(proxy, scanner) { value ->
                                                if (value != null && !delivered) {
                                                    delivered = true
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
                                }, ContextCompat.getMainExecutor(context))
                            },
                        )
                    } else {
                        Text("需要相机权限", color = Color(0xFF6B7280), fontSize = 12.sp, modifier = Modifier.align(Alignment.Center))
                    }
                }
                Spacer(Modifier.height(8.dp))
                TextButton(onClick = onDismiss) { Text("取消") }
            }
        }
    }
    DisposableEffect(Unit) {
        onDispose {
            runCatchingCancellable { executor.shutdown() }
        }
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
        .addOnFailureListener { cb(null) }
        .addOnCompleteListener { proxy.close() }
}
