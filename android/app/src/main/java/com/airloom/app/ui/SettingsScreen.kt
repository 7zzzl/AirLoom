package com.airloom.app.ui

import android.Manifest
import android.app.Activity
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.drawable.ColorDrawable
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.PowerManager
import android.os.SystemClock
import android.content.pm.PackageManager
import android.provider.Settings
import android.view.HapticFeedbackConstants
import androidx.compose.foundation.gestures.snapping.rememberSnapFlingBehavior
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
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
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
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
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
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
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Upload
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.window.DialogWindowProvider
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
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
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
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import com.airloom.app.data.AppSettings
import com.airloom.app.data.ClipboardTileState
import com.airloom.app.data.TransferHistoryItem
import com.airloom.app.BuildConfig
import com.airloom.app.R
import com.airloom.app.service.ClipboardTileService
import com.airloom.app.service.TaskRemovalWatchService
import com.airloom.app.sync.AppIconCache
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.BluetoothNearby
import com.airloom.app.sync.NearbyLink
import com.airloom.app.util.SystemSettingsNavigator
import com.airloom.app.util.findActivity
import com.airloom.app.util.humanSize
import com.airloom.app.util.runCatchingCancellable
import com.airloom.app.ui.components.AirLoomDialog
import com.airloom.app.ui.components.AirLoomDialogTextField
import com.airloom.app.ui.components.AirLoomListRow
import com.airloom.app.ui.components.AirLoomPhysicalSwitch
import com.airloom.app.ui.components.AirLoomSectionHeader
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

/** Standalone cards (history entry card) share the rounded 14.dp list-card shape. */
private val RowShape = RoundedCornerShape(14.dp)

/** Calm semantic tones used on the settings pages (no saturated fills). */
private val RemoveTone = Color(0xFFA4433D)
private val RemoveToneSurface = Color(0xFFFBF1F0)
private val ReadyTone = Color(0xFF15803D)
private val AttentionTone = Color(0xFFB45309)

enum class SettingsPage {
    MAIN,
    HISTORY,
    ADVANCED,
}

private data class PermissionSnapshot(
    val listener: Boolean = false,
    val allFiles: Boolean = false,
    val camera: Boolean = false,
    val ble: Boolean = false,
    val nearbyWifi: Boolean = false,
    val batteryOpt: Boolean = false,
)

private object SettingsFirstFrameCache {
    @Volatile var permissions: PermissionSnapshot? = null
    @Volatile var trustedPeers: List<FfiTrustedPeer> = emptyList()
}

