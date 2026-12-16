package com.airloom.app.ui

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.PowerManager
import android.content.pm.PackageManager
import android.provider.Settings
import android.view.HapticFeedbackConstants
import androidx.compose.foundation.gestures.snapping.rememberSnapFlingBehavior
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.ArrowBack
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.ChevronLeft
import androidx.compose.material.icons.filled.ChevronRight
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Upload
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.util.lerp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.app.ActivityCompat
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import com.airloom.app.data.AppSettings
import com.airloom.app.data.ClipboardMode
import com.airloom.app.data.TransferHistoryItem
import com.airloom.app.BuildConfig
import com.airloom.app.sync.AppIconCache
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.ShizukuBridge
import com.airloom.app.sync.BluetoothNearby
import com.airloom.app.util.humanSize
import com.airloom.app.util.runCatchingCancellable
import com.airloom.app.ui.components.AirLoomPhysicalSwitch
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirBlueBadge
import com.airloom.app.ui.theme.AirBlueSoft
import com.airloom.app.ui.theme.AirCanvas
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirCharcoal
import com.airloom.app.ui.theme.AirDanger
import com.airloom.app.ui.theme.AirFaint
import com.airloom.app.ui.theme.AirGreen
import com.airloom.app.ui.theme.AirHairline
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.AirLine
import com.airloom.app.ui.theme.AirSub
import com.airloom.app.ui.theme.PillShape
import com.airloom.app.ui.theme.airCard
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.airloom_core.FfiStatus
import kotlin.math.abs
import kotlin.math.roundToInt
import uniffi.airloom_core.FfiTrustedPeer
import java.io.File
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale

private val Ink = AirInk
private val Muted = AirSub
private val Faint = AirFaint
private val Line = AirLine

/** Unified rounded press feedback for every list row (whitelist + settings). */
private val RowRestColor = Color(0xFFFFFFFF)
private val RowPressColor = Color(0xFFECEFF4)
private val RowShape = RoundedCornerShape(14.dp)
private const val ROW_OUTER_MARGIN_DP = 12

/**
 * Rounded, ripple-free press surface: 12.dp outer side margin, 14.dp clip, #ECEFF4 while
 * pressed and #FFFFFF at rest. The default rectangular ripple is disabled via indication = null.
 */
@Composable
private fun Modifier.rowPressContainer(
    outerHorizontal: Dp = ROW_OUTER_MARGIN_DP.dp,
    onClick: (() -> Unit)? = null,
): Modifier {
    val interactionSource = remember { MutableInteractionSource() }
    val pressed by interactionSource.collectIsPressedAsState()
    val background by animateColorAsState(
        targetValue = if (onClick != null && pressed) RowPressColor else RowRestColor,
        animationSpec = tween(durationMillis = 100),
        label = "row-press-bg",
    )
    var modifier = this
        .padding(horizontal = outerHorizontal)
        .clip(RowShape)
        .background(background)
    if (onClick != null) {
        modifier = modifier.clickable(
            interactionSource = interactionSource,
            indication = null,
            onClick = onClick,
        )
    }
    return modifier
}

enum class SettingsPage {
    MAIN,
    HISTORY,
    CLIPBOARD,
    ADVANCED,
}

private data class PermissionSnapshot(
    val listener: Boolean = true,
    val allFiles: Boolean = true,
    val camera: Boolean = true,
    val ble: Boolean = true,
    val nearbyWifi: Boolean = true,
    val shizuku: Boolean = true,
    val batteryOpt: Boolean = true,
)

private object SettingsFirstFrameCache {
    @Volatile var permissions: PermissionSnapshot? = null
    @Volatile var trustedPeers: List<FfiTrustedPeer> = emptyList()
}

