package com.airloom.app.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.airloom.app.sync.BluetoothNearby
import com.airloom.app.sync.CoreHolder
import com.airloom.app.ui.components.AirLoomDialog
import com.airloom.app.ui.components.AirLoomFluidSettingsHost
import uniffi.airloom_core.FfiTransfer
import uniffi.airloom_core.FfiTransferAction
import com.airloom.app.ui.theme.AirCanvas
import com.airloom.app.ui.theme.AirFaint
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.airCard
import com.airloom.app.util.runCatchingCancellable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.withContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** Single-column shell: home feed with the fluid settings surface over it. */
@Composable
fun AirLoomRoot() {
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    var showPairing by rememberSaveable { mutableStateOf(false) }
    var settingsOpen by rememberSaveable { mutableStateOf(false) }
    val settingsOverlays = remember { SettingsOverlayController() }
    var settingsPageName by rememberSaveable { mutableStateOf(SettingsPage.MAIN.name) }
    var historyTab by rememberSaveable { mutableStateOf("receive") }
    var settingsAnchorBounds by remember { mutableStateOf(Rect.Zero) }
    var settingsAnchorCoords by remember { mutableStateOf<LayoutCoordinates?>(null) }
    var reconnecting by remember { mutableStateOf(false) }
    var reconnectFailed by remember { mutableStateOf(false) }
    var failClearJob by remember { mutableStateOf<Job?>(null) }
    val fileManager = remember { FileManagerHostController() }
    var historyOverlay by remember { mutableStateOf<HistoryOverlayState?>(null) }
    var transferPillBounds by remember { mutableStateOf(Rect.Zero) }
    var pendingCancelTransfer by remember { mutableStateOf<FfiTransfer?>(null) }
    var transferDetailId by remember { mutableStateOf<String?>(null) }

    // One combined snapshot feeds the status capsule and transfer card.
    val uiState by CoreHolder.uiState.collectAsState()
    val trustedPeerName by CoreHolder.trustedPeerName.collectAsState()
    val feed by CoreHolder.feed.collectAsState()
    val error by CoreHolder.error.collectAsState()

    LaunchedEffect(Unit) {
        runCatchingCancellable { CoreHolder.ensureClient() }
        withContext(Dispatchers.IO) { CoreHolder.refreshStatus() }
    }
    LaunchedEffect(uiState.status?.peer?.online) {
        if (uiState.status?.peer?.online == true) {
            failClearJob?.cancel()
            reconnectFailed = false
        }
    }
    LaunchedEffect(error) {
        error?.let { snackbar.showSnackbar(it) }
    }
    LaunchedEffect(settingsOpen) {
        if (!settingsOpen) settingsOverlays.clear()
    }

    val performReconnect: () -> Unit = {
        if (!reconnecting) {
            scope.launch {
                failClearJob?.cancel()
                reconnectFailed = false
                reconnecting = true
                try {
                    val btJob = launch(Dispatchers.IO) {
                        BluetoothNearby.reconnectNow()
                    }
                    val irohJob = launch(Dispatchers.IO) {
                        runCatchingCancellable { CoreHolder.manualReconnect() }
                    }
                    val connected = withTimeoutOrNull(8_000L) {
                        if (CoreHolder.status.value?.peer?.online == true || BluetoothNearby.isConnected()) {
                            // 已通过远程或其他通道在线时，最多再等 3 秒让蓝牙加入。
                            withTimeoutOrNull(3_000L) {
                                BluetoothNearby.state.first { it == BluetoothNearby.State.CONNECTED }
                            }
                            true
                        } else {
                            combine(CoreHolder.status, BluetoothNearby.state) { s, bt ->
                                s?.peer?.online == true || bt == BluetoothNearby.State.CONNECTED
                            }.first { it }
                        }
                    } == true || CoreHolder.status.value?.peer?.online == true || BluetoothNearby.isConnected()
                    btJob.cancel()
                    irohJob.cancel()
                    if (!connected) {
                        reconnectFailed = true
                        failClearJob = scope.launch {
                            delay(3_000L)
                            reconnectFailed = false
                        }
                    }
                } finally {
                    reconnecting = false
                }
            }
        }
    }

    Box(
        Modifier
            .fillMaxSize()
            .onGloballyPositioned { settingsOverlays.recordRootCoordinates(it) },
    ) {
    Scaffold(
        containerColor = AirCanvas,
    ) { padding ->
        Box(
            Modifier
                .fillMaxSize()
                .padding(padding)
                .consumeWindowInsets(padding),
        ) {
            val settingsPage = runCatching { SettingsPage.valueOf(settingsPageName) }
                .getOrDefault(SettingsPage.MAIN)
            AirLoomFluidSettingsHost(
                isOpen = settingsOpen,
                onClose = {
                    settingsOpen = false
                    settingsPageName = SettingsPage.MAIN.name
                },
                anchorBoundsInRoot = settingsAnchorBounds,
                anchorCoords = settingsAnchorCoords,
                settingsPage = settingsPage,
                settingsTitle = { page ->
                    when (page) {
                        SettingsPage.MAIN -> "设置"
                        SettingsPage.HISTORY -> "传输记录"
                        SettingsPage.ADVANCED -> "高级设置"
                    }
                },
                settingsPageLevel = { page ->
                    if (page == SettingsPage.MAIN) 0 else 1
                },
                pageScrollable = { page -> page != SettingsPage.HISTORY },
                onBackClick = {
                    if (settingsPage != SettingsPage.MAIN) {
                        settingsPageName = SettingsPage.MAIN.name
                    } else {
                        settingsOpen = false
                    }
                },
                backEnabled = settingsOpen && !settingsOverlays.isOpen,
                surfaceColor = AirCanvas,
                homeContent = { isSettingsAnimating ->
                    HomeScreen(
                        trustedPeerName = trustedPeerName,
                        feed = feed,
                        contentPadding = PaddingValues(0.dp),
                        fileManager = fileManager,
                        onOpenSettings = {
                            settingsPageName = SettingsPage.MAIN.name
                            settingsOpen = true
                        },
                        onSettingsBounds = { bounds ->
                            // Freeze anchor coordinates whenever the backdrop is scaled
                            // during open or close transitions so the target never drifts.
                            if (!settingsOpen && !isSettingsAnimating) {
                                settingsAnchorBounds = bounds
                            }
                        },
                        onSettingsCoords = { coords ->
                            if (!settingsOpen && !isSettingsAnimating) {
                                settingsAnchorCoords = coords
                            }
                        },
                        settingsButtonHidden = isSettingsAnimating,
                        onPair = { showPairing = true },
                        reconnecting = reconnecting,
                        reconnectFailed = reconnectFailed,
                        onReconnect = performReconnect,
                        onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
                    )
                },
                settingsContent = { page, _ ->
                    SettingsScreen(
                        status = uiState.status,
                        page = page,
                        onNavigatePage = { settingsPageName = it.name },
                        historyTab = historyTab,
                        onHistoryTabChange = { historyTab = it },
                        onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
                        overlays = settingsOverlays,
                    )
                },
            )
        }
    }
    SettingsOverlayHost(settingsOverlays)
    if (fileManager.open) {
        FileManagerOverlay(
            progress = fileManager.drawerProgress,
            online = uiState.status?.peer?.online == true,
            paired = (uiState.status?.trustedPeers ?: 0u) > 0u,
            channel = uiState.status?.channel,
            reconnecting = reconnecting,
            onReconnect = performReconnect,
            onPair = { showPairing = true },
            onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
            onPickUpload = { fileManager.onPickUpload() },
            confirmLarge = { action -> fileManager.confirmLarge(action) },
            onZeroTrafficDownload = { root, rel, name, reason, diagnostic, destRel ->
                fileManager.onZeroTrafficDownload(root, rel, name, reason, diagnostic, destRel)
            },
            onExitFinished = {
                fileManager.open = false
            },
        )
    }
    // 全局传输浮层：位于首页/文件页之上，传输记录覆盖层之下。
    val transferOverlayVisible = !settingsOpen &&
        historyOverlay?.let { !it.restoreUnderlying } != true &&
        uiState.transfers.isNotEmpty()
    AnimatedVisibility(
        visible = transferOverlayVisible,
        enter = fadeIn() + slideInVertically { it },
        exit = fadeOut() + slideOutVertically { it },
        modifier = Modifier
            .align(Alignment.BottomCenter)
            .fillMaxWidth()
            .navigationBarsPadding()
            .padding(horizontal = 16.dp, vertical = 12.dp),
    ) {
        TransferPill(
            transfers = uiState.transfers,
            link = uiState.link,
            modifier = Modifier.onGloballyPositioned { coords ->
                transferPillBounds = coords.boundsInRoot()
            },
            onAction = { transferId, action ->
                scope.launch {
                    runCatchingCancellable { CoreHolder.controlTransfer(transferId, action) }
                        .onFailure { snackbar.showSnackbar(CoreHolder.exceptionMessage(it)) }
                }
            },
            onRequestCancel = { pendingCancelTransfer = it },
            onDismiss = { CoreHolder.dismissTransfer(it) },
            onOpenHistory = { direction ->
                historyTab = if (direction == "send") "send" else "receive"
                historyOverlay = HistoryOverlayState(
                    id = System.nanoTime(),
                    anchorWindowRect = transferPillBounds,
                    direction = direction,
                )
            },
            onOpenDetail = { transfer -> transferDetailId = transfer.transferId },
        )
    }
    historyOverlay?.let { overlay ->
        androidx.compose.runtime.key(overlay.id) {
            HistoryMorphOverlay(
                anchorRootRect = overlay.anchorWindowRect,
                selectedTab = historyTab,
                onSelectTab = { historyTab = it },
                onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
                transfers = uiState.transfers,
                link = uiState.link,
                closing = overlay.closing,
                onRequestClose = {
                    historyOverlay = historyOverlay
                        ?.takeIf { it.id == overlay.id }
                        ?.copy(closing = true)
                },
                onRestoreUnderlying = {
                    historyOverlay = historyOverlay
                        ?.takeIf { it.id == overlay.id }
                        ?.copy(restoreUnderlying = true)
                },
                onExitFinished = { historyOverlay = null },
            )
        }
    }
    // 剪贴板长文本详情层：位于主界面之上、Snackbar 之下，自带滚动优先的手势协调。
    ClipboardDetailHost(
        onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
    )
    // 提示层置于最上方，避免被全屏文件页或设置覆盖层遮挡。
    SnackbarHost(
        hostState = snackbar,
        modifier = Modifier
            .align(Alignment.BottomCenter)
            .navigationBarsPadding(),
    ) { data ->
        Box(Modifier.padding(horizontal = 16.dp, vertical = 20.dp)) {
            Row(
                Modifier
                    .fillMaxWidth()
                    .airCard(shape = RoundedCornerShape(12.dp), elevation = 10.dp)
                    .padding(horizontal = 14.dp, vertical = 11.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier
                        .size(6.dp)
                        .clip(CircleShape)
                        .background(AirFaint),
                )
                Spacer(Modifier.width(9.dp))
                Text(
                    data.visuals.message,
                    color = AirInk,
                    fontSize = 12.5.sp,
                    modifier = Modifier.weight(1f),
                )
            }
        }
    }
    }

    pendingCancelTransfer?.let { transfer ->
        androidx.compose.runtime.key(transfer.transferId) {
            AirLoomDialog(
                onDismissRequest = { pendingCancelTransfer = null },
                title = "取消传输？",
                confirmText = "取消传输",
                dismissText = "继续传输",
                onConfirm = {
                    val id = transfer.transferId
                    pendingCancelTransfer = null
                    scope.launch {
                        runCatchingCancellable { CoreHolder.controlTransfer(id, FfiTransferAction.CANCEL) }
                            .onFailure { snackbar.showSnackbar(CoreHolder.exceptionMessage(it)) }
                    }
                },
            ) {
                Text(
                    "「${transfer.name}」的${if (transfer.direction.equals("send", ignoreCase = true)) "发送" else "接收"}进度将不会保留。",
                    color = AirInk,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }
    }
    val detailTransfer = transferDetailId?.let { id ->
        uiState.transfers.firstOrNull { it.transferId == id }
    }
    LaunchedEffect(transferDetailId, detailTransfer?.transferId) {
        if (transferDetailId != null && detailTransfer == null) transferDetailId = null
    }
    detailTransfer?.let { transfer ->
        androidx.compose.runtime.key(transfer.transferId) {
            TransferDetailDialog(
                transfer = transfer,
                link = uiState.link,
                onDismiss = { transferDetailId = null },
                onRequestCancel = { target ->
                    transferDetailId = null
                    pendingCancelTransfer = target
                },
            )
        }
    }
    if (showPairing) {
        PairingDialog(
            onDismiss = { showPairing = false },
            onPaired = {
                showPairing = false
                scope.launch { snackbar.showSnackbar("配对成功") }
            },
            onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
        )
    }
}