@Composable
internal fun SettingsScreen(
    status: FfiStatus?,
    page: SettingsPage = SettingsPage.MAIN,
    onNavigatePage: (SettingsPage) -> Unit = {},
    historyTab: String = "receive",
    onHistoryTabChange: (String) -> Unit = {},
    onToast: (String) -> Unit,
    overlays: SettingsOverlayController,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val settings = AppSettings.get(context)
    val transferHistory by CoreHolder.transferHistory.collectAsState()
    val clipboardTileAdded by ClipboardTileState.added.collectAsState()

    var clipboardEnabled by remember { mutableStateOf(settings.clipboardEnabled) }
    var notificationForward by remember { mutableStateOf(settings.notificationForward) }
    var whitelist by remember { mutableStateOf(settings.notifyWhitelist) }
    var btLimitMb by remember { mutableIntStateOf(settings.bluetoothLimitMb) }
    var galleryRefresh by remember { mutableStateOf(settings.galleryRefresh) }
    var downloadRoot by remember { mutableStateOf(settings.downloadRoot) }
    var relayUrls by remember { mutableStateOf(settings.relayUrls) }
    var deviceName by remember { mutableStateOf(settings.deviceName) }
    var trusted by remember { mutableStateOf(SettingsFirstFrameCache.trustedPeers) }
    var pendingForgetPeer by remember { mutableStateOf<FfiTrustedPeer?>(null) }

    LaunchedEffect(Unit) {
        AppIconCache.warmUpWhitelistApps(context, scope)
        runCatchingCancellable { CoreHolder.trustedPeers() }.onSuccess {
            SettingsFirstFrameCache.trustedPeers = it
            trusted = it
        }
    }

    val tileLifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(tileLifecycleOwner) {
        ClipboardTileState.refresh(context)
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                // Re-read after the native add dialog or the Quick Settings editor.
                ClipboardTileState.refresh(context)
            }
        }
        tileLifecycleOwner.lifecycle.addObserver(observer)
        onDispose { tileLifecycleOwner.lifecycle.removeObserver(observer) }
    }

    when (page) {
        SettingsPage.HISTORY -> {
            TransferHistoryPanel(
                items = transferHistory,
                selectedTab = historyTab,
                onSelectTab = onHistoryTabChange,
                onToast = onToast,
                modifier = Modifier.fillMaxSize(),
            )
            return
        }

        SettingsPage.ADVANCED -> {
            AdvancedSettingsSubpage(
                context = context,
                status = status,
                relayUrls = relayUrls,
                overlays = overlays,
                onOpenRelayDialog = { initial ->
                    overlays.openRelay(initial) { next ->
                        relayUrls = next
                        settings.relayUrls = next
                        onToast("中继地址已保存，重启后生效")
                    }
                },
                onToast = onToast,
            )
            return
        }

        SettingsPage.MAIN -> Unit
    }

    val recvCount = remember(transferHistory) { transferHistory.count { it.direction == "receive" } }
    val sentCount = remember(transferHistory) { transferHistory.count { it.direction == "send" } }

    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // 顶部独立卡片：传输记录
        AirLoomListRow(
            modifier = Modifier
                .fillMaxWidth()
                .airCard(
                    shape = RowShape,
                    elevation = 2.dp,
                    color = AirCard,
                    outline = AirHairline,
                ),
            title = "传输记录",
            subtitle = "查看与打开收发文件",
            titleSize = 14.5.sp,
            titleWeight = FontWeight.SemiBold,
            verticalPadding = 15.dp,
            minHeight = 64.dp,
            onClick = {
                onHistoryTabChange("receive")
                onNavigatePage(SettingsPage.HISTORY)
            },
            trailing = {
                Text(
                    "已接收 $recvCount · 已发送 $sentCount",
                    color = Muted,
                    fontSize = 11.5.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                )
                Spacer(Modifier.width(4.dp))
                Icon(
                    Icons.Filled.ChevronRight,
                    contentDescription = null,
                    tint = Faint,
                    modifier = Modifier.size(18.dp),
                )
            },
        )

        // 第一组：常用同步与文件
        SectionCard(
            title = "常用同步与文件",
            modifier = Modifier.settingsOverlayCardAnchor(
                overlays,
                SettingsOverlayKind.WHITELIST,
                SettingsOverlayKind.BLUETOOTH_LIMIT,
                SettingsOverlayKind.DOWNLOAD_DIRECTORY,
            ),
        ) {
            SettingSwitchRow(
                title = "自动同步剪贴板",
                subtitle = "电脑复制自动到手机；手机复制后可用选中菜单或快捷设置磁贴发送，回到前台也会自动同步",
                checked = clipboardEnabled,
            ) {
                clipboardEnabled = it
                settings.clipboardEnabled = it
            }

            AirLoomListRow(
                title = "同步剪贴板磁贴",
                subtitle = "下拉控制中心 → 编辑 → 添加「同步剪贴板」",
                titleSize = 13.5.sp,
                subtitleSize = 11.sp,
                subtitleColor = Muted,
                verticalPadding = 9.dp,
                minHeight = 54.dp,
                // Always clickable: even with the tick shown, a system that dropped
                // the tile without a callback must still allow re-adding it.
                onClick = { requestAddClipboardTile(context, onToast) },
                trailing = {
                    if (clipboardTileAdded) {
                        Text(
                            "✓",
                            color = ReadyTone,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    } else {
                        Text(
                            "去添加",
                            color = AirBlue,
                            fontSize = 12.5.sp,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                },
            )

            SettingSwitchRow("通知转发", "将白名单应用通知同步到电脑", notificationForward) {
                notificationForward = it
                settings.notificationForward = it
            }

            SettingOverlayAnchorRow(
                kind = SettingsOverlayKind.WHITELIST,
                value = settingsWhitelistRowValue(whitelist.size),
                modifier = Modifier.settingsOverlayMotion(
                    overlays,
                    SettingsOverlayKind.WHITELIST,
                    SettingsRowSlot.MIDDLE,
                ),
                onClick = {
                    overlays.openWhitelist(whitelist) { saved ->
                        whitelist = saved
                        settings.notifyWhitelist = saved
                    }
                },
            )

            SettingOverlayAnchorRow(
                kind = SettingsOverlayKind.BLUETOOTH_LIMIT,
                value = settingsBluetoothRowValue(btLimitMb),
                modifier = Modifier.settingsOverlayMotion(
                    overlays,
                    SettingsOverlayKind.BLUETOOTH_LIMIT,
                    SettingsRowSlot.MIDDLE,
                ),
                onClick = {
                    overlays.openBluetoothLimit(btLimitMb) { chosen ->
                        btLimitMb = chosen
                        CoreHolder.setBluetoothLimitMb(chosen)
                    }
                },
            )

            SettingOverlayAnchorRow(
                kind = SettingsOverlayKind.DOWNLOAD_DIRECTORY,
                value = settingsDownloadRowValue(downloadRoot),
                modifier = Modifier.settingsOverlayMotion(
                    overlays,
                    SettingsOverlayKind.DOWNLOAD_DIRECTORY,
                    SettingsRowSlot.MIDDLE,
                ),
                onClick = {
                    overlays.openDownloadDirectory(downloadRoot) { chosen ->
                        downloadRoot = chosen
                        settings.downloadRoot = chosen
                        onToast("默认下载目录已保存，重启后生效")
                    }
                },
            )

            SettingSwitchRow("保存后刷新系统相册", "从电脑保存的图片立即出现在相册", galleryRefresh) {
                galleryRefresh = it
                settings.galleryRefresh = it
            }
        }

        // 系统权限：排在「常用同步与文件」之后
        PermissionsCard(context, onToast)

        // 第二组：设备与高级
        SectionCard(
            title = "设备与高级",
            modifier = Modifier.settingsOverlayCardAnchor(
                overlays,
                SettingsOverlayKind.DEVICE_NAME,
            ),
        ) {
            if (trusted.isEmpty()) {
                Text(
                    "还没有配对的电脑",
                    color = Faint,
                    fontSize = 12.sp,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 12.dp),
                )
            } else {
                trusted.forEach { peer ->
                    AirLoomListRow(
                        title = peer.deviceName,
                        subtitle = "已配对电脑",
                        titleSize = 13.5.sp,
                        titleWeight = FontWeight.Medium,
                        titleMaxLines = 2,
                        titleOverflow = TextOverflow.Ellipsis,
                        subtitleSize = 11.sp,
                        subtitleColor = Muted,
                        verticalPadding = 10.dp,
                        trailing = {
                            Box(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(RemoveToneSurface)
                                    .clickable(
                                        interactionSource = remember { MutableInteractionSource() },
                                        indication = null,
                                    ) { pendingForgetPeer = peer }
                                    .padding(horizontal = 12.dp, vertical = 6.dp),
                            ) {
                                Text(
                                    "移除",
                                    color = RemoveTone,
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }
                        },
                    )
                }
            }

            SettingOverlayAnchorRow(
                kind = SettingsOverlayKind.DEVICE_NAME,
                value = deviceName,
                modifier = Modifier.settingsOverlayMotion(
                    overlays,
                    SettingsOverlayKind.DEVICE_NAME,
                    SettingsRowSlot.MIDDLE,
                ),
                onClick = {
                    overlays.openDeviceName(deviceName) { next ->
                        settings.deviceName = next
                        deviceName = settings.deviceName
                        scope.launch {
                            runCatchingCancellable { CoreHolder.renameDevice(deviceName) }
                                .onSuccess { onToast("设备名称已更新") }
                                .onFailure { onToast(CoreHolder.exceptionMessage(it)) }
                        }
                    }
                },
            )

            SettingChevronRow(
                title = "高级设置",
                value = "中继 · 保活",
                onClick = { onNavigatePage(SettingsPage.ADVANCED) },
            )
        }

        // 页脚版本号
        Box(
            Modifier
                .fillMaxWidth()
                .padding(vertical = 6.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                "轻络 ${BuildConfig.VERSION_NAME}",
                color = Faint,
                fontSize = 11.sp,
            )
        }
    }

    pendingForgetPeer?.let { peer ->
        AirLoomDialog(
            onDismissRequest = { pendingForgetPeer = null },
            title = "删除配对设备？",
            confirmText = "确认删除",
            onConfirm = {
                // AirLoomDialog invokes onConfirm only after its collapse animation finishes,
                // so the pending peer is cleared here rather than inside the button callback.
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
        ) {
            Text(
                "将移除「${peer.deviceName}」，删除后需要重新扫码或配对才能连接此设备。",
                color = Muted,
                fontSize = 13.sp,
                lineHeight = 19.sp,
            )
        }
    }

}

@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
internal fun TransferHistoryPanel(
    items: List<TransferHistoryItem>,
    selectedTab: String,
    onSelectTab: (String) -> Unit,
    onToast: (String) -> Unit,
    modifier: Modifier = Modifier.fillMaxSize(),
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
        modifier = modifier,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                Modifier
                    .weight(1f)
                    .airCard(shape = PillShape, elevation = 2.dp, color = Color(0xFFF3F6FA))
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
                Spacer(Modifier.width(4.dp))
                Text(
                    "清空记录",
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    color = Muted,
                    modifier = Modifier
                        .clip(RoundedCornerShape(10.dp))
                        .clickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null,
                        ) { showClearConfirm = true }
                        .padding(start = 10.dp, top = 8.dp, bottom = 8.dp),
                )
            }
        }

        if (shown.isEmpty()) {
            Box(
                Modifier
                    .fillMaxWidth()
                    .airCard(shape = RoundedCornerShape(18.dp), elevation = 2.dp)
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
            LazyColumn(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
                verticalArrangement = Arrangement.spacedBy(10.dp),
                contentPadding = PaddingValues(bottom = 24.dp),
            ) {
                items(shown, key = { it.id }) { item ->
                    Box(
                        Modifier
                            .fillMaxWidth()
                            .animateItem(
                                fadeInSpec = tween(durationMillis = 180),
                                placementSpec = spring(
                                    dampingRatio = androidx.compose.animation.core.Spring.DampingRatioLowBouncy,
                                    stiffness = androidx.compose.animation.core.Spring.StiffnessMediumLow,
                                ),
                                fadeOutSpec = tween(durationMillis = 180),
                            ),
                    ) {
                        val isReceive = item.direction == "receive"
                        val hasLocalPath = !item.path.isNullOrBlank()
                        val openClick: (() -> Unit)? = if (isReceive || hasLocalPath) {
                            {
                                FullscreenPreviewController.show(
                                    FullscreenPreview.LocalFile(
                                        item = item,
                                        onToast = onToast,
                                    ),
                                )
                            }
                        } else {
                            null
                        }
                        HistorySwipeRow(
                            itemId = item.id,
                            onDelete = {
                                CoreHolder.removeTransferHistory(item.id)
                                onToast("已删除该条记录，本地文件不受影响")
                            },
                        ) {
                            HistoryCardRow(
                                item = item,
                                isReceive = isReceive,
                                onClick = openClick,
                            )
                        }
                    }
                }
            }
        }
    }

    if (showClearConfirm) {
        AirLoomDialog(
            onDismissRequest = { showClearConfirm = false },
            title = "清空传输记录？",
            confirmText = "确认清空",
            onConfirm = {
                // Runs after AirLoomDialog's collapse animation; the dialog stays mounted until then.
                showClearConfirm = false
                CoreHolder.clearTransferHistory()
                onToast("已清空传输记录")
            },
        ) {
            Text(
                "将清空本机上的全部文件传输记录，不会删除已保存的文件。",
                color = Muted,
                fontSize = 13.sp,
                lineHeight = 19.sp,
            )
        }
    }
}