@Composable
fun SettingsScreen(
    status: FfiStatus?,
    page: SettingsPage = SettingsPage.MAIN,
    onNavigatePage: (SettingsPage) -> Unit = {},
    historyTab: String = "receive",
    onHistoryTabChange: (String) -> Unit = {},
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val settings = AppSettings.get(context)
    val transferHistory by CoreHolder.transferHistory.collectAsState()

    var clipboardEnabled by remember { mutableStateOf(settings.clipboardEnabled) }
    var clipboardMode by remember { mutableStateOf(settings.clipboardMode) }
    var notificationForward by remember { mutableStateOf(settings.notificationForward) }
    var whitelist by remember { mutableStateOf(settings.notifyWhitelist) }
    var btLimitMb by remember { mutableIntStateOf(settings.bluetoothLimitMb) }
    var galleryRefresh by remember { mutableStateOf(settings.galleryRefresh) }
    var downloadRoot by remember { mutableStateOf(settings.downloadRoot) }
    var relayUrls by remember { mutableStateOf(settings.relayUrls) }
    var deviceName by remember { mutableStateOf(settings.deviceName) }
    var showDeviceNameDialog by remember { mutableStateOf(false) }
    var showAppPicker by remember { mutableStateOf(false) }
    var showBtLimitSheet by remember { mutableStateOf(false) }
    var showDownloadDialog by remember { mutableStateOf(false) }
    var showRelayDialog by remember { mutableStateOf(false) }
    var showLogs by remember { mutableStateOf(false) }
    var logs by remember { mutableStateOf("") }
    var trusted by remember { mutableStateOf(SettingsFirstFrameCache.trustedPeers) }
    var inspectingPeer by remember { mutableStateOf<FfiTrustedPeer?>(null) }
    var pendingForgetPeer by remember { mutableStateOf<FfiTrustedPeer?>(null) }
    var footerTaps by remember { mutableIntStateOf(0) }
    var lastFooterTapMs by remember { mutableStateOf(0L) }

    LaunchedEffect(Unit) {
        AppIconCache.warmUpWhitelistApps(context, scope)
        runCatchingCancellable { CoreHolder.trustedPeers() }.onSuccess {
            SettingsFirstFrameCache.trustedPeers = it
            trusted = it
        }
    }

    when (page) {
        SettingsPage.HISTORY -> {
            TransferHistoryPanel(
                items = transferHistory,
                selectedTab = historyTab,
                onSelectTab = onHistoryTabChange,
                onToast = onToast,
            )
            return
        }

        SettingsPage.CLIPBOARD -> {
            ClipboardSettingsSubpage(
                context = context,
                clipboardMode = clipboardMode,
                onSelectMode = { mode ->
                    clipboardMode = mode
                    settings.clipboardMode = mode
                    if (mode == ClipboardMode.SHIZUKU) {
                        if (!ShizukuBridge.hasPermission()) ShizukuBridge.requestPermission()
                        else ClipboardBridge.grantViaShizuku(context.packageName)
                    }
                },
                onToast = onToast,
            )
            return
        }

        SettingsPage.ADVANCED -> {
            AdvancedSettingsSubpage(
                context = context,
                status = status,
                relayUrls = relayUrls,
                onOpenRelayDialog = { showRelayDialog = true },
                onToast = onToast,
            )
            if (showRelayDialog) {
                TextInputDialog(
                    title = "自定义中继地址",
                    initial = relayUrls,
                    hint = "每行一个 https://…；留空使用默认",
                    onDismiss = { showRelayDialog = false },
                    onSave = {
                        relayUrls = it
                        settings.relayUrls = it
                        showRelayDialog = false
                        onToast("中继地址已保存，重启后生效")
                    },
                )
            }
            return
        }

        SettingsPage.MAIN -> Unit
    }

    val recvCount = remember(transferHistory) { transferHistory.count { it.direction == "receive" } }
    val sentCount = remember(transferHistory) { transferHistory.count { it.direction == "send" } }
    val shortDownloadRoot = remember(downloadRoot) {
        val marker = "/storage/emulated/0"
        if (downloadRoot.startsWith(marker)) {
            downloadRoot.removePrefix(marker).ifEmpty { "/内部存储" }
        } else {
            downloadRoot
        }
    }

    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        PermissionsCard(context, clipboardMode, onToast)

        // 顶部独立卡片：传输记录
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp)
                .airCard(
                    shape = RowShape,
                    elevation = 8.dp,
                    color = AirCard,
                    outline = AirHairline,
                )
                .rowPressContainer(
                    outerHorizontal = 0.dp,
                    onClick = {
                        onHistoryTabChange("receive")
                        onNavigatePage(SettingsPage.HISTORY)
                    },
                )
                .padding(horizontal = 18.dp, vertical = 15.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f)) {
                Text("传输记录", color = Ink, fontSize = 14.5.sp, fontWeight = FontWeight.SemiBold)
                Text("查看与打开收发文件", color = Muted, fontSize = 11.sp, modifier = Modifier.padding(top = 2.dp))
            }
            Text(
                "已接收 $recvCount · 已发送 $sentCount",
                color = Muted,
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
            )
            Spacer(Modifier.width(4.dp))
            Icon(
                Icons.Filled.ChevronRight,
                contentDescription = null,
                tint = Faint,
                modifier = Modifier.size(18.dp),
            )
        }

        // 第一组：常用同步与文件
        SectionCard("常用同步与文件") {
            Row(
                Modifier
                    .fillMaxWidth()
                    .rowPressContainer(onClick = { onNavigatePage(SettingsPage.CLIPBOARD) })
                    .padding(horizontal = 12.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text("自动同步剪贴板", color = Ink, fontSize = 13.5.sp)
                        Spacer(Modifier.width(4.dp))
                        Icon(
                            Icons.Filled.ChevronRight,
                            contentDescription = null,
                            tint = Faint,
                            modifier = Modifier.size(15.dp),
                        )
                    }
                    Text(
                        "模式：${
                            when (clipboardMode) {
                                ClipboardMode.SHIZUKU -> "Shizuku 静默"
                                ClipboardMode.ADB -> "ADB 授权"
                                ClipboardMode.MANUAL -> "仅手动分享"
                            }
                        }（点击设置）",
                        color = Muted,
                        fontSize = 11.sp,
                    )
                }
                AirLoomPhysicalSwitch(checked = clipboardEnabled, onCheckedChange = {
                    clipboardEnabled = it
                    settings.clipboardEnabled = it
                })
            }

            SettingSwitchRow("通知转发", "将白名单应用通知同步到电脑", notificationForward) {
                notificationForward = it
                settings.notificationForward = it
            }

            SettingChevronRow(
                title = "转发白名单",
                value = "已选 ${whitelist.size} 个",
                onClick = { showAppPicker = true },
            )

            SettingChevronRow(
                title = "蓝牙直传上限",
                value = if (btLimitMb == 0) "已关闭" else "$btLimitMb MB",
                onClick = { showBtLimitSheet = true },
            )

            SettingChevronRow(
                title = "默认下载目录",
                value = shortDownloadRoot,
                onClick = { showDownloadDialog = true },
            )

            SettingSwitchRow("保存后刷新系统相册", "从电脑保存的图片立即出现在相册", galleryRefresh) {
                galleryRefresh = it
                settings.galleryRefresh = it
            }
        }

        // 第二组：设备与高级
        SectionCard("设备与高级") {
            if (trusted.isEmpty()) {
                Text("还没有配对的电脑", color = Faint, fontSize = 12.sp, modifier = Modifier.padding(vertical = 6.dp))
            } else {
                trusted.forEach { peer ->
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .rowPressContainer(onClick = { inspectingPeer = peer })
                            .padding(horizontal = 12.dp, vertical = 7.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            peer.deviceName,
                            color = Ink,
                            fontSize = 13.5.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.weight(1f),
                        )
                        TextButton(
                            onClick = { pendingForgetPeer = peer },
                            contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                        ) {
                            Text("移除", color = Muted, fontSize = 12.sp)
                        }
                    }
                }
            }

            SettingChevronRow(
                title = "本机名称",
                value = deviceName,
                onClick = { showDeviceNameDialog = true },
            )

            SettingChevronRow(
                title = "高级设置",
                value = "中继 · 保活 · ADB",
                onClick = { onNavigatePage(SettingsPage.ADVANCED) },
            )
        }

        // 极简页脚（连续点击 5 次开启诊断日志）
        Box(
            Modifier
                .fillMaxWidth()
                .clickable(
                    interactionSource = remember { androidx.compose.foundation.interaction.MutableInteractionSource() },
                    indication = null,
                ) {
                    val now = System.currentTimeMillis()
                    if (now - lastFooterTapMs > 1_600L) {
                        footerTaps = 1
                    } else {
                        footerTaps += 1
                    }
                    lastFooterTapMs = now
                    if (footerTaps >= 5) {
                        footerTaps = 0
                        scope.launch {
                            runCatchingCancellable { CoreHolder.exportLogs() }
                                .onSuccess {
                                    logs = it
                                    showLogs = true
                                }
                                .onFailure { onToast(CoreHolder.exceptionMessage(it)) }
                        }
                    }
                }
                .padding(vertical = 6.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                "AirLoom ${BuildConfig.VERSION_NAME}",
                color = Faint,
                fontSize = 11.sp,
            )
        }
    }

    inspectingPeer?.let { peer ->
        AlertDialog(
            onDismissRequest = { inspectingPeer = null },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text(peer.deviceName, color = Ink, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text("设备节点 ID", color = Muted, fontSize = 11.5.sp)
                    Text(
                        peer.nodeId,
                        color = Ink,
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    copyText(context, peer.nodeId)
                    inspectingPeer = null
                    onToast("节点 ID 已复制")
                }) { Text("复制 ID") }
            },
            dismissButton = {
                TextButton(onClick = { inspectingPeer = null }) { Text("关闭", color = Muted) }
            },
        )
    }

    pendingForgetPeer?.let { peer ->
        AlertDialog(
            onDismissRequest = { pendingForgetPeer = null },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text("删除配对设备？", color = Ink, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = {
                Text(
                    "将移除「${peer.deviceName}」，删除后需要重新扫码或配对才能连接此设备。",
                    color = Muted,
                    fontSize = 13.sp,
                )
            },
            dismissButton = {
                TextButton(onClick = { pendingForgetPeer = null }) {
                    Text("取消", color = Ink)
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        pendingForgetPeer = null
                        scope.launch {
                            runCatchingCancellable { CoreHolder.forgetPeer(peer.nodeId) }
                                .onSuccess {
                                    trusted = trusted.filterNot { it.nodeId == peer.nodeId }
                                    onToast("已移除 ${peer.deviceName}")
                                }
                                .onFailure { onToast(CoreHolder.exceptionMessage(it)) }
                        }
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = AirDanger),
                ) { Text("确认删除") }
            },
        )
    }

    if (showAppPicker) {
        AppPickerDialog(
            selected = whitelist,
            onDismiss = { showAppPicker = false },
            onSave = {
                whitelist = it
                settings.notifyWhitelist = it
                showAppPicker = false
            },
        )
    }
    if (showBtLimitSheet) {
        BluetoothLimitWheelSheet(
            initialMb = btLimitMb,
            onDismiss = { showBtLimitSheet = false },
            onConfirm = { chosen ->
                btLimitMb = chosen
                CoreHolder.setBluetoothLimitMb(chosen)
                showBtLimitSheet = false
            },
        )
    }
    if (showDownloadDialog) {
        DownloadDirectoryPickerDialog(
            initialPath = downloadRoot,
            onDismiss = { showDownloadDialog = false },
            onSelect = { chosen ->
                downloadRoot = chosen
                settings.downloadRoot = chosen
                showDownloadDialog = false
                onToast("默认下载目录已保存，重启后生效")
            },
        )
    }
    if (showRelayDialog) {
        TextInputDialog(
            title = "自定义中继地址",
            initial = relayUrls,
            hint = "每行一个 https://…；留空使用默认",
            onDismiss = { showRelayDialog = false },
            onSave = {
                relayUrls = it
                settings.relayUrls = it
                showRelayDialog = false
                onToast("中继地址已保存，重启后生效")
            },
        )
    }
    if (showDeviceNameDialog) {
        TextInputDialog(
            title = "设备名称",
            initial = deviceName,
            hint = "留空则跟随系统蓝牙名称",
            onDismiss = { showDeviceNameDialog = false },
            onSave = {
                settings.deviceName = it
                deviceName = settings.deviceName
                showDeviceNameDialog = false
                scope.launch {
                    runCatchingCancellable { CoreHolder.renameDevice(deviceName) }
                        .onSuccess { onToast("设备名称已更新") }
                        .onFailure { onToast(CoreHolder.exceptionMessage(it)) }
                }
            },
        )
    }
    if (showLogs) {
        AlertDialog(
            onDismissRequest = { showLogs = false },
            title = { Text("连接日志") },
            text = {
                Column {
                    Text(logs.take(4000), color = Ink, fontSize = 10.sp, fontFamily = FontFamily.Monospace)
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    copyText(context, logs)
                    onToast("日志已复制")
                    showLogs = false
                }) { Text("复制") }
            },
            dismissButton = { TextButton(onClick = {
                val intent = Intent(Intent.ACTION_SEND).apply {
                    type = "text/plain"
                    putExtra(Intent.EXTRA_TEXT, logs)
                }
                runCatchingCancellable { context.startActivity(Intent.createChooser(intent, "分享日志")) }
                showLogs = false
            }) { Text("分享") } },
        )
    }
}

