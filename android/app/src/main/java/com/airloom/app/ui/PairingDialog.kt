package com.airloom.app.ui

import android.Manifest
import android.content.ClipboardManager
import android.content.pm.PackageManager
import android.util.Size
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.foundation.Image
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
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.core.content.ContextCompat
import com.airloom.app.sync.CoreHolder
import com.airloom.app.util.QrUtil
import com.airloom.app.util.runCatchingCancellable
import com.google.mlkit.vision.barcode.BarcodeScannerOptions
import com.google.mlkit.vision.barcode.BarcodeScanning
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.common.InputImage
import kotlinx.coroutines.launch
import java.util.concurrent.Executors

/** Shows this device's pairing QR + one-time code, and opens the scanner. */
@Composable
fun PairingDialog(onDismiss: () -> Unit, onPaired: () -> Unit, onToast: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val pairing by CoreHolder.pairing.collectAsState()
    var scanning by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    val bitmap = remember(pairing?.text) { pairing?.text?.let { QrUtil.generate(it) } }

    LaunchedEffect(Unit) {
        runCatchingCancellable { CoreHolder.refreshPairing() }.onFailure { onToast(CoreHolder.exceptionMessage(it)) }
    }

    fun pairFromText(raw: String) {
        val text = raw.trim()
        if (!text.startsWith("airloom://pair/v1/")) {
            onToast("这不是 AirLoom 配对链接")
            return
        }
        busy = true
        scope.launch {
            runCatchingCancellable { CoreHolder.pairWithText(text) }
                .onSuccess { result ->
                    onToast("已配对 ${result.deviceName}")
                    onPaired()
                }
                .onFailure { onToast(CoreHolder.exceptionMessage(it)) }
            busy = false
        }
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
                Text("用电脑扫描此二维码，或扫描电脑上的二维码", color = Color(0xFF6B7280), fontSize = 12.sp)
                Spacer(Modifier.height(16.dp))
                if (pairing == null) {
                    CircularProgressIndicator(Modifier.size(26.dp), strokeWidth = 2.dp, color = Color(0xFF6B7280))
                    Spacer(Modifier.height(16.dp))
                } else {
                    if (bitmap != null) {
                        Image(
                            bitmap = bitmap.asImageBitmap(),
                            contentDescription = "配对二维码",
                            modifier = Modifier.size(220.dp).background(Color.White),
                        )
                    }
                    Spacer(Modifier.height(10.dp))
                    Text(
                        pairing?.deviceName.orEmpty(),
                        color = Color(0xFF111827),
                        fontSize = 13.sp,
                    )
                    Text(
                        "一次性配对码 ${pairing?.code.orEmpty()}",
                        color = Color(0xFF6B7280),
                        fontSize = 12.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                    Text(
                        pairing?.nodeId.orEmpty().take(16) + "…",
                        color = Color(0xFF9CA3AF),
                        fontSize = 10.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
                Spacer(Modifier.height(16.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(onClick = { scanning = true }, enabled = !busy) { Text(if (busy) "连接中…" else "扫码配对") }
                    Button(
                        enabled = !busy,
                        onClick = {
                            busy = true
                            scope.launch {
                                runCatchingCancellable { CoreHolder.refreshPairing() }
                                busy = false
                            }
                        },
                    ) { Text(if (busy) "刷新中…" else "刷新二维码") }
                }
                TextButton(
                    enabled = !busy,
                    onClick = {
                        val clipboard = context.getSystemService(ClipboardManager::class.java)
                        val raw = clipboard?.primaryClip
                            ?.takeIf { it.itemCount > 0 }
                            ?.getItemAt(0)
                            ?.coerceToText(context)
                            ?.toString()
                        if (raw.isNullOrBlank()) {
                            onToast("剪贴板里没有配对链接")
                        } else {
                            pairFromText(raw)
                        }
                    },
                ) { Text("从剪贴板粘贴配对链接") }
                Spacer(Modifier.height(4.dp))
                TextButton(onClick = onDismiss, enabled = !busy) { Text("关闭") }
            }
        }
    }

    if (scanning) {
        QrScannerDialog(
            onDismiss = { scanning = false },
            onResult = { text ->
                scanning = false
                pairFromText(text)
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