@Composable
private fun HistorySwipeRow(
    itemId: String,
    onDelete: () -> Unit,
    content: @Composable () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val flingThreshold = with(density) { 320.dp.toPx() }
    val minFlingTravel = with(density) { 8.dp.toPx() }
    val tracker = remember(itemId) { VelocityTracker() }
    var width by remember(itemId) { mutableFloatStateOf(1f) }
    var dragX by remember(itemId) { mutableFloatStateOf(0f) }
    var deleting by remember(itemId) { mutableStateOf(false) }

    Box(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RowShape)
            .onSizeChanged { width = it.width.toFloat().coerceAtLeast(1f) },
    ) {
        Box(
            modifier = Modifier
                .matchParentSize()
                .background(Color(0xFFFBE4E2)),
            contentAlignment = if (dragX >= 0f) Alignment.CenterStart else Alignment.CenterEnd,
        ) {
            if (abs(dragX) > 4f) {
                Icon(
                    Icons.Filled.Delete,
                    contentDescription = "删除记录",
                    tint = AirDanger,
                    modifier = Modifier
                        .padding(horizontal = 20.dp)
                        .size(20.dp),
                )
            }
        }
        Box(
            modifier = Modifier
                .graphicsLayer {
                    translationX = dragX
                    val fraction = (abs(dragX) / width).coerceIn(0f, 1f)
                    alpha = 1f - fraction * 0.12f
                }
                .pointerInput(itemId, width) {
                    detectHorizontalDragGestures(
                        onDragStart = { offset ->
                            if (!deleting) {
                                tracker.resetTracking()
                                tracker.addPosition(SystemClock.uptimeMillis(), offset)
                            }
                        },
                        onHorizontalDrag = { change, amount ->
                            if (!deleting) {
                                change.consume()
                                tracker.addPosition(change.uptimeMillis, change.position)
                                dragX = (dragX + amount).coerceIn(-width, width)
                            }
                        },
                        onDragEnd = {
                            if (!deleting) {
                                val velocityX = runCatching { tracker.calculateVelocity().x }.getOrDefault(0f)
                                val distanceDelete = abs(dragX) >= width * 0.35f
                                val flingDelete = abs(velocityX) >= flingThreshold &&
                                    abs(dragX) >= minFlingTravel
                                if (distanceDelete || flingDelete) {
                                    deleting = true
                                    val direction = if (dragX < 0f) -1f else 1f
                                    scope.launch {
                                        val animation = Animatable(dragX)
                                        animation.animateTo(
                                            direction * (width + 32f),
                                            tween(160, easing = FastOutSlowInEasing),
                                        ) {
                                            dragX = value
                                        }
                                        onDelete()
                                    }
                                } else {
                                    scope.launch {
                                        val animation = Animatable(dragX)
                                        animation.animateTo(0f, spring(dampingRatio = 0.7f, stiffness = 380f)) {
                                            dragX = value
                                        }
                                    }
                                }
                            }
                        },
                        onDragCancel = {
                            if (!deleting) {
                                scope.launch {
                                    val animation = Animatable(dragX)
                                    animation.animateTo(0f, spring(dampingRatio = 0.7f, stiffness = 380f)) {
                                        dragX = value
                                    }
                                }
                            }
                        },
                    )
                },
        ) {
            content()
        }
    }
}