@Composable
private fun TransferHistoryPanel(
    items: List<TransferHistoryItem>,
    selectedTab: String,
    onSelectTab: (String) -> Unit,
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    var showClearConfirm by remember { mutableStateOf(false) }
    val normalizedTab = if (selectedTab == "send") "send" else "receive"
    val shown = remember(items, normalizedTab) {
        items.filter { it.direction == normalizedTab }
    }
    var trackWidth by remember { mutableIntStateOf(0) }
    val selectedIndex = if (normalizedTab == "receive") 0 else 1
    val indicatorOffset by animateFloatAsState(
        targetValue = if (trackWidth > 0) trackWidth / 2f * selectedIndex else 0f,
        animationSpec = spring(dampingRatio = 0.72f, stiffness = 420f),
        label = "history-tab-pill",
    )

    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                Modifier
                    .weight(1f)
                    .airCard(shape = PillShape, elevation = 4.dp, color = Color(0xFFF3F6FA))
                    .padding(4.dp)
                    .onSizeChanged { trackWidth = it.width },
            ) {
                if (trackWidth > 0) {
                    Box(
                        Modifier
                            .offset { IntOffset(indicatorOffset.roundToInt(), 0) }
                            .width(with(LocalDensity.current) { (trackWidth / 2f).toDp() })
                            .height(34.dp)
                            .clip(PillShape)
                            .background(AirCard)
                            .border(1.dp, Color(0x120F172A), PillShape),
                    )
                }
                Row(Modifier.fillMaxWidth()) {
                    listOf("receive" to "已接收", "send" to "已发送").forEach { (tab, label) ->
                        val active = normalizedTab == tab
                        val textColor by animateColorAsState(
                            targetValue = if (active) Ink else Muted,
                            label = "history-tab-ink",
                        )
                        Box(
                            Modifier
                                .weight(1f)
                                .height(34.dp)
                                .clip(PillShape)
                                .clickable(
                                    interactionSource = remember { androidx.compose.foundation.interaction.MutableInteractionSource() },
                                    indication = null,
                                ) { onSelectTab(tab) },
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                label,
                                color = textColor,
                                fontSize = 12.5.sp,
                                fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium,
                            )
                        }
                    }
                }
            }
            if (items.isNotEmpty()) {
                Spacer(Modifier.width(8.dp))
                TextButton(
                    onClick = { showClearConfirm = true },
                    contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                ) {
                    Text("清空记录", fontSize = 12.sp, fontWeight = FontWeight.Medium, color = Muted)
                }
            }
        }

        if (shown.isEmpty()) {
            Box(
                Modifier
                    .fillMaxWidth()
                    .airCard(shape = RoundedCornerShape(18.dp), elevation = 4.dp)
                    .padding(vertical = 36.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    if (normalizedTab == "receive") "暂无已接收文件记录" else "暂无已发送文件记录",
                    color = Faint,
                    fontSize = 13.sp,
                )
            }
        } else {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                shown.forEach { item ->
                    androidx.compose.runtime.key(item.id) {
                        val isReceive = item.direction == "receive"
                        val openClick: (() -> Unit)? = if (isReceive) {
                            { CoreHolder.openReceivedFile(context, item)?.let(onToast) }
                        } else {
                            null
                        }
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 12.dp)
                                .airCard(shape = RowShape, elevation = 4.dp)
                                .rowPressContainer(outerHorizontal = 0.dp, onClick = openClick)
                                .padding(horizontal = 14.dp, vertical = 12.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Box(
                                Modifier
                                    .size(36.dp)
                                    .clip(RoundedCornerShape(11.dp))
                                    .background(if (isReceive) Color(0xFFECFDF5) else AirBlueSoft),
                                contentAlignment = Alignment.Center,
                            ) {
                                Icon(
                                    if (isReceive) Icons.Filled.Download else Icons.Filled.Upload,
                                    contentDescription = null,
                                    tint = if (isReceive) AirGreen else AirBlue,
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                            Spacer(Modifier.width(12.dp))
                            Column(Modifier.weight(1f)) {
                                Text(
                                    item.name,
                                    color = Ink,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Spacer(Modifier.height(3.dp))
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Text(
                                        humanSize(item.sizeBytes),
                                        color = Muted,
                                        fontSize = 11.sp,
                                    )
                                    Text("·", color = Faint, fontSize = 11.sp)
                                    Text(
                                        formatHistoryTime(item.ts),
                                        color = Muted,
                                        fontSize = 11.sp,
                                    )
                                    Box(
                                        Modifier
                                            .clip(PillShape)
                                            .background(Color(0xFFF1F5F9))
                                            .padding(horizontal = 7.dp, vertical = 1.5.dp),
                                    ) {
                                        Text(
                                            item.channel,
                                            color = AirInk,
                                            fontSize = 10.sp,
                                            fontWeight = FontWeight.Medium,
                                        )
                                    }
                                }
                                if (isReceive && !item.path.isNullOrBlank()) {
                                    Text(
                                        item.path,
                                        color = Faint,
                                        fontSize = 10.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        modifier = Modifier.padding(top = 3.dp),
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (showClearConfirm) {
        AlertDialog(
            onDismissRequest = { showClearConfirm = false },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text("清空传输记录？", color = Ink, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = { Text("将清空本机上的全部文件传输记录，不会删除已保存的文件。", color = Muted, fontSize = 13.sp) },
            dismissButton = {
                TextButton(onClick = { showClearConfirm = false }) {
                    Text("取消", color = Ink)
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        showClearConfirm = false
                        CoreHolder.clearTransferHistory()
                        onToast("已清空传输记录")
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = AirDanger),
                ) { Text("确认清空") }
            },
        )
    }
}

private fun formatHistoryTime(ts: Long): String {
    val date = Date(ts)
    val now = Calendar.getInstance()
    val target = Calendar.getInstance().apply { time = date }
    val sameDay = now.get(Calendar.YEAR) == target.get(Calendar.YEAR) &&
        now.get(Calendar.DAY_OF_YEAR) == target.get(Calendar.DAY_OF_YEAR)
    val fmt = if (sameDay) "HH:mm" else "MM-dd HH:mm"
    return SimpleDateFormat(fmt, Locale.getDefault()).format(date)
}

@Composable
private fun ClipboardSettingsSubpage(
    context: Context,
    clipboardMode: ClipboardMode,
    onSelectMode: (ClipboardMode) -> Unit,
    onToast: (String) -> Unit,
) {
    Column(
        Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        SectionCard("后台剪贴板读取方式") {
            ClipboardMode.entries.forEach { mode ->
                Row(
                    Modifier
                        .fillMaxWidth()
                        .rowPressContainer(onClick = { onSelectMode(mode) })
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    RadioButton(selected = clipboardMode == mode, onClick = { onSelectMode(mode) })
                    Column(Modifier.weight(1f)) {
                        Text(
                            when (mode) {
                                ClipboardMode.SHIZUKU -> "Shizuku（推荐，Android 10+ 静默）"
                                ClipboardMode.ADB -> "ADB 一次性授权"
                                ClipboardMode.MANUAL -> "仅手动分享"
                            },
                            color = Ink,
                            fontSize = 13.5.sp,
                        )
                        Text(
                            when (mode) {
                                ClipboardMode.SHIZUKU -> "首次使用请在 Shizuku 中授权本应用"
                                ClipboardMode.ADB -> "电脑执行下方命令后重开 AirLoom"
                                ClipboardMode.MANUAL -> "通过系统分享面板把内容发到电脑"
                            },
                            color = Muted,
                            fontSize = 11.sp,
                        )
                    }
                }
            }
            if (clipboardMode == ClipboardMode.ADB) {
                Spacer(Modifier.height(6.dp))
                AdbCommandBox(context = context, onToast = onToast)
            }
        }
    }
}

@Composable
private fun AdvancedSettingsSubpage(
    context: Context,
    status: FfiStatus?,
    relayUrls: String,
    onOpenRelayDialog: () -> Unit,
    onToast: (String) -> Unit,
) {
    val lifecycleOwner = LocalLifecycleOwner.current
    var resumeTick by remember { mutableIntStateOf(0) }
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) resumeTick++
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
    var batteryOpt by remember {
        mutableStateOf(SettingsFirstFrameCache.permissions?.batteryOpt ?: true)
    }
    LaunchedEffect(resumeTick) {
        batteryOpt = withContext(Dispatchers.IO) {
            runCatching {
                context.getSystemService(PowerManager::class.java)
                    ?.isIgnoringBatteryOptimizations(context.packageName) == true
            }.getOrDefault(true)
        }
    }

    Column(
        Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        SectionCard("保活与权限") {
            val batteryClick: (() -> Unit)? = if (!batteryOpt) {
                {
                    val opened = runCatchingCancellable {
                        context.startActivity(
                            Intent(
                                Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                                Uri.parse("package:${context.packageName}"),
                            ),
                        )
                    }.isSuccess || runCatchingCancellable {
                        context.startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
                    }.isSuccess
                    if (!opened) {
                        onToast("请复制下方 ADB 命令一键授予电池优化白名单")
                    }
                }
            } else {
                null
            }
            Row(
                Modifier
                    .fillMaxWidth()
                    .rowPressContainer(onClick = batteryClick)
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    Icons.Filled.Check,
                    contentDescription = null,
                    tint = if (batteryOpt) AirGreen else Color(0xFFDCE3EC),
                    modifier = Modifier.size(16.dp),
                )
                Spacer(Modifier.width(8.dp))
                Column(Modifier.weight(1f)) {
                    Text("电池优化白名单（0 通知保活）", color = Ink, fontSize = 13.sp)
                    Text(
                        if (batteryOpt) "已加入系统后台防休眠白名单" else "未开启，点击跳转系统设置或使用下方 ADB 授权",
                        color = Muted,
                        fontSize = 11.sp,
                    )
                }
                Text(
                    if (batteryOpt) "已就绪" else "未开启",
                    color = if (batteryOpt) AirGreen else AirDanger,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
            Spacer(Modifier.height(6.dp))
            Text("ADB 一次性授权命令", color = Ink, fontSize = 12.5.sp, fontWeight = FontWeight.Medium)
            Spacer(Modifier.height(6.dp))
            AdbCommandBox(context = context, onToast = onToast)
        }

        SectionCard("网络与设备信息") {
            SettingChevronRow(
                title = "自定义中继地址",
                value = if (relayUrls.isBlank()) "默认中继" else relayUrls.replace("\n", " "),
                onClick = onOpenRelayDialog,
            )
            val localId = status?.localId.orEmpty()
            SettingRow(
                "本机节点 ID",
                if (localId.isBlank()) "初始化中…" else localId.take(16) + "…",
            ) {
                if (localId.isNotBlank()) {
                    copyText(context, localId)
                    onToast("节点 ID 已复制")
                }
            }
        }
    }
}

@Composable
private fun AdbCommandBox(
    context: Context,
    onToast: (String) -> Unit,
) {
    val cmd = ClipboardBridge.adbCommand(context.packageName)
    Column(
        Modifier
            .fillMaxWidth()
            .background(Color(0xFFF3F4F6), RoundedCornerShape(10.dp))
            .padding(10.dp),
    ) {
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                cmd,
                color = Ink,
                fontSize = 10.5.sp,
                fontFamily = FontFamily.Monospace,
                modifier = Modifier.weight(1f),
            )
            IconButton(onClick = {
                copyText(context, cmd)
                onToast("完整授权命令已复制")
            }) {
                Icon(Icons.Filled.ContentCopy, contentDescription = "复制命令", tint = Muted, modifier = Modifier.size(16.dp))
            }
        }
        Text(
            "涵盖：后台剪贴板同步 + 0 通知防休眠保活（兼容 CMD / PowerShell / macOS / Linux）",
            color = Muted,
            fontSize = 10.sp,
            modifier = Modifier.padding(top = 4.dp),
        )
    }
}

@Composable
private fun SettingChevronRow(
    title: String,
    value: String,
    onClick: () -> Unit,
) {
    Row(
        Modifier
            .fillMaxWidth()
            .rowPressContainer(onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(title, color = Ink, fontSize = 13.5.sp, modifier = Modifier.weight(1f))
        Text(
            value,
            color = Muted,
            fontSize = 12.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(start = 8.dp),
        )
        Spacer(Modifier.width(4.dp))
        Icon(
            Icons.Filled.ChevronRight,
            contentDescription = null,
            tint = Faint,
            modifier = Modifier.size(18.dp),
        )
    }
}

@Composable
private fun PermissionsCard(context: Context, mode: ClipboardMode, onToast: (String) -> Unit) {
    val btLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { }
    val lifecycleOwner = LocalLifecycleOwner.current
    var resumeTick by remember { mutableIntStateOf(0) }
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) resumeTick++
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
    var perms by remember {
        mutableStateOf(SettingsFirstFrameCache.permissions ?: PermissionSnapshot())
    }
    LaunchedEffect(mode, resumeTick) {
        val refreshed = withContext(Dispatchers.IO) {
            val listener = runCatching {
                NotificationManagerCompat.getEnabledListenerPackages(context).contains(context.packageName)
            }.getOrDefault(false)
            val allFiles = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                runCatching { Environment.isExternalStorageManager() }.getOrDefault(false)
            } else {
                ContextCompat.checkSelfPermission(context, Manifest.permission.WRITE_EXTERNAL_STORAGE) ==
                    PackageManager.PERMISSION_GRANTED
            }
            val camera = ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                PackageManager.PERMISSION_GRANTED
            val ble = BluetoothNearby.hasPermissions(context)
            val nearbyWifi = Build.VERSION.SDK_INT < 33 ||
                ContextCompat.checkSelfPermission(context, Manifest.permission.NEARBY_WIFI_DEVICES) ==
                PackageManager.PERMISSION_GRANTED
            val shizuku = mode != ClipboardMode.SHIZUKU ||
                (ShizukuBridge.isReady() && ShizukuBridge.hasPermission())
            val batteryOpt = runCatching {
                context.getSystemService(PowerManager::class.java)
                    ?.isIgnoringBatteryOptimizations(context.packageName) == true
            }.getOrDefault(true)
            PermissionSnapshot(listener, allFiles, camera, ble, nearbyWifi, shizuku, batteryOpt)
        }
        SettingsFirstFrameCache.permissions = refreshed
        perms = refreshed
    }
    if (SettingsFirstFrameCache.permissions == null) return
    val listener = perms.listener
    val allFiles = perms.allFiles
    val camera = perms.camera
    val ble = perms.ble
    val nearbyWifi = perms.nearbyWifi
    val shizuku = perms.shizuku
    if (listener && allFiles && camera && ble && nearbyWifi && shizuku) return

    SectionCard("待授予基础权限") {
        if (!listener) {
            PermissionRow("通知使用权（转发必需）", false) {
                context.startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS))
            }
        }
        if (!allFiles) {
            PermissionRow("所有文件访问（电脑互访）", false) {
                runCatchingCancellable {
                    context.startActivity(
                        Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:${context.packageName}")),
                    )
                }.onFailure { onToast("请在系统设置中手动授予所有文件访问") }
            }
        }
        if (!camera) {
            PermissionRow("相机（扫码配对）", false) {}
        }
        if (!ble) {
            PermissionRow("蓝牙近场（免配对连接）", false) {
                btLauncher.launch(BluetoothNearby.requiredPermissions())
            }
        }
        if (!nearbyWifi) {
            PermissionRow("附近设备（按需 Wi-Fi Direct）", false) {
                (context as? Activity)?.let {
                    ActivityCompat.requestPermissions(
                        it,
                        arrayOf(Manifest.permission.NEARBY_WIFI_DEVICES),
                        4202,
                    )
                }
            }
        }
        if (mode == ClipboardMode.SHIZUKU && !shizuku) {
            PermissionRow("Shizuku 剪贴板权限", false) {
                if (!ShizukuBridge.hasPermission()) ShizukuBridge.requestPermission()
                else ClipboardBridge.grantViaShizuku(context.packageName)
            }
        }
    }
}

@Composable
private fun PermissionRow(title: String, granted: Boolean, action: () -> Unit) {
    Row(Modifier.fillMaxWidth().padding(vertical = 5.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(
            Icons.Filled.Check,
            contentDescription = null,
            tint = if (granted) AirGreen else Color(0xFFDCE3EC),
            modifier = Modifier.size(15.dp),
        )
        Spacer(Modifier.width(8.dp))
        Text(title, color = if (granted) Muted else Ink, fontSize = 12.sp, modifier = Modifier.weight(1f))
        if (!granted) {
            TextButton(onClick = action, contentPadding = PaddingValues(horizontal = 8.dp)) {
                Text("去授权", fontSize = 12.sp, color = Ink)
            }
        }
    }
}

@Composable
private fun SectionCard(title: String, content: @Composable () -> Unit) {
    Column(
        Modifier
            .fillMaxWidth()
            .airCard(
                shape = RoundedCornerShape(20.dp),
                elevation = 8.dp,
                color = AirCard,
                outline = AirHairline,
            )
            .padding(18.dp),
    ) {
        Text(
            title,
            color = AirSub,
            fontSize = 12.sp,
            fontWeight = FontWeight.SemiBold,
            letterSpacing = 0.4.sp,
        )
        Spacer(Modifier.height(10.dp))
        content()
    }
}

@Composable
private fun SettingSwitchRow(title: String, subtitle: String, checked: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .rowPressContainer(onClick = { onChange(!checked) })
            .padding(horizontal = 12.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, color = Ink, fontSize = 13.sp)
            Text(subtitle, color = Muted, fontSize = 11.sp)
        }
        AirLoomPhysicalSwitch(checked = checked, onCheckedChange = onChange)
    }
}

@Composable
private fun SettingRow(title: String, value: String, onClick: () -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .rowPressContainer(onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(title, color = Ink, fontSize = 13.sp, modifier = Modifier.weight(1f))
        Text(value, color = Muted, fontSize = 11.sp, maxLines = 1, modifier = Modifier.width(180.dp))
    }
}

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
private fun BluetoothLimitWheelSheet(
    initialMb: Int,
    onDismiss: () -> Unit,
    onConfirm: (Int) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val view = LocalView.current
    val density = LocalDensity.current
    val rowHeight = 46.dp
    val rowHeightPx = with(density) { rowHeight.toPx() }
    val values = remember { (0..10).toList() }
    val clampedInitial = initialMb.coerceIn(0, 10)
    val listState = rememberLazyListState(initialFirstVisibleItemIndex = clampedInitial)
    val flingBehavior = rememberSnapFlingBehavior(lazyListState = listState)
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)

    val centeredMb by remember {
        derivedStateOf {
            val info = listState.layoutInfo
            val centerY = (info.viewportStartOffset + info.viewportEndOffset) / 2f
            info.visibleItemsInfo.minByOrNull { item ->
                abs(item.offset + item.size / 2f - centerY)
            }?.index?.coerceIn(0, 10) ?: clampedInitial
        }
    }

    var settledOnce by remember { mutableStateOf(false) }
    LaunchedEffect(centeredMb) {
        if (settledOnce) {
            runCatching { view.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK) }
        } else {
            settledOnce = true
        }
    }

    fun closeSmoothly(after: (() -> Unit)? = null) {
        scope.launch {
            runCatchingCancellable { sheetState.hide() }
        }.invokeOnCompletion {
            after?.invoke() ?: onDismiss()
        }
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = AirCard,
        scrimColor = Color.Black.copy(alpha = 0.28f),
        shape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp),
        dragHandle = {
            Box(
                Modifier
                    .padding(top = 10.dp, bottom = 6.dp)
                    .size(width = 38.dp, height = 4.dp)
                    .background(Color(0xFFD7DEE8), CircleShape),
            )
        },
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .padding(start = 20.dp, end = 20.dp, top = 2.dp, bottom = 24.dp),
        ) {
            Text(
                "蓝牙直传上限",
                color = Ink,
                fontSize = 17.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Spacer(Modifier.height(14.dp))

            Box(
                Modifier
                    .fillMaxWidth()
                    .height(rowHeight * 5),
                contentAlignment = Alignment.Center,
            ) {
                // Center highlight strip (borderless light gray #ECEFF4)
                Box(
                    Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 8.dp)
                        .height(44.dp)
                        .clip(RoundedCornerShape(14.dp))
                        .background(AirCanvas),
                )

                LazyColumn(
                    state = listState,
                    flingBehavior = flingBehavior,
                    contentPadding = PaddingValues(vertical = rowHeight * 2),
                    modifier = Modifier.fillMaxSize(),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    items(values.size, key = { values[it] }) { index ->
                        val value = values[index]
                        val distRatio by remember {
                            derivedStateOf {
                                val info = listState.layoutInfo
                                val centerY = (info.viewportStartOffset + info.viewportEndOffset) / 2f
                                val itemInfo = info.visibleItemsInfo.firstOrNull { it.index == index }
                                if (itemInfo == null || rowHeightPx <= 1f) {
                                    if (index == centeredMb) 0f else 2f
                                } else {
                                    abs(itemInfo.offset + itemInfo.size / 2f - centerY) / rowHeightPx
                                }
                            }
                        }
                        val active = distRatio < 0.45f
                        val scale = lerp(1f, 0.78f, (distRatio / 1.5f).coerceIn(0f, 1f))
                        val alpha = lerp(1f, 0.28f, (distRatio / 1.8f).coerceIn(0f, 1f))
                        Box(
                            Modifier
                                .fillMaxWidth()
                                .height(rowHeight)
                                .clickable(
                                    interactionSource = remember {
                                        androidx.compose.foundation.interaction.MutableInteractionSource()
                                    },
                                    indication = null,
                                ) {
                                    scope.launch { listState.animateScrollToItem(index) }
                                },
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                value.toString(),
                                color = if (active) Ink else Muted,
                                fontSize = if (active) 22.sp else 19.sp,
                                fontWeight = if (active) FontWeight.Bold else FontWeight.Medium,
                                style = androidx.compose.ui.text.TextStyle(fontFeatureSettings = "tnum"),
                                modifier = Modifier
                                    .padding(end = 26.dp)
                                    .graphicsLayer {
                                        scaleX = scale
                                        scaleY = scale
                                        this.alpha = alpha
                                    },
                            )
                        }
                    }
                }

                // Stationary MB unit aligned smoothly beside the centered number
                Text(
                    "MB",
                    color = Ink,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.offset(x = 26.dp, y = 1.dp),
                )

                // Top & bottom edge white feather masks
                Box(
                    Modifier
                        .align(Alignment.TopCenter)
                        .fillMaxWidth()
                        .height(48.dp)
                        .background(Brush.verticalGradient(listOf(AirCard, Color.Transparent))),
                )
                Box(
                    Modifier
                        .align(Alignment.BottomCenter)
                        .fillMaxWidth()
                        .height(48.dp)
                        .background(Brush.verticalGradient(listOf(Color.Transparent, AirCard))),
                )
            }

            Spacer(Modifier.height(10.dp))
            Text(
                if (centeredMb == 0) {
                    "已关闭蓝牙传文件，所有文件一律走局域网 / Wi-Fi 直连或远程"
                } else {
                    "不超过 $centeredMb MB 的文件优先走蓝牙免流量传输"
                },
                color = Muted,
                fontSize = 11.5.sp,
                modifier = Modifier.align(Alignment.CenterHorizontally),
            )
            Spacer(Modifier.height(18.dp))

            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                OutlinedButton(
                    onClick = { closeSmoothly() },
                    modifier = Modifier
                        .weight(1f)
                        .height(44.dp),
                    shape = RoundedCornerShape(14.dp),
                ) {
                    Text("取消", color = Muted, fontSize = 14.sp)
                }
                Button(
                    onClick = { closeSmoothly { onConfirm(centeredMb) } },
                    modifier = Modifier
                        .weight(1f)
                        .height(44.dp),
                    shape = RoundedCornerShape(14.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = AirCharcoal,
                        contentColor = Color.White,
                    ),
                ) {
                    Text("确定", fontSize = 14.sp)
                }
            }
        }
    }
}