@Composable
private fun HistoryCardRow(
    item: TransferHistoryItem,
    isReceive: Boolean,
    onClick: (() -> Unit)?,
) {
    val interaction = remember { MutableInteractionSource() }
    val shape = RowShape
    // clip 由 airCard 在 clickable 之前完成，水波纹严格限制在圆角卡片内。
    val baseModifier = Modifier
        .fillMaxWidth()
        .airCard(shape = shape, elevation = 2.dp)
    val clickModifier = if (onClick != null) {
        Modifier.clickable(
            interactionSource = interaction,
            indication = ripple(color = Color(0x1A64748B)),
            onClick = onClick,
        )
    } else {
        Modifier
    }
    Row(
        modifier = baseModifier
            .then(clickModifier)
            .heightIn(min = 60.dp)
            .padding(horizontal = 16.dp, vertical = 12.dp),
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
                color = AirInk,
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
                Text(humanSize(item.sizeBytes), color = Muted, fontSize = 11.sp)
                Text("·", color = Faint, fontSize = 11.sp)
                Text(formatHistoryTime(item.ts), color = Muted, fontSize = 11.sp)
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
            if (!item.path.isNullOrBlank()) {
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
private fun AdvancedSettingsSubpage(
    context: Context,
    status: FfiStatus?,
    relayUrls: String,
    overlays: SettingsOverlayController,
    onOpenRelayDialog: (String) -> Unit,
    onToast: (String) -> Unit,
) {
    val lifecycleOwner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    var resumeTick by remember { mutableIntStateOf(0) }
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) resumeTick++
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
    var batteryOpt by remember {
        mutableStateOf(SettingsFirstFrameCache.permissions?.batteryOpt ?: false)
    }
    var keepAliveNotificationEnabled by remember { mutableStateOf(true) }
    LaunchedEffect(resumeTick) {
        batteryOpt = withContext(Dispatchers.IO) {
            runCatching {
                context.getSystemService(PowerManager::class.java)
                    ?.isIgnoringBatteryOptimizations(context.packageName) == true
            }.getOrDefault(false)
        }
        keepAliveNotificationEnabled = withContext(Dispatchers.IO) {
            runCatching {
                val manager = context.getSystemService(NotificationManager::class.java)
                if (manager == null) {
                    true
                } else {
                    val appEnabled = manager.areNotificationsEnabled()
                    val channel = manager.getNotificationChannel(TaskRemovalWatchService.CHANNEL_ID)
                    val channelEnabled = channel == null ||
                        channel.importance != NotificationManager.IMPORTANCE_NONE
                    appEnabled && channelEnabled
                }
            }.getOrDefault(true)
        }
    }

    Column(
        Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        SectionCard("保活与权限") {
            val keepAliveClick: () -> Unit = {
                if (!SystemSettingsNavigator.openAppDetails(context)) {
                    onToast("请在系统设置中为轻络开启自启动和后台运行")
                }
            }
            AirLoomListRow(
                title = "后台保活设置",
                subtitle = "前往应用信息开启「自启动」与「无限制省电 / 允许后台运行」",
                titleSize = 13.5.sp,
                subtitleSize = 11.sp,
                subtitleColor = Muted,
                onClick = keepAliveClick,
                verticalPadding = 11.dp,
                trailing = {
                    Text(
                        if (batteryOpt) "✓ 已开启" else "去设置",
                        color = if (batteryOpt) ReadyTone else AirBlue,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                },
            )
            val keepAliveNotifyClick: () -> Unit = {
                runCatching { TaskRemovalWatchService.ensureChannel(context) }
                if (!SystemSettingsNavigator.openChannelNotificationSettings(
                        context,
                        TaskRemovalWatchService.CHANNEL_ID,
                    )
                ) {
                    onToast("请在系统设置中管理轻络的后台运行通知")
                }
            }
            AirLoomListRow(
                title = "后台运行通知",
                subtitle = "用于保持划掉后台卡片后不断连，关闭后仅隐藏通知，不影响后台保活",
                titleSize = 13.5.sp,
                subtitleSize = 11.sp,
                subtitleColor = Muted,
                onClick = keepAliveNotifyClick,
                verticalPadding = 11.dp,
                trailing = {
                    Text(
                        if (keepAliveNotificationEnabled) "✓ 已开启" else "已关闭",
                        color = if (keepAliveNotificationEnabled) ReadyTone else Muted,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                },
            )
        }

        SectionCard(
            title = "网络与设备信息",
            modifier = Modifier.settingsOverlayCardAnchor(
                overlays,
                SettingsOverlayKind.RELAY_URL,
            ),
        ) {
            SettingOverlayAnchorRow(
                kind = SettingsOverlayKind.RELAY_URL,
                value = settingsRelayRowValue(relayUrls),
                modifier = Modifier.settingsOverlayMotion(
                    overlays,
                    SettingsOverlayKind.RELAY_URL,
                    SettingsRowSlot.TOP,
                ),
                onClick = { onOpenRelayDialog(relayUrls) },
            )
            val localId = status?.localId.orEmpty()
            val canCopyId = localId.isNotBlank()
            val copyNodeId: () -> Unit = {
                if (canCopyId) {
                    scope.launch {
                        when (val result = ClipboardBridge.copyLocalText(context, localId)) {
                            ClipboardBridge.LocalCopyResult.Success -> onToast("节点 ID 已复制")
                            is ClipboardBridge.LocalCopyResult.Failure -> onToast(result.message)
                        }
                    }
                }
            }
            AirLoomListRow(
                title = "本机节点 ID",
                titleSize = 13.5.sp,
                onClick = if (canCopyId) copyNodeId else null,
                verticalPadding = 10.dp,
                trailing = {
                    Text(
                        if (canCopyId) localId.take(16) + "…" else "初始化中…",
                        color = Muted,
                        fontSize = 12.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.widthIn(max = 132.dp),
                    )
                    if (canCopyId) {
                        Spacer(Modifier.width(8.dp))
                        Text(
                            "复制",
                            color = AirBlue,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(AirBlueSoft)
                                .clickable(
                                    interactionSource = remember { MutableInteractionSource() },
                                    indication = null,
                                    onClick = copyNodeId,
                                )
                                .padding(horizontal = 9.dp, vertical = 5.dp),
                        )
                    }
                },
            )
        }
    }
}

@Composable
internal fun SettingChevronRow(
    title: String,
    value: String,
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)?,
) {
    AirLoomListRow(
        modifier = modifier,
        title = title,
        titleSize = 13.5.sp,
        onClick = onClick,
        verticalPadding = 10.dp,
        minHeight = 50.dp,
        trailing = {
            Text(
                value,
                color = Muted,
                fontSize = 12.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.widthIn(max = 164.dp),
            )
            Spacer(Modifier.width(4.dp))
            Icon(
                Icons.Filled.ChevronRight,
                contentDescription = null,
                tint = Faint,
                modifier = Modifier.size(18.dp),
            )
        },
    )
}

/**
 * One presentation for the real settings row that anchors an overlay. The live
 * page keeps showing the current value; the overlay is a single white surface
 * with the dialog content only, so there is no row copy to synchronize.
 */
@Composable
internal fun SettingOverlayAnchorRow(
    kind: SettingsOverlayKind,
    value: String,
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)?,
) {
    SettingChevronRow(
        title = kind.rowTitle,
        value = value,
        modifier = modifier,
        onClick = onClick,
    )
}

private fun requestAddClipboardTile(context: Context, onToast: (String) -> Unit) {
    val guide = "请下拉控制中心 → 编辑 → 添加「同步剪贴板」"
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        onToast(guide)
        return
    }
    val statusBar = context.getSystemService(android.app.StatusBarManager::class.java)
    if (statusBar == null) {
        onToast(guide)
        return
    }
    val requestSent = runCatching {
        statusBar.requestAddTileService(
            ComponentName(context, ClipboardTileService::class.java),
            context.getString(R.string.clipboard_tile_label),
            android.graphics.drawable.Icon.createWithResource(context, R.drawable.ic_tile_clipboard),
            ContextCompat.getMainExecutor(context),
        ) { result ->
            when (result) {
                android.app.StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ADDED -> {
                    ClipboardTileState.setAdded(context, true)
                    onToast("「同步剪贴板」已添加到控制中心")
                }
                android.app.StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ALREADY_ADDED -> {
                    ClipboardTileState.setAdded(context, true)
                    onToast("「同步剪贴板」已在控制中心")
                }
                else -> onToast(guide)
            }
        }
    }.isSuccess
    if (!requestSent) onToast(guide)
}

@Composable
private fun PermissionsCard(context: Context, onToast: (String) -> Unit) {
    val lifecycleOwner = LocalLifecycleOwner.current
    var resumeTick by remember { mutableIntStateOf(0) }
    var perms by remember {
        mutableStateOf(SettingsFirstFrameCache.permissions ?: PermissionSnapshot())
    }
    var storagePermanentlyDenied by remember { mutableStateOf(false) }
    var cameraPermanentlyDenied by remember { mutableStateOf(false) }
    var bluetoothPermanentlyDenied by remember { mutableStateOf(false) }
    var nearbyPermanentlyDenied by remember { mutableStateOf(false) }
    val activity = context.findActivity()
    fun isPermanentlyDenied(permission: String): Boolean =
        activity != null && !ActivityCompat.shouldShowRequestPermissionRationale(activity, permission)

    val storageLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (!granted) {
            val permanent = isPermanentlyDenied(Manifest.permission.WRITE_EXTERNAL_STORAGE)
            storagePermanentlyDenied = permanent
            onToast(if (permanent) "请在应用信息中授予文件权限" else "未授予文件权限")
            if (permanent) SystemSettingsNavigator.openAppDetails(context)
        }
        resumeTick++
    }
    val cameraLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (!granted) {
            val permanent = isPermanentlyDenied(Manifest.permission.CAMERA)
            cameraPermanentlyDenied = permanent
            onToast(if (permanent) "请在应用信息中授予相机权限" else "未授予相机权限")
            if (permanent) SystemSettingsNavigator.openAppDetails(context)
        }
        resumeTick++
    }
    val btLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { result ->
        val denied = result.filterValues { granted -> !granted }.keys
        if (denied.isNotEmpty()) {
            val permanent = denied.any { isPermanentlyDenied(it) }
            bluetoothPermanentlyDenied = permanent
            onToast(if (permanent) "请在应用信息中授予蓝牙与附近设备权限" else "未授予蓝牙与附近设备权限")
            if (permanent) SystemSettingsNavigator.openAppDetails(context)
        }
        resumeTick++
    }
    val nearbyLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { result ->
        val denied = result.filterValues { granted -> !granted }.keys
        if (denied.isNotEmpty()) {
            val permanent = denied.any { isPermanentlyDenied(it) }
            nearbyPermanentlyDenied = permanent
            val name = if (Manifest.permission.ACCESS_FINE_LOCATION in denied) "精确位置" else "附近设备"
            onToast(
                if (permanent) {
                    "请在应用信息中授予精确位置与附近设备权限"
                } else {
                    "未授予${name}权限，Wi-Fi Direct 可能无法启动"
                },
            )
            if (permanent) SystemSettingsNavigator.openAppDetails(context)
        }
        resumeTick++
    }
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) resumeTick++
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
    LaunchedEffect(resumeTick) {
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
            val ble = BluetoothNearby.requiredPermissions().all { permission ->
                ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED
            }
            val nearbyWifi = NearbyLink.hasWifiDirectRuntimePermissions(context)
            val batteryOpt = runCatching {
                context.getSystemService(PowerManager::class.java)
                    ?.isIgnoringBatteryOptimizations(context.packageName) == true
            }.getOrDefault(false)
            PermissionSnapshot(listener, allFiles, camera, ble, nearbyWifi, batteryOpt)
        }
        SettingsFirstFrameCache.permissions = refreshed
        perms = refreshed
        if (refreshed.allFiles) storagePermanentlyDenied = false
        if (refreshed.camera) cameraPermanentlyDenied = false
        if (refreshed.ble) bluetoothPermanentlyDenied = false
        if (refreshed.nearbyWifi) nearbyPermanentlyDenied = false
    }

    SectionCard("系统权限") {
        PermissionRow("通知使用权（转发必需）", granted = perms.listener) {
            if (!SystemSettingsNavigator.openNotificationListenerSettings(context)) {
                onToast("请在系统设置中授予通知使用权")
            }
        }
        PermissionRow("所有文件访问（电脑互访）", granted = perms.allFiles) {
            when {
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.R -> {
                    if (!SystemSettingsNavigator.openAllFilesAccess(context)) {
                        onToast("请在系统设置中授予所有文件访问")
                    }
                }
                perms.allFiles -> {
                    if (!SystemSettingsNavigator.openAppDetails(context)) {
                        onToast("请在应用信息中授予文件权限")
                    }
                }
                storagePermanentlyDenied -> {
                    if (!SystemSettingsNavigator.openAppDetails(context)) {
                        onToast("请在应用信息中授予文件权限")
                    }
                }
                else -> storageLauncher.launch(Manifest.permission.WRITE_EXTERNAL_STORAGE)
            }
        }
        PermissionRow("相机（扫码配对）", granted = perms.camera) {
            when {
                perms.camera || cameraPermanentlyDenied -> {
                    if (!SystemSettingsNavigator.openAppDetails(context)) {
                        onToast("请在应用信息中授予相机权限")
                    }
                }
                else -> cameraLauncher.launch(Manifest.permission.CAMERA)
            }
        }
        PermissionRow("蓝牙近场（发现与连接）", granted = perms.ble) {
            when {
                perms.ble -> {
                    if (!SystemSettingsNavigator.openBluetoothSettings(context)) {
                        onToast("请在系统设置中查看蓝牙状态")
                    }
                }
                bluetoothPermanentlyDenied -> {
                    if (!SystemSettingsNavigator.openAppDetails(context)) {
                        onToast("请在应用信息中授予蓝牙权限")
                    }
                }
                else -> btLauncher.launch(BluetoothNearby.requiredPermissions())
            }
        }
        PermissionRow("附近设备（按需 Wi-Fi Direct）", granted = perms.nearbyWifi) {
            when {
                perms.nearbyWifi -> {
                    if (!SystemSettingsNavigator.openWifiSettings(context)) {
                        onToast("请在系统设置中查看 Wi-Fi 连接")
                    }
                }
                nearbyPermanentlyDenied -> {
                    if (!SystemSettingsNavigator.openAppDetails(context)) {
                        onToast("请在应用信息中授予精确位置与附近设备权限")
                    }
                }
                else -> nearbyLauncher.launch(NearbyLink.wifiDirectRuntimePermissions().toTypedArray())
            }
        }
    }
}

@Composable
private fun PermissionRow(title: String, granted: Boolean, onClick: () -> Unit) {
    AirLoomListRow(
        title = title,
        titleSize = 13.sp,
        onClick = onClick,
        verticalPadding = 12.dp,
        minHeight = 48.dp,
        trailing = {
            Text(
                if (granted) "✓ 已开启" else "去设置",
                color = if (granted) ReadyTone else AirBlue,
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
            )
        },
    )
}

@Composable
private fun SectionCard(
    title: String,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    Column(
        Modifier
            .fillMaxWidth()
            .then(modifier)
            .airCard(
                shape = RoundedCornerShape(20.dp),
                elevation = 2.dp,
                color = AirCard,
                outline = AirHairline,
            )
            .padding(vertical = 6.dp),
    ) {
        AirLoomSectionHeader(title)
        content()
    }
}

@Composable
private fun SettingSwitchRow(title: String, subtitle: String, checked: Boolean, onChange: (Boolean) -> Unit) {
    AirLoomListRow(
        title = title,
        subtitle = subtitle,
        titleSize = 13.5.sp,
        subtitleSize = 11.sp,
        subtitleColor = Muted,
        onClick = { onChange(!checked) },
        verticalPadding = 9.dp,
        minHeight = 54.dp,
        trailing = {
            AirLoomPhysicalSwitch(checked = checked, onCheckedChange = onChange)
        },
    )
}