@Composable
private fun DownloadDirectoryPickerDialog(
    initialPath: String,
    onDismiss: () -> Unit,
    onSelect: (String) -> Unit,
) {
    val context = LocalContext.current
    val storageRoot = remember { Environment.getExternalStorageDirectory() }
    val rootAbs = remember { storageRoot.absolutePath.trimEnd('/') }
    var currentDir by remember {
        mutableStateOf(
            File(initialPath).takeIf { it.isDirectory }
                ?: File(storageRoot, "Download/AirLoom").takeIf { it.isDirectory }
                ?: storageRoot,
        )
    }
    var subDirs by remember { mutableStateOf<List<File>>(emptyList()) }
    var refreshKey by remember { mutableIntStateOf(0) }
    var creatingFolder by remember { mutableStateOf(false) }
    var newFolderName by remember { mutableStateOf("") }
    var folderError by remember { mutableStateOf<String?>(null) }

    val quickTargets = remember(storageRoot) {
        listOf(
            "Download/AirLoom" to File(storageRoot, "Download/AirLoom"),
            "Download" to File(storageRoot, "Download"),
            "Documents" to File(storageRoot, "Documents"),
        )
    }

    LaunchedEffect(currentDir, refreshKey) {
        folderError = null
        subDirs = withContext(Dispatchers.IO) {
            runCatching {
                currentDir.listFiles()
                    ?.filter { it.isDirectory && !it.name.startsWith(".") }
                    ?.sortedBy { it.name.lowercase() }
                    ?: emptyList()
            }.getOrDefault(emptyList())
        }
    }

    val currentAbs = currentDir.absolutePath.trimEnd('/')
    val canGoUp = currentAbs.length > rootAbs.length && currentDir.parentFile != null
    val displayPath = remember(currentAbs, rootAbs) {
        if (currentAbs == rootAbs) "内部存储"
        else "内部存储" + currentAbs.removePrefix(rootAbs)
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 18.dp)
                .clip(RoundedCornerShape(24.dp))
                .background(AirCard)
                .border(1.dp, AirHairline, RoundedCornerShape(24.dp))
                .padding(18.dp),
        ) {
            Row(
                Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "选择默认下载目录",
                    color = Ink,
                    fontSize = 16.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.weight(1f),
                )
                Box(
                    Modifier
                        .size(32.dp)
                        .clip(CircleShape)
                        .background(AirCanvas)
                        .clickable { onDismiss() },
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(Icons.Filled.Close, contentDescription = "关闭", tint = Muted, modifier = Modifier.size(16.dp))
                }
            }

            Spacer(Modifier.height(10.dp))
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                quickTargets.forEach { (label, dir) ->
                    val selected = dir.absolutePath.trimEnd('/') == currentAbs
                    Box(
                        Modifier
                            .clip(PillShape)
                            .background(if (selected) AirBlueBadge else AirCanvas)
                            .border(
                                1.dp,
                                if (selected) Color(0x332563EB) else AirHairline,
                                PillShape,
                            )
                            .clickable {
                                if (!dir.exists()) runCatching { dir.mkdirs() }
                                currentDir = dir
                                refreshKey++
                            }
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                    ) {
                        Text(
                            label,
                            color = if (selected) AirBlue else Ink,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                        )
                    }
                }
            }

            Spacer(Modifier.height(12.dp))
            Row(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(AirCanvas)
                    .padding(horizontal = 8.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier
                        .size(30.dp)
                        .clip(CircleShape)
                        .clickable(enabled = canGoUp) {
                            currentDir.parentFile?.let { parent -> currentDir = parent }
                        },
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        Icons.Filled.ArrowBack,
                        contentDescription = "返回上一级",
                        tint = if (canGoUp) Ink else Color(0xFFCBD5E1),
                        modifier = Modifier.size(16.dp),
                    )
                }
                Spacer(Modifier.width(4.dp))
                Text(
                    displayPath,
                    color = Ink,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Box(
                    Modifier
                        .clip(PillShape)
                        .background(AirCard)
                        .border(1.dp, AirHairline, PillShape)
                        .clickable {
                            creatingFolder = !creatingFolder
                            folderError = null
                        }
                        .padding(horizontal = 9.dp, vertical = 4.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                        Icon(Icons.Filled.Add, contentDescription = null, tint = Ink, modifier = Modifier.size(13.dp))
                        Text("新建", color = Ink, fontSize = 11.sp, fontWeight = FontWeight.Medium)
                    }
                }
            }

            if (creatingFolder) {
                Spacer(Modifier.height(8.dp))
                Row(
                    Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    OutlinedTextField(
                        value = newFolderName,
                        onValueChange = { newFolderName = it },
                        placeholder = { Text("输入子目录名称", fontSize = 12.sp) },
                        singleLine = true,
                        modifier = Modifier.weight(1f),
                    )
                    Button(
                        onClick = {
                            val cleaned = newFolderName.trim().replace('/', '_').replace('\\', '_')
                            if (cleaned.isEmpty()) {
                                folderError = "请输入目录名"
                                return@Button
                            }
                            val target = File(currentDir, cleaned)
                            val ok = runCatching { target.exists() || target.mkdirs() }.getOrDefault(false)
                            if (ok && target.isDirectory) {
                                newFolderName = ""
                                creatingFolder = false
                                currentDir = target
                                refreshKey++
                            } else {
                                folderError = "无法创建目录，请确认已授予文件权限"
                            }
                        },
                        colors = ButtonDefaults.buttonColors(containerColor = AirCharcoal),
                        shape = PillShape,
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
                    ) { Text("创建", fontSize = 12.sp) }
                }
                folderError?.let {
                    Text(it, color = AirDanger, fontSize = 11.sp, modifier = Modifier.padding(top = 4.dp))
                }
            }

            Spacer(Modifier.height(10.dp))
            Box(
                Modifier
                    .fillMaxWidth()
                    .heightIn(min = 180.dp, max = 260.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(AirCanvas)
                    .border(1.dp, AirHairline, RoundedCornerShape(14.dp)),
            ) {
                if (subDirs.isEmpty()) {
                    Column(
                        Modifier.fillMaxSize().padding(16.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.Center,
                    ) {
                        Text("当前目录下没有子文件夹", color = Muted, fontSize = 12.sp)
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && !Environment.isExternalStorageManager()) {
                            Spacer(Modifier.height(8.dp))
                            TextButton(onClick = {
                                runCatching {
                                    context.startActivity(
                                        Intent(
                                            Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                                            Uri.parse("package:${context.packageName}"),
                                        ),
                                    )
                                }
                            }) { Text("去授予「所有文件访问」权限", color = AirBlue, fontSize = 12.sp) }
                        }
                    }
                } else {
                    LazyColumn(
                        Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(vertical = 6.dp),
                    ) {
                        items(subDirs, key = { it.absolutePath }) { dir ->
                            Row(
                                Modifier
                                    .fillMaxWidth()
                                    .clickable { currentDir = dir }
                                    .padding(horizontal = 12.dp, vertical = 10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Icon(
                                    Icons.Filled.Folder,
                                    contentDescription = null,
                                    tint = AirBlue,
                                    modifier = Modifier.size(18.dp),
                                )
                                Spacer(Modifier.width(10.dp))
                                Text(
                                    dir.name,
                                    color = Ink,
                                    fontSize = 13.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }
                }
            }

            Spacer(Modifier.height(14.dp))
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                OutlinedButton(
                    onClick = onDismiss,
                    shape = PillShape,
                    modifier = Modifier.weight(1f).height(42.dp),
                ) {
                    Text("取消", color = Muted, fontSize = 13.sp)
                }
                Button(
                    onClick = {
                        runCatching { if (!currentDir.exists()) currentDir.mkdirs() }
                        onSelect(currentDir.absolutePath)
                    },
                    shape = PillShape,
                    colors = ButtonDefaults.buttonColors(containerColor = AirCharcoal),
                    modifier = Modifier.weight(1.4f).height(42.dp),
                ) {
                    Text("选择当前目录", color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                }
            }
        }
    }
}

@Composable
private fun TextInputDialog(title: String, initial: String, hint: String = "", onDismiss: () -> Unit, onSave: (String) -> Unit) {
    var text by remember { mutableStateOf(initial) }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = {
            OutlinedTextField(
                value = text,
                onValueChange = { text = it },
                label = { if (hint.isNotBlank()) Text(hint, fontSize = 11.sp) },
                singleLine = false,
                modifier = Modifier.fillMaxWidth(),
            )
        },
        confirmButton = { Button(onClick = { onSave(text.trim()) }) { Text("保存") } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("取消") } },
    )
}