@Composable
internal fun DownloadDirectoryOverlay(
    controller: SettingsOverlayController,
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

    var closing by remember { mutableStateOf(false) }
    var pendingAction by remember { mutableStateOf<(() -> Unit)?>(null) }
    fun closePanel(action: () -> Unit) {
        if (!closing) {
            pendingAction = action
            closing = true
        }
    }

    SettingsOverlayFrame(
        controller = controller,
        kind = SettingsOverlayKind.DOWNLOAD_DIRECTORY,
        closing = closing,
        onExitFinished = {
            val action = pendingAction
            pendingAction = null
            action?.invoke()
        },
        onBack = { closePanel(onDismiss) },
        onScrimClick = { closePanel(onDismiss) },
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .padding(18.dp),
        ) {
            Text(
                "选择默认下载目录",
                color = Ink,
                fontSize = 17.sp,
                fontWeight = FontWeight.SemiBold,
            )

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
                    AirLoomDialogTextField(
                        value = newFolderName,
                        onValueChange = { newFolderName = it },
                        placeholder = "输入子目录名称",
                        singleLine = true,
                        modifier = Modifier.weight(1f),
                    )
                    AirLoomCompactPrimaryButton(
                        text = "创建",
                        onClick = {
                            val cleaned = newFolderName.trim().replace('/', '_').replace('\\', '_')
                            if (cleaned.isEmpty()) {
                                folderError = "请输入目录名"
                            } else {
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
                            }
                        },
                    )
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
                            Text(
                                "去授予「所有文件访问」权限",
                                color = AirBlue,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(8.dp))
                                    .clickable(
                                        interactionSource = remember { MutableInteractionSource() },
                                        indication = null,
                                    ) {
                                        SystemSettingsNavigator.openAllFilesAccess(context)
                                    }
                                    .padding(horizontal = 8.dp, vertical = 6.dp),
                            )
                        }
                    }
                } else {
                    LazyColumn(
                        Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(vertical = 6.dp),
                    ) {
                        items(subDirs, key = { it.absolutePath }) { dir ->
                            AirLoomListRow(
                                title = dir.name,
                                titleSize = 13.sp,
                                titleMaxLines = 1,
                                titleOverflow = TextOverflow.Ellipsis,
                                onClick = { currentDir = dir },
                                verticalPadding = 10.dp,
                                minHeight = 44.dp,
                                leading = {
                                    Icon(
                                        Icons.Filled.Folder,
                                        contentDescription = null,
                                        tint = AirBlue,
                                        modifier = Modifier.size(18.dp),
                                    )
                                },
                            )
                        }
                    }
                }
            }

            Spacer(Modifier.height(14.dp))
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                AirLoomPanelSecondaryButton(
                    text = "取消",
                    modifier = Modifier
                        .weight(1f)
                        .height(44.dp),
                    onClick = { closePanel(onDismiss) },
                )
                AirLoomPanelPrimaryButton(
                    text = "选择当前目录",
                    modifier = Modifier
                        .weight(1.4f)
                        .height(44.dp),
                    onClick = {
                        if (!closing) {
                            val selectedPath = currentDir.absolutePath
                            // onSelect runs after the light collapse animation finishes.
                            closePanel {
                                runCatching { if (!currentDir.exists()) currentDir.mkdirs() }
                                onSelect(selectedPath)
                            }
                        }
                    },
                )
            }
        }
    }
}