@Composable
private fun AppIcon(pkg: String, label: String, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val initialBitmap = remember(pkg) { AppIconCache.cachedImageBitmap(pkg) }
    val state by produceState<ImageBitmap?>(initialValue = initialBitmap, pkg) {
        if (value == null) {
            value = AppIconCache.loadImageBitmap(context, pkg)
        }
    }
    Box(
        modifier
            .clip(RoundedCornerShape(10.dp))
            .background(Color.White)
            .border(1.dp, AirHairline, RoundedCornerShape(10.dp))
            .padding(4.dp),
        contentAlignment = Alignment.Center,
    ) {
        val icon = state
        if (icon != null) {
            Image(
                bitmap = icon,
                contentDescription = null,
                contentScale = ContentScale.Fit,
                modifier = Modifier.fillMaxSize(),
            )
        } else {
            Text(
                label.trim().firstOrNull()?.uppercase() ?: "?",
                color = AirBlue,
                fontSize = 14.sp,
                fontWeight = FontWeight.SemiBold,
            )
        }
    }
}

/**
 * Selection lives in a SnapshotStateMap. Each row derives its own boolean from it, so a tap only
 * invalidates that row (and the count badge), never the whole list.
 */
@Stable
private class WhitelistSelectionState(initial: Set<String>) {
    private val checked = mutableStateMapOf<String, Boolean>().apply {
        initial.forEach { put(it, true) }
    }
    private val countState = derivedStateOf { checked.count { it.value } }
    val count: Int get() = countState.value