@Composable
internal fun AirLoomPanelPrimaryButton(
    text: String,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    Box(
        modifier = modifier
            .clip(RoundedCornerShape(12.dp))
            .background(if (enabled) AirBlue else AirBlue.copy(alpha = 0.38f), RoundedCornerShape(12.dp))
            .clickable(
                enabled = enabled,
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick,
            ),
        contentAlignment = Alignment.Center,
    ) {
        Text(text, color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
    }
}

@Composable
internal fun AirLoomPanelSecondaryButton(
    text: String,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    Box(
        modifier = modifier
            .clip(RoundedCornerShape(12.dp))
            .background(Color(0xFFF1F4F8), RoundedCornerShape(12.dp))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick,
            ),
        contentAlignment = Alignment.Center,
    ) {
        Text(text, color = AirSub, fontSize = 14.sp, fontWeight = FontWeight.Medium)
    }
}

@Composable
private fun AirLoomCompactPrimaryButton(
    text: String,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    Box(
        modifier = modifier
            .height(42.dp)
            .clip(RoundedCornerShape(12.dp))
            .background(AirBlue, RoundedCornerShape(12.dp))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick,
            )
            .padding(horizontal = 14.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(text, color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
    }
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
internal class WhitelistSelectionState(initial: Set<String>) {
    private val checked = mutableStateMapOf<String, Boolean>().apply {
        initial.forEach { put(it, true) }
    }
    private val countState = derivedStateOf { checked.count { it.value } }
    val count: Int get() = countState.value

    fun isChecked(pkg: String): Boolean = checked[pkg] ?: false

    fun toggle(pkg: String) {
        checked[pkg] = !(checked[pkg] ?: false)
    }

    /** Applies a bulk select / deselect to the currently filtered packages only. */
    fun setChecked(pkgs: Collection<String>, checkedNow: Boolean) {
        pkgs.forEach { pkg -> checked[pkg] = checkedNow }
    }

    fun snapshot(): Set<String> = checked.filterValues { it }.keys.toSet()
}

@Composable
internal fun WhitelistAppRow(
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

    AirLoomListRow(
        title = app.label,
        subtitle = app.pkg,
        titleSize = 13.5.sp,
        titleWeight = FontWeight.Medium,
        titleMaxLines = 1,
        titleOverflow = TextOverflow.Ellipsis,
        subtitleSize = 10.sp,
        subtitleColor = Faint,
        subtitleMaxLines = 1,
        subtitleOverflow = TextOverflow.Ellipsis,
        onClick = { selection.toggle(app.pkg) },
        verticalPadding = 0.dp,
        minHeight = 58.dp,
        leading = {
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
        },
    )
}

@Composable
internal fun AlphabetIndex(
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