    fun isChecked(pkg: String): Boolean = checked[pkg] ?: false

    fun toggle(pkg: String) {
        checked[pkg] = !(checked[pkg] ?: false)
    }

    fun snapshot(): Set<String> = checked.filterValues { it }.keys.toSet()
}

@Composable
private fun WhitelistSelectedCountBadge(selection: WhitelistSelectionState) {
    Text(
        "${selection.count} 个已选",
        color = AirBlue,
        fontSize = 11.sp,
        fontWeight = FontWeight.Medium,
        modifier = Modifier
            .background(AirBlueSoft, CircleShape)
            .padding(horizontal = 10.dp, vertical = 5.dp),
    )
}

@Composable
private fun WhitelistAppRow(
    app: AppIconCache.WhitelistApp,
    selection: WhitelistSelectionState,
) {
    val checked by remember(app.pkg) { derivedStateOf { selection.isChecked(app.pkg) } }
    val circleFill by animateColorAsState(
        targetValue = if (checked) AirBlue else Color.White,
        animationSpec = tween(durationMillis = 120),
        label = "whitelist-circle-fill",
    )
    val circleBorder by animateColorAsState(
        targetValue = if (checked) AirBlue else Color(0xFFD0D8E3),
        animationSpec = tween(durationMillis = 120),
        label = "whitelist-circle-border",
    )
    val checkScale by animateFloatAsState(
        targetValue = if (checked) 1f else 0.55f,
        animationSpec = tween(durationMillis = 120),
        label = "whitelist-check-scale",
    )

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .rowPressContainer(onClick = { selection.toggle(app.pkg) })
            .height(58.dp)
            .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        // Purely visual marker: intentionally no clickable/Checkbox so the whole row owns the tap.
        Box(
            Modifier
                .size(24.dp)
                .clip(CircleShape)
                .background(circleFill)
                .border(1.2.dp, circleBorder, CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            if (checked) {
                Icon(
                    Icons.Filled.Check,
                    contentDescription = null,
                    tint = Color.White,
                    modifier = Modifier
                        .size(15.dp)
                        .graphicsLayer {
                            scaleX = checkScale
                            scaleY = checkScale
                        },
                )
            }
        }
        Spacer(Modifier.width(12.dp))
        AppIcon(
            pkg = app.pkg,
            label = app.label,
            modifier = Modifier.size(38.dp),
        )
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(
                app.label,
                color = Ink,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                app.pkg,
                color = Faint,
                fontSize = 10.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun WhitelistSkeletonList() {
    Column(
        Modifier
            .fillMaxSize()
            .padding(horizontal = 12.dp, vertical = 6.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        repeat(8) {
            Row(
                Modifier
                    .fillMaxWidth()
                    .height(58.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(Color(0xFFF6F8FB))
                    .padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier
                        .size(24.dp)
                        .clip(CircleShape)
                        .background(AirCanvas),
                )
                Spacer(Modifier.width(12.dp))
                Box(
                    Modifier
                        .size(38.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(AirCanvas),
                )
                Spacer(Modifier.width(12.dp))
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Box(
                        Modifier
                            .width(116.dp)
                            .height(12.dp)
                            .clip(RoundedCornerShape(6.dp))
                            .background(AirCanvas),
                    )
                    Box(
                        Modifier
                            .width(176.dp)
                            .height(9.dp)
                            .clip(RoundedCornerShape(5.dp))
                            .background(Color(0xFFF1F5F9)),
                    )
                }
            }
        }
    }
}

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
private fun AppPickerDialog(selected: Set<String>, onDismiss: () -> Unit, onSave: (Set<String>) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var query by remember { mutableStateOf("") }
    // Phase 1 -> Phase 2: keep the first frame to header + search + a minimal placeholder while
    // the bottom sheet slide-in animates. LazyColumn / A-Z index / grouping mount only afterwards.
    var listReady by remember { mutableStateOf(false) }
    val selection = remember(selected) { WhitelistSelectionState(selected) }
    val preloadedApps by AppIconCache.whitelistApps.collectAsState()
    val listState = rememberLazyListState()
    val cancelInteraction = remember { MutableInteractionSource() }
    val saveInteraction = remember { MutableInteractionSource() }
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)

    LaunchedEffect(Unit) {
        // Scanning and icon decoding run in AppIconCache on Dispatchers.IO. Never force a rescan
        // here: re-publishing the whole list during the sheet animation is what caused the jank.
        AppIconCache.warmUpWhitelistApps(context, scope)
    }
    LaunchedEffect(Unit) {
        delay(240)
        listReady = true
    }

    val filtered = remember(query, preloadedApps, listReady) {
        if (!listReady) return@remember emptyList()
        val apps = preloadedApps ?: return@remember emptyList()
        if (query.isBlank()) apps
        else apps.filter {
            it.label.contains(query, ignoreCase = true) ||
                it.pkg.contains(query, ignoreCase = true)
        }
    }
    val groups = remember(filtered, listReady) {
        if (!listReady || filtered.isEmpty()) return@remember emptyList()
        val popular = filtered.filter { it.isPopular }
        val others = filtered.filterNot { it.isPopular }
            .groupBy { it.initial }
            .toList()
            .sortedWith(compareBy({ if (it.first == '#') 1 else 0 }, { it.first }))
            .map { (ch, list) -> ch to list }
        buildList {
            if (popular.isNotEmpty()) add('★' to popular)
            addAll(others)
        }
    }
    val starts = remember(groups) {
        val map = mutableMapOf<Char, Int>()
        var cursor = 0
        groups.forEach { (letter, list) ->
            map[letter] = cursor
            cursor += 1 + list.size
        }
        map
    }
    val letters = remember(groups) { groups.map { it.first } }

    fun closeSmoothly(after: (() -> Unit)? = null) {
        scope.launch {
            runCatchingCancellable { sheetState.hide() }
        }.invokeOnCompletion {
            after?.invoke() ?: onDismiss()
        }
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = AirCard,
        scrimColor = Color.Black.copy(alpha = 0.28f),
        shape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp),
        dragHandle = {
            Box(
                Modifier
                    .padding(top = 10.dp, bottom = 6.dp)
                    .size(width = 38.dp, height = 4.dp)
                    .background(Color(0xFFD7DEE8), CircleShape),
            )
        },
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .fillMaxHeight(0.88f),
        ) {
            Row(
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text("通知转发白名单", color = Ink, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
                    Text(
                        "只转发勾选应用的通知",
                        color = Muted,
                        fontSize = 11.5.sp,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
                WhitelistSelectedCountBadge(selection)
            }
            Spacer(Modifier.height(14.dp))
            OutlinedTextField(
                value = query,
                onValueChange = { query = it },
                placeholder = { Text("搜索应用", color = Faint, fontSize = 13.sp) },
                singleLine = true,
                shape = RoundedCornerShape(13.dp),
                leadingIcon = {
                    Icon(
                        Icons.Filled.Search,
                        contentDescription = null,
                        tint = Faint,
                        modifier = Modifier.size(18.dp),
                    )
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 18.dp),
            )
            Spacer(Modifier.height(10.dp))
            Box(Modifier.weight(1f).fillMaxWidth()) {
                when {
                    !listReady -> Text(
                        "正在加载应用列表",
                        color = Faint,
                        fontSize = 12.sp,
                        modifier = Modifier.align(Alignment.Center),
                    )
                    preloadedApps == null -> WhitelistSkeletonList()
                    groups.isEmpty() -> {
                        Text(
                            "没有匹配的应用",
                            color = Faint,
                            fontSize = 12.sp,
                            modifier = Modifier.align(Alignment.Center),
                        )
                    }
                    else -> {
                        Row(Modifier.fillMaxSize()) {
                            LazyColumn(
                                state = listState,
                                modifier = Modifier.weight(1f).fillMaxHeight(),
                                contentPadding = PaddingValues(bottom = 8.dp),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                groups.forEach { (letter, groupApps) ->
                                    item(key = "head-$letter") {
                                        Text(
                                            if (letter == '★') "常用应用" else letter.toString(),
                                            color = if (letter == '★') AirBlue else Faint,
                                            fontSize = 10.5.sp,
                                            fontWeight = FontWeight.SemiBold,
                                            modifier = Modifier.padding(start = 24.dp, top = 10.dp, bottom = 3.dp),
                                        )
                                    }
                                    items(
                                        groupApps,
                                        key = { it.pkg },
                                        contentType = { "whitelist-row" },
                                    ) { app ->
                                        WhitelistAppRow(app = app, selection = selection)
                                    }
                                }
                            }
                            AlphabetIndex(
                                letters = letters,
                                modifier = Modifier
                                    .width(26.dp)
                                    .padding(end = 4.dp)
                                    .fillMaxHeight(),
                                onSeek = { letter ->
                                    starts[letter]?.let { index ->
                                        scope.launch { listState.scrollToItem(index) }
                                    }
                                },
                            )
                        }
                    }
                }
            }
            Row(
                Modifier
                    .fillMaxWidth()
                    .padding(start = 18.dp, end = 18.dp, top = 10.dp, bottom = 18.dp),
            ) {
                OutlinedButton(
                    onClick = { closeSmoothly() },
                    interactionSource = cancelInteraction,
                    shape = RoundedCornerShape(14.dp),
                    modifier = Modifier
                        .weight(1f)
                        .height(44.dp)
                        .airPressScale(cancelInteraction),
                ) {
                    Text("取消", color = Muted, fontSize = 14.sp)
                }
                Spacer(Modifier.width(10.dp))
                Button(
                    onClick = { closeSmoothly { onSave(selection.snapshot()) } },
                    interactionSource = saveInteraction,
                    modifier = Modifier
                        .weight(1.35f)
                        .height(44.dp)
                        .airPressScale(saveInteraction),
                    shape = RoundedCornerShape(14.dp),
                    colors = ButtonDefaults.buttonColors(containerColor = AirCharcoal),
                ) {
                    Text("保存", color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.Medium)
                }
            }
        }
    }
}

@Composable
private fun AlphabetIndex(
    letters: List<Char>,
    modifier: Modifier,
    onSeek: (Char) -> Unit,
) {
    if (letters.isEmpty()) return
    var barHeight by remember { mutableStateOf(0f) }
    var activeIndex by remember { mutableStateOf<Int?>(null) }
    var touchY by remember { mutableStateOf(0f) }
    val density = androidx.compose.ui.platform.LocalDensity.current
    val itemHeight = if (barHeight <= 0f) 0f else barHeight / letters.size

    fun pick(y: Float) {
        if (letters.isEmpty() || itemHeight <= 0f) return
        val index = (y / itemHeight).toInt().coerceIn(0, letters.lastIndex)
        activeIndex = index
        touchY = y
        onSeek(letters[index])
    }

    Box(
        modifier
            .onSizeChanged { barHeight = it.height.toFloat() }
            .pointerInput(letters, itemHeight) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    pick(down.position.y)
                    var pressed = true
                    while (pressed) {
                        val event = awaitPointerEvent()
                        val change = event.changes.firstOrNull { it.id == down.id }
                        if (change == null || !change.pressed) {
                            pressed = false
                        } else {
                            pick(change.position.y)
                            change.consume()
                        }
                    }
                    activeIndex = null
                }
            },
        contentAlignment = Alignment.TopCenter,
    ) {
        Column(
            Modifier.fillMaxSize(),
            verticalArrangement = Arrangement.SpaceEvenly,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            letters.forEachIndexed { index, letter ->
                Text(
                    letter.toString(),
                    color = if (activeIndex == index) AirBlue else Faint,
                    fontSize = 9.sp,
                    fontWeight = if (activeIndex == index) FontWeight.Bold else FontWeight.Medium,
                )
            }
        }
        activeIndex?.let { index ->
            Box(
                Modifier
                    .offset {
                        androidx.compose.ui.unit.IntOffset(
                            x = with(density) { (-48).dp.roundToPx() },
                            y = (touchY - with(density) { 18.dp.toPx() }).roundToInt(),
                        )
                    }
                    .size(36.dp)
                    .background(AirBlue.copy(alpha = 0.86f), androidx.compose.foundation.shape.CircleShape),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    letters[index].toString(),
                    color = Color.White,
                    fontSize = 16.sp,
                    fontWeight = FontWeight.Bold,
                )
            }
        }
    }
}

/**
 * HyperOS-style scroll edge: the list is rendered offscreen and the first
 * [height] dp are erased with a vertical DstIn gradient, so content glides
 * under the floating controls instead of being cut by a hard line.
 */
private fun Modifier.settingsTopFade(height: Dp): Modifier = this
    .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
    .drawWithContent {
        drawContent()
        val fade = height.toPx()
        if (fade > 0f) {
            drawRect(
                brush = Brush.verticalGradient(
                    0f to Color.Black.copy(alpha = 0f),
                    1f to Color.Black,
                ),
                topLeft = Offset.Zero,
                size = Size(size.width, fade),
                blendMode = BlendMode.DstIn,
            )
        }
    }

/** Blur is a RenderEffect; keep the pre-31 path clean instead of a no-op layer. */
private fun Modifier.blurIfSupported(radius: Dp): Modifier =
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && radius > 0.dp) {
        blur(radius)
    } else {
        this
    }

private fun copyText(context: Context, text: String) {
    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    cm.setPrimaryClip(ClipData.newPlainText("AirLoom", text))
}
