package com.airloom.app.ui

import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import android.os.Build
import android.os.SystemClock
import android.net.Uri
import android.provider.OpenableColumns
import android.provider.Settings
import android.util.Base64
import android.util.LruCache
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.togetherWith
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowBack
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.GridView
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.InsertDriveFile
import androidx.compose.material.icons.filled.List
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Upload
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.unit.toSize
import kotlin.math.abs
import kotlin.math.pow
import kotlin.math.roundToInt
import com.airloom.app.data.AppSettings
import com.airloom.app.data.FeedItem
import com.airloom.app.sync.AppIconCache
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.NearbyLink
import com.airloom.app.ui.components.AirLoomBouncyIconButton
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirBlueBadge
import com.airloom.app.ui.theme.AirBlueSoft
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirCardTint
import com.airloom.app.ui.theme.AirCharcoal
import com.airloom.app.ui.theme.AirDanger
import com.airloom.app.ui.theme.AirFaint
import com.airloom.app.ui.theme.AirGreen
import com.airloom.app.ui.theme.AirHairline
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.AirLine
import com.airloom.app.ui.theme.AirSub
import com.airloom.app.ui.theme.AirTrack
import com.airloom.app.ui.theme.CardGap
import com.airloom.app.ui.theme.CardShape
import com.airloom.app.ui.theme.Gutter
import com.airloom.app.ui.theme.HeroShape
import com.airloom.app.ui.theme.PillShape
import com.airloom.app.ui.theme.airCard
import com.airloom.app.util.humanSize
import com.airloom.app.util.runCatchingCancellable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.airloom_core.FfiEntry
import uniffi.airloom_core.FfiRemoteRoot
import uniffi.airloom_core.FfiStatus
import uniffi.airloom_core.FfiTransfer
import uniffi.airloom_core.FfiTransferAction
import java.io.ByteArrayOutputStream
import java.io.File
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale

/**
 * Home: floating status island, file-transfer hero card, card-flow feed and a
 * transfer pill that only appears while transfers are running.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun HomeScreen(
    status: FfiStatus?,
    trustedPeerName: String? = null,
    feed: List<FeedItem>,
    transfers: List<FfiTransfer>,
    contentPadding: PaddingValues,
    onOpenSettings: () -> Unit,
    onOpenHistory: (String) -> Unit = {},
    onSettingsBounds: (Rect) -> Unit = {},
    onSettingsCoords: (LayoutCoordinates) -> Unit = {},
    settingsButtonHidden: Boolean = false,
    onPair: () -> Unit,
    reconnecting: Boolean = false,
    reconnectFailed: Boolean = false,
    onReconnect: () -> Unit,
    onToast: (String) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val wfdWaiting by CoreHolder.wfdWaiting.collectAsState()
    val relayTransferActive by CoreHolder.relayTransferActive.collectAsState()
    val filters = remember { listOf("剪贴板", "全部", "通知") }
    var filter by remember { mutableStateOf("全部") }
    var pendingConfirm by remember { mutableStateOf<(() -> Unit)?>(null) }
    var pendingDelete by remember { mutableStateOf<FeedItem?>(null) }
    var pendingRelay by remember { mutableStateOf<PendingRelay?>(null) }
    var pendingCancelTransfer by remember { mutableStateOf<FfiTransfer?>(null) }

    LaunchedEffect(transfers) {
        val targetId = pendingCancelTransfer?.transferId ?: return@LaunchedEffect
        val live = transfers.firstOrNull { it.transferId == targetId }
        if (live == null || (!live.state.equals("active", ignoreCase = true) && !live.state.equals("paused", ignoreCase = true))) {
            pendingCancelTransfer = null
        } else {
            pendingCancelTransfer = live
        }
    }
    // Filter exits and swipe exits live outside the list so the list can
    // re-flow immediately underneath them; neither layer ever holds a card
    // belonging to the incoming filter.
    var filterExits by remember { mutableStateOf<List<FeedExit>>(emptyList()) }
    var swipeExits by remember { mutableStateOf<List<FeedExit>>(emptyList()) }
    val cardBounds = remember { mutableStateMapOf<String, Rect>() }
    var rootBounds by remember { mutableStateOf(Rect.Zero) }
    var blankNudge by remember { mutableFloatStateOf(0f) }

    // The feed is one ordered data source. A filter only selects a subset;
    // it never swaps LazyColumn implementations.
    val orderedFeed = remember(feed) {
        feed.filterNot { it.kind == "file" }
            .sortedWith(
                compareByDescending<FeedItem> { it.pinned }
                    .thenByDescending { if (it.pinned) it.pinnedAt else it.ts },
            )
    }
    fun itemsFor(name: String) = when (name) {
        "剪贴板" -> orderedFeed.filter { it.kind == "clipboard" }
        "通知" -> orderedFeed.filter { it.kind == "notification" }
        else -> orderedFeed
    }
    fun sideFor(item: FeedItem): Float = if (item.kind == "notification") 1f else -1f

    val shown = remember(orderedFeed, filter) { itemsFor(filter) }

    fun commitFilter(next: String) {
        if (next == filter) return
        val nextShown = itemsFor(next)
        val keep = nextShown.mapTo(HashSet()) { it.id }
        // Snapshot visible exits before changing the filter. Their y is frozen
        // and they are removed from the main list in the same frame.
        val leaving = shown.filter { it.id !in keep }.mapNotNull { item ->
            val bounds = cardBounds[item.id] ?: return@mapNotNull null
            if (bounds.width <= 0f || bounds.bottom <= rootBounds.top || bounds.top >= rootBounds.bottom) {
                return@mapNotNull null
            }
            FeedExit(
                uid = "${item.id}-${System.nanoTime()}",
                item = item,
                bounds = bounds,
                direction = sideFor(item),
            )
        }.take(6)
        filterExits = leaving
        filter = next
        // Stale exits must not reserve a hit area after the filter changes.
        cardBounds.keys.retainAll(keep)
    }

    // The blank-area gesture has pointerInput(Unit) so it is not restarted on
    // every recomposition; read the current filter and commit lambda through
    // updated state rather than capturing the first composition.
    val latestFilter = rememberUpdatedState(filter)
    val latestCommitFilter = rememberUpdatedState<(String) -> Unit>({ next ->
        commitFilter(next)
    })

    fun deleteFeed(item: FeedItem, dragX: Float, velocityX: Float) {
        val bounds = cardBounds[item.id]
        if (bounds != null && bounds.width > 0f) {
            val direction = when {
                abs(dragX) > 1f -> if (dragX < 0f) -1f else 1f
                abs(velocityX) > 1f -> if (velocityX < 0f) -1f else 1f
                else -> sideFor(item)
            }
            swipeExits = swipeExits + FeedExit(
                uid = "${item.id}-${System.nanoTime()}",
                item = item,
                bounds = bounds,
                direction = direction,
                startOffsetPx = dragX,
            )
        }
        cardBounds.remove(item.id)
        CoreHolder.removeFeed(item.id)
        onToast("已删除")
    }

    Box(
        Modifier
            .fillMaxSize()
            .onGloballyPositioned { rootBounds = it.boundsInRoot() }
            .pointerInput(Unit) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    val atRoot = androidx.compose.ui.geometry.Offset(
                        rootBounds.left + down.position.x,
                        rootBounds.top + down.position.y,
                    )
                    // Any point inside a feed card belongs to that card. Gaps,
                    // gutters and the blank area below the list do not.
                    val startedOnCard = cardBounds.values.any { it.contains(atRoot) }
                    if (startedOnCard) {
                        // Card gesture owns this touch; the parent only observes its end.
                        while (true) {
                            val event = awaitPointerEvent()
                            if (event.changes.none { it.pressed }) break
                        }
                        return@awaitEachGesture
                    }
                    var dx = 0f
                    var dy = 0f
                    while (true) {
                        val event = awaitPointerEvent()
                        val change = event.changes.firstOrNull { it.id == down.id } ?: break
                        if (!change.pressed) break
                        val delta = change.positionChange()
                        dx += delta.x
                        dy += delta.y
                        blankNudge = (dx * 0.35f).coerceIn(-18f, 18f)
                    }
                    blankNudge = 0f
                    if (abs(dx) > 36.dp.toPx() && abs(dx) > abs(dy)) {
                        val index = filters.indexOf(latestFilter.value)
                        val next = (index + if (dx < 0) 1 else -1).coerceIn(0, filters.lastIndex)
                        latestCommitFilter.value(filters[next])
                    }
                }
            },
    ) {
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(contentPadding),
            contentPadding = PaddingValues(start = Gutter, end = Gutter, top = 14.dp, bottom = 120.dp),
            verticalArrangement = Arrangement.spacedBy(CardGap),
        ) {
            item {
                TopIsland(
                    status = status,
                    trustedPeerName = trustedPeerName,
                    reconnecting = reconnecting,
                    reconnectFailed = reconnectFailed,
                    onPair = onPair,
                    onReconnect = onReconnect,
                    onOpenSettings = onOpenSettings,
                    onSettingsBounds = onSettingsBounds,
                    onSettingsCoords = onSettingsCoords,
                    settingsButtonHidden = settingsButtonHidden,
                )
            }
            item {
                FileHeroCard(
                    status = status,
                    reconnecting = reconnecting,
                    onReconnect = onReconnect,
                    onPair = onPair,
                    onToast = onToast,
                    confirmLarge = { action -> pendingConfirm = action },
                    onZeroTraffic = { root, rel, name, reason, destRel ->
                        pendingRelay = PendingRelay(root, rel, name, reason, destRel)
                    },
                )
            }
            item { FilterSegments(filter, onFilter = ::commitFilter, nudgePx = blankNudge) }
            if (shown.isEmpty()) {
                item { EmptyFeed(categoryEmpty = orderedFeed.isNotEmpty()) }
            } else {
                items(shown, key = { it.id }) { item ->
                    Box(
                        Modifier.animateItem(
                            placementSpec = spring(dampingRatio = 0.71f, stiffness = 420f),
                            fadeInSpec = null,
                            fadeOutSpec = null,
                        ),
                    ) {
                        FeedEntry(
                            item = item,
                            direction = sideFor(item),
                            onBounds = { bounds -> cardBounds[item.id] = bounds },
                            onToast = onToast,
                            onTogglePin = { target ->
                                val pinnedNow = CoreHolder.togglePinFeed(target.id)
                                onToast(if (pinnedNow) "已置顶" else "已取消置顶")
                            },
                            onRequestDelete = { pendingDelete = it },
                            onSwipeDelete = { dragX, velocityX -> deleteFeed(item, dragX, velocityX) },
                        )
                    }
                }
            }
        }

        filterExits.forEach { exit ->
            androidx.compose.runtime.key(exit.uid) {
                FeedExitOverlay(
                    exit = exit,
                    root = rootBounds,
                    onDone = { uid -> filterExits = filterExits.filterNot { it.uid == uid } },
                )
            }
        }
        swipeExits.forEach { exit ->
            androidx.compose.runtime.key(exit.uid) {
                FeedExitOverlay(
                    exit = exit,
                    root = rootBounds,
                    onDone = { uid -> swipeExits = swipeExits.filterNot { it.uid == uid } },
                )
            }
        }

        AnimatedVisibility(
            visible = transfers.isNotEmpty(),
            enter = fadeIn(tween(180)) + slideInVertically(tween(200)) { it / 3 },
            exit = fadeOut(tween(260)),
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .padding(
                    start = Gutter,
                    end = Gutter,
                    bottom = contentPadding.calculateBottomPadding() + 14.dp,
                ),
        ) {
            TransferPill(
                transfers = transfers,
                channel = status?.channel,
                channelLabel = status?.peer?.channelLabel,
                wfdWaiting = wfdWaiting,
                wifiDirectActive = status?.wifiDirectActive == true,
                relayTransferActive = relayTransferActive,
                onAction = { id, action ->
                    scope.launch { runCatchingCancellable { CoreHolder.controlTransfer(id, action) } }
                },
                onRequestCancel = { transfer -> pendingCancelTransfer = transfer },
                onDismiss = { id -> CoreHolder.dismissTransfer(id) },
                onOpenHistory = onOpenHistory,
            )
        }
    }

    pendingConfirm?.let { action ->
        AlertDialog(
            onDismissRequest = { pendingConfirm = null },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text("使用移动数据继续？", color = AirInk, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = { Text("当前处于移动数据网络，继续将消耗流量。", color = AirSub, fontSize = 13.sp) },
            confirmButton = {
                Button(
                    onClick = {
                        pendingConfirm = null
                        action()
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = AirCharcoal),
                ) { Text("继续") }
            },
            dismissButton = { TextButton(onClick = { pendingConfirm = null }) { Text("取消", color = AirSub) } },
        )
    }

    pendingDelete?.let { item ->
        AlertDialog(
            onDismissRequest = { pendingDelete = null },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text("删除这条记录？", color = AirInk, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = {
                Text(
                    "只会从手机的活动流中移除，不会影响电脑上的文件。",
                    color = AirSub,
                    fontSize = 13.sp,
                )
            },
            confirmButton = {
                Button(
                    onClick = {
                        pendingDelete = null
                        deleteFeed(item, 0f, 0f)
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = AirDanger),
                ) { Text("删除") }
            },
            dismissButton = { TextButton(onClick = { pendingDelete = null }) { Text("取消", color = AirSub) } },
        )
    }

    pendingRelay?.let { pending ->
        val isDownload = pending.destRel != null
        fun cleanupPendingStaging() {
            if (!isDownload && pending.root == "share") {
                CoreHolder.deleteStagedFile(pending.rel)
            }
        }
        AlertDialog(
            onDismissRequest = {
                pendingRelay = null
                cleanupPendingStaging()
            },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text(if (isDownload) "无法零流量下载" else "无法零流量发送", color = AirInk, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = {
                Text(
                    "${pending.reason}\n\n是否改用中继（可能消耗移动数据）${if (isDownload) "下载" else "发送"}「${pending.name}」？",
                    color = AirSub,
                    fontSize = 13.sp,
                )
            },
            confirmButton = {
                Button(
                    onClick = {
                        pendingRelay = null
                        scope.launch {
                            if (isDownload) {
                                CoreHolder.clearTerminalTransfersFor(pending.name)
                                runCatchingCancellable {
                                    CoreHolder.downloadOverRelay(pending.root, pending.rel, pending.destRel!!)
                                }
                                    .onSuccess { onToast("已改用中继下载") }
                                    .onFailure { failure ->
                                        if (!CoreHolder.isCancellation(failure)) {
                                            onToast(CoreHolder.exceptionMessage(failure))
                                        }
                                    }
                            } else {
                                CoreHolder.clearTerminalTransfersFor(pending.name)
                                try {
                                    runCatchingCancellable { CoreHolder.uploadOverRelay(pending.root, pending.rel) }
                                        .onSuccess { onToast("已改用中继发送") }
                                        .onFailure { failure ->
                                            if (!CoreHolder.isCancellation(failure)) {
                                                onToast(CoreHolder.exceptionMessage(failure))
                                            }
                                        }
                                } finally {
                                    cleanupPendingStaging()
                                }
                            }
                        }
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = AirCharcoal),
                ) { Text(if (isDownload) "改用中继下载" else "改用中继发送") }
            },
            dismissButton = {
                TextButton(onClick = {
                    pendingRelay = null
                    cleanupPendingStaging()
                    onToast(if (isDownload) "已取消下载" else "已取消发送")
                }) { Text("取消", color = AirSub) }
            },
        )
    }

    if (wfdWaiting) {
        AlertDialog(
            onDismissRequest = { CoreHolder.cancelWfdWait() },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = {
                Text(
                    "正在准备 Wi-Fi Direct 零流量通道…",
                    color = AirInk,
                    fontSize = 15.5.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            },
            text = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(18.dp),
                        strokeWidth = 2.dp,
                        color = AirBlue,
                    )
                    Text(
                        "首次直连约需数秒，请保持手机亮屏且 Wi-Fi 开关已开启（无需连接路由器）",
                        color = AirSub,
                        fontSize = 13.sp,
                    )
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    CoreHolder.cancelWfdWait()
                    onToast("已取消传输")
                }) { Text("取消", color = AirSub) }
            },
        )
    }

    pendingCancelTransfer?.let { pending ->
        val total = pending.total.toLong()
        val transferred = pending.transferred.toLong()
        val progressDesc = when {
            pending.state.equals("paused", ignoreCase = true) && total > 0L ->
                "已暂停 · ${humanSize(transferred)} / ${humanSize(total)}"
            transferred <= 0L -> "准备中"
            total > 0L -> {
                val pct = ((transferred.toFloat() / total.toFloat()) * 100f).toInt().coerceIn(0, 100)
                "$pct% · ${humanSize(transferred)} / ${humanSize(total)}"
            }
            else -> "进行中"
        }
        AlertDialog(
            onDismissRequest = { pendingCancelTransfer = null },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text("取消传输？", color = AirInk, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = {
                Text(
                    "确定要取消「${pending.name}」（当前进度：$progressDesc）吗？",
                    color = AirSub,
                    fontSize = 13.sp,
                )
            },
            confirmButton = {
                Button(
                    onClick = {
                        val targetId = pending.transferId
                        pendingCancelTransfer = null
                        scope.launch {
                            runCatchingCancellable { CoreHolder.controlTransfer(targetId, FfiTransferAction.CANCEL) }
                        }
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = AirDanger),
                ) { Text("确认取消") }
            },
            dismissButton = {
                TextButton(onClick = { pendingCancelTransfer = null }) {
                    Text("继续传输", color = AirInk)
                }
            },
        )
    }
}

// -- Top floating island -------------------------------------------------------------

@Composable
private fun TopIsland(
    status: FfiStatus?,
    trustedPeerName: String? = null,
    reconnecting: Boolean = false,
    reconnectFailed: Boolean = false,
    onPair: () -> Unit,
    onReconnect: () -> Unit,
    onOpenSettings: () -> Unit,
    onSettingsBounds: (Rect) -> Unit,
    onSettingsCoords: (LayoutCoordinates) -> Unit = {},
    settingsButtonHidden: Boolean,
) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        StatusCapsule(
            status = status,
            trustedPeerName = trustedPeerName,
            reconnecting = reconnecting,
            reconnectFailed = reconnectFailed,
            onPair = onPair,
            onReconnect = onReconnect,
            modifier = Modifier.weight(1f),
        )
        Spacer(Modifier.width(10.dp))
        AirLoomBouncyIconButton(
            onClick = { if (!settingsButtonHidden) onOpenSettings() },
            size = 44.dp,
            shadowElevation = 6.dp,
            modifier = Modifier
                .onGloballyPositioned { coords ->
                    onSettingsBounds(coords.boundsInRoot())
                    onSettingsCoords(coords)
                }
                .graphicsLayer { alpha = if (settingsButtonHidden) 0f else 1f },
        ) {
            Icon(
                Icons.Filled.Settings,
                contentDescription = "设置",
                tint = AirInk,
                modifier = Modifier.size(19.dp),
            )
        }
    }
}

@Composable
private fun StatusCapsule(
    status: FfiStatus?,
    trustedPeerName: String? = null,
    reconnecting: Boolean = false,
    reconnectFailed: Boolean = false,
    onPair: () -> Unit,
    onReconnect: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val peer = status?.peer
    val paired = (status?.trustedPeers ?: 0u) > 0u
    val online = peer?.online == true
    val showSpinner = paired && reconnecting
    val showFailed = paired && reconnectFailed && !online && !reconnecting
    val channel = peer?.channelLabel?.takeIf { it.isNotBlank() }
    val remote = online && (channel == "中继" || channel == "远程 P2P")
    val side = when {
        showSpinner || showFailed || !online -> ""
        remote -> "远程 P2P"
        channel?.contains("蓝牙") == true -> "蓝牙"
        channel?.contains("局域网") == true -> "局域网"
        channel?.contains("Wi-Fi", ignoreCase = true) == true -> "Wi-Fi Direct"
        else -> ""
    }
    val peerName = peer?.deviceName?.takeIf { it.isNotBlank() }
        ?: trustedPeerName?.takeIf { it.isNotBlank() }
        ?: "已配对电脑"
    val name = when {
        showFailed -> "连接失败"
        paired || online -> peerName
        else -> "未配对"
    }

    Row(
        modifier = modifier
            .height(44.dp)
            .airCard(shape = PillShape, elevation = 6.dp)
            .clickable(enabled = !showSpinner) {
                if (paired) onReconnect() else onPair()
            }
            .padding(start = 14.dp, end = if (paired) 14.dp else 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (showSpinner) {
            CircularProgressIndicator(
                modifier = Modifier.size(13.dp),
                strokeWidth = 1.8.dp,
                color = AirBlue,
            )
        } else {
            StateDot(online = online, paired = paired, failed = showFailed)
        }
        Spacer(Modifier.width(10.dp))
        Text(
            text = name,
            color = when {
                showFailed -> Color(0xFFDC2626)
                showSpinner -> AirSub
                online -> AirInk
                paired -> AirSub
                else -> AirInk
            },
            fontSize = 14.sp,
            fontWeight = if (online && !showSpinner) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (side.isNotEmpty()) {
            Spacer(Modifier.width(6.dp))
            Text(
                text = side,
                color = AirSub,
                fontSize = 11.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                softWrap = false,
                modifier = Modifier
                    .background(
                        color = Color(0x1A64748B),
                        shape = PillShape,
                    )
                    .padding(horizontal = 8.dp, vertical = 3.dp),
            )
        }
        if (!paired) {
            Spacer(Modifier.width(8.dp))
            Button(
                onClick = onPair,
                shape = PillShape,
                contentPadding = PaddingValues(horizontal = 14.dp, vertical = 0.dp),
                modifier = Modifier.height(30.dp),
                colors = ButtonDefaults.buttonColors(containerColor = AirCharcoal),
            ) {
                Text("配对", color = Color.White, fontSize = 12.sp, fontWeight = FontWeight.Medium)
            }
        }
    }
}

@Composable
private fun StateDot(online: Boolean, paired: Boolean, failed: Boolean = false) {
    when {
        online -> Canvas(Modifier.size(18.dp)) {
            drawCircle(
                brush = Brush.radialGradient(
                    colors = listOf(AirGreen.copy(alpha = 0.35f), Color.Transparent),
                ),
                radius = size.minDimension / 2f,
            )
            drawCircle(color = AirGreen, radius = size.minDimension * 0.24f)
        }

        failed -> Box(
            Modifier
                .size(11.dp)
                .clip(CircleShape)
                .background(Color(0xFFEF4444)),
        )

        paired -> Box(
            Modifier
                .size(11.dp)
                .border(1.5.dp, Color(0xFFB4C0D0), CircleShape),
        )

        else -> Canvas(Modifier.size(11.dp)) {
            drawCircle(
                color = Color(0xFF9AA7B8),
                radius = size.minDimension / 2f - 0.8.dp.toPx(),
                style = Stroke(
                    width = 1.4.dp.toPx(),
                    pathEffect = PathEffect.dashPathEffect(floatArrayOf(2.6f, 2.6f)),
                ),
            )
        }
    }
}

// -- Filter segments -----------------------------------------------------------------

@Composable
private fun FilterSegments(
    filter: String,
    onFilter: (String) -> Unit,
    nudgePx: Float = 0f,
) {
    val names = listOf("剪贴板", "全部", "通知")
    val selectedIndex = names.indexOf(filter).coerceIn(0, names.lastIndex)
    var trackWidth by remember { mutableIntStateOf(0) }
    val target = if (trackWidth > 0) trackWidth / 3f * selectedIndex else 0f
    val slide by animateFloatAsState(
        targetValue = target,
        animationSpec = spring(dampingRatio = 0.74f, stiffness = 420f),
        label = "filter-pill",
    )
    val density = LocalDensity.current
    val segmentWidth = if (trackWidth > 0) trackWidth / 3f else 0f

    Box(
        Modifier
            .fillMaxWidth()
            .airCard(shape = PillShape, elevation = 5.dp, color = Color(0xE6FFFFFF))
            .padding(4.dp)
            .onSizeChanged { trackWidth = it.width },
    ) {
        if (segmentWidth > 0f) {
            Box(
                Modifier
                    .offset { IntOffset((slide + nudgePx).roundToInt(), 0) }
                    .width(with(density) { segmentWidth.toDp() })
                    .height(36.dp)
                    .airCard(shape = PillShape, elevation = 3.dp),
            )
        }
        Row(Modifier.fillMaxWidth()) {
            names.forEach { name ->
                val selected = filter == name
                Box(
                    Modifier
                        .weight(1f)
                        .height(36.dp)
                        .clip(PillShape)
                        .clickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null,
                        ) { onFilter(name) },
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        name,
                        color = if (selected) AirCharcoal else AirSub,
                        fontSize = 12.5.sp,
                        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                    )
                }
            }
        }
    }
}

// -- Feed cards ----------------------------------------------------------------------

private data class FeedExit(
    val uid: String,
    val item: FeedItem,
    val bounds: Rect,
    val direction: Float,
    val startOffsetPx: Float = 0f,
)

/** A send the zero-traffic valve refused, waiting for the relay-or-cancel answer. */
private data class PendingRelay(
    val root: String,
    val rel: String,
    val name: String,
    val reason: String,
    val destRel: String? = null,
)

@Composable
private fun FeedEntry(
    item: FeedItem,
    direction: Float,
    onBounds: (Rect) -> Unit,
    onToast: (String) -> Unit,
    onTogglePin: (FeedItem) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
    onSwipeDelete: (dragX: Float, velocityX: Float) -> Unit,
) {
    // Keep the card in layout from the first frame and animate only its
    // translation/alpha. An AnimatedVisibility here would delay the card's
    // measured height and make the whole list jump on insertion.
    val enter = remember(item.id) { Animatable(0f) }
    LaunchedEffect(item.id) {
        enter.animateTo(
            targetValue = 1f,
            animationSpec = spring(dampingRatio = 0.78f, stiffness = 320f),
        )
    }
    Box(
        Modifier.graphicsLayer {
            translationX = direction * size.width * 0.18f * (1f - enter.value)
            alpha = enter.value.coerceIn(0f, 1f)
        },
    ) {
        SwipeToDeleteCard(
            item = item,
            onBounds = onBounds,
            onToast = onToast,
            onTogglePin = onTogglePin,
            onRequestDelete = onRequestDelete,
            onSwipeDelete = onSwipeDelete,
        )
    }
}

@Composable
private fun SwipeToDeleteCard(
    item: FeedItem,
    onBounds: (Rect) -> Unit,
    onToast: (String) -> Unit,
    onTogglePin: (FeedItem) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
    onSwipeDelete: (dragX: Float, velocityX: Float) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val flingThreshold = with(density) { 320.dp.toPx() }
    val minFlingTravel = with(density) { 8.dp.toPx() }
    val tracker = remember(item.id) { VelocityTracker() }
    var width by remember { mutableFloatStateOf(1f) }
    var dragX by remember(item.id) { mutableFloatStateOf(0f) }

    Box(
        Modifier
            .fillMaxWidth()
            .onSizeChanged { width = it.width.toFloat().coerceAtLeast(1f) }
            .onGloballyPositioned { onBounds(it.boundsInRoot()) }
            .graphicsLayer {
                translationX = dragX
                val fraction = (abs(dragX) / width).coerceIn(0f, 1f)
                alpha = 1f - fraction * 0.45f
                scaleX = 1f - fraction * 0.02f
                scaleY = 1f - fraction * 0.02f
            }
            .pointerInput(item.id, width) {
                detectHorizontalDragGestures(
                    onDragStart = { offset ->
                        tracker.resetTracking()
                        tracker.addPosition(SystemClock.uptimeMillis(), offset)
                    },
                    onHorizontalDrag = { change, amount ->
                        change.consume()
                        tracker.addPosition(change.uptimeMillis, change.position)
                        dragX = (dragX + amount).coerceIn(-width, width)
                    },
                    onDragEnd = {
                        val velocityX = runCatching { tracker.calculateVelocity().x }.getOrDefault(0f)
                        val distanceDelete = abs(dragX) >= width * 0.35f
                        val flingDelete = abs(velocityX) >= flingThreshold &&
                            abs(dragX) >= minFlingTravel
                        if (distanceDelete || flingDelete) {
                            onSwipeDelete(dragX, velocityX)
                        } else {
                            scope.launch {
                                val animation = Animatable(dragX)
                                animation.animateTo(0f, spring(dampingRatio = 0.7f, stiffness = 380f)) {
                                    dragX = value
                                }
                            }
                        }
                    },
                    onDragCancel = {
                        scope.launch {
                            val animation = Animatable(dragX)
                            animation.animateTo(0f, spring(dampingRatio = 0.7f, stiffness = 380f)) {
                                dragX = value
                            }
                        }
                    },
                )
            },
    ) {
        FeedCard(
            item = item,
            onToast = onToast,
            onTogglePin = onTogglePin,
            onRequestDelete = onRequestDelete,
        )
    }
}

@Composable
private fun FeedExitOverlay(
    exit: FeedExit,
    root: Rect,
    onDone: (String) -> Unit,
) {
    val progress = remember(exit.uid) { Animatable(0f) }
    LaunchedEffect(exit.uid) {
        progress.animateTo(1f, tween(220, easing = FastOutSlowInEasing))
        onDone(exit.uid)
    }
    if (root.width <= 0f || root.height <= 0f) return
    val density = LocalDensity.current
    Box(
        Modifier
            .offset {
                IntOffset(
                    (exit.bounds.left - root.left).roundToInt(),
                    (exit.bounds.top - root.top).roundToInt(),
                )
            }
            .width(with(density) { exit.bounds.width.toDp() })
            .graphicsLayer {
                translationX = exit.startOffsetPx +
                    exit.direction * exit.bounds.width * 1.08f * progress.value
                alpha = 1f - progress.value
                scaleX = 1f - progress.value * 0.02f
                scaleY = 1f - progress.value * 0.02f
            },
    ) {
        FeedCard(item = exit.item, onToast = {}, onTogglePin = {}, onRequestDelete = {})
    }
}

@Composable
private fun FeedCard(
    item: FeedItem,
    onToast: (String) -> Unit,
    onTogglePin: (FeedItem) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
) {
    val imageCandidate = !item.preview.isNullOrBlank() ||
        (item.path != null && isImagePath(item.path))

    if (imageCandidate) {
        val preview = rememberPreviewImage(item)
        if (preview != null) {
            ImageFeedCard(item, preview, onToast, onTogglePin, onRequestDelete)
            return
        }
    }
    when {
        item.kind == "notification" -> NotificationFeedCard(item, onToast, onTogglePin, onRequestDelete)
        item.path != null && item.kind == "file" -> FileFeedCard(item, onToast, onRequestDelete)
        else -> TextFeedCard(item, onToast, onTogglePin, onRequestDelete)
    }
}

@OptIn(ExperimentalFoundationApi::class, ExperimentalMaterial3Api::class)
@Composable
private fun NotificationFeedCard(
    item: FeedItem,
    onToast: (String) -> Unit,
    onTogglePin: (FeedItem) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
) {
    val context = LocalContext.current
    var menu by remember(item.id) { mutableStateOf(false) }
    var detail by remember(item.id) { mutableStateOf(false) }
    val label = item.appName?.takeIf { it.isNotBlank() } ?: cleanNotificationTitle(item.title)
    val title = cleanNotificationTitle(item.title)
    val (badgeBg, badgeFg) = appTint(label + " " + item.text.orEmpty())

    fun copyBody() {
        val body = item.text.orEmpty()
        if (body.isNotBlank()) {
            copyText(context, body)
            onToast("已复制通知内容")
        }
    }

    Box(
        Modifier
            .fillMaxWidth()
            .airCard()
            .combinedClickable(onClick = { detail = true }, onLongClick = { menu = true })
            .padding(14.dp),
    ) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
            AppIcon(item, fallbackBg = badgeBg, fallbackFg = badgeFg, fallbackSize = 42)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.Top) {
                    Text(
                        label,
                        color = AirInk,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Spacer(Modifier.width(4.dp))
                    MenuAnchor(expanded = menu, onToggle = { menu = it }) {
                        FeedMenu(
                            expanded = menu,
                            onDismiss = { menu = false },
                            pinned = item.pinned,
                            onTogglePin = { onTogglePin(item) },
                            copyLabel = if (item.text.isNullOrBlank()) null else "复制内容",
                            onCopy = { copyBody() },
                            onDelete = { onRequestDelete(item) },
                        )
                    }
                }
                if (title.isNotBlank() && title != label) {
                    Text(
                        title,
                        color = AirInk,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                        lineHeight = 18.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
                if (!item.text.isNullOrBlank()) {
                    Text(
                        item.text,
                        color = AirSub,
                        fontSize = 12.5.sp,
                        lineHeight = 18.sp,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = 3.dp),
                    )
                }
                if (item.images.isNotEmpty()) {
                    Row(
                        modifier = Modifier.padding(top = 8.dp),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        item.images.take(3).forEachIndexed { index, url ->
                            val preview = rememberNotificationImage(item.id, index, url)
                            preview?.let {
                                Image(
                                    it.bitmap.asImageBitmap(),
                                    contentDescription = "通知图片",
                                    contentScale = ContentScale.Crop,
                                    modifier = Modifier
                                        .size(72.dp)
                                        .clip(RoundedCornerShape(12.dp)),
                                )
                            }
                        }
                    }
                }
                Row(
                    modifier = Modifier.padding(top = 7.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    if (item.pinned) {
                        MinimalPinIcon(tint = AirBlue, modifier = Modifier.size(11.dp))
                    }
                    Text(
                        "${sourceLabel(item)} · ${timeLabel(item.ts)}",
                        color = AirFaint,
                        fontSize = 10.sp,
                    )
                }
            }
        }
    }

    if (detail) {
        NotificationDetailSheet(
            item = item,
            label = label,
            onDismiss = { detail = false },
            onToast = onToast,
        )
    }
}

@Composable
private fun AppIcon(
    item: FeedItem,
    fallbackBg: Color,
    fallbackFg: Color,
    fallbackSize: Int,
) {
    val context = LocalContext.current
    val iconKey = remember(item.packageName, item.icon) {
        val raw = item.icon?.takeIf { it.isNotBlank() }
        when {
            raw != null -> "${item.packageName.orEmpty()}:${raw.length}:${raw.hashCode()}"
            !item.packageName.isNullOrBlank() -> "pkg:${item.packageName}"
            else -> null
        }
    }
    val bitmap by produceState<ImageBitmap?>(
        initialValue = remember(iconKey) { iconKey?.let { FeedImageCache.icon(it) } },
        iconKey,
        item.icon,
        item.packageName,
    ) {
        val key = iconKey
        val source = item.icon
        val pkg = item.packageName
        if (key == null) {
            value = null
            return@produceState
        }
        FeedImageCache.icon(key)?.let {
            value = it
            return@produceState
        }
        value = withContext(Dispatchers.IO) {
            runCatching {
                val decoded = if (!source.isNullOrBlank()) {
                    val raw = source.substringAfter("base64,", "")
                        .takeIf { it.isNotBlank() } ?: return@runCatching null
                    val bytes = Base64.decode(raw, Base64.NO_WRAP)
                    BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
                } else if (!pkg.isNullOrBlank()) {
                    val bytes = AppIconCache.get(context, pkg).pngBytes ?: return@runCatching null
                    BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
                } else {
                    null
                }
                decoded?.also { FeedImageCache.putIcon(key, it) }
            }.getOrNull()
        }
    }
    val cachedBitmap = bitmap
    val corner = RoundedCornerShape(13.dp)
    if (cachedBitmap != null) {
        Box(
            Modifier
                .size(fallbackSize.dp)
                .clip(corner)
                .background(Color.White)
                .border(1.dp, AirHairline, corner)
                .padding(4.dp),
            contentAlignment = Alignment.Center,
        ) {
            Image(
                cachedBitmap,
                contentDescription = null,
                contentScale = ContentScale.Fit,
                modifier = Modifier.fillMaxSize(),
            )
        }
    } else {
        Box(
            Modifier
                .size(fallbackSize.dp)
                .clip(corner)
                .background(Color.White)
                .border(1.dp, AirHairline, corner),
            contentAlignment = Alignment.Center,
        ) {
            val initial = (item.appName ?: item.title).trim().firstOrNull()?.toString() ?: "通"
            Text(initial, color = fallbackFg, fontSize = 14.sp, fontWeight = FontWeight.Bold)
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun NotificationDetailSheet(
    item: FeedItem,
    label: String,
    onDismiss: () -> Unit,
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val (badgeBg, badgeFg) = appTint(label + " " + item.text.orEmpty())
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = AirCard,
        dragHandle = null,
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(start = 24.dp, end = 24.dp, top = 24.dp, bottom = 32.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                AppIcon(item, fallbackBg = badgeBg, fallbackFg = badgeFg, fallbackSize = 46)
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Text(label, color = AirInk, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                    val latency = item.latencyMs?.let { " · 延迟 ${it} ms" } ?: ""
                    Text(
                        "${sourceLabel(item)} · ${timeLabel(item.ts)}$latency",
                        color = AirFaint,
                        fontSize = 11.sp,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
            }
            Spacer(Modifier.height(20.dp))
            val title = cleanNotificationTitle(item.title)
            if (title.isNotBlank() && title != label) {
                Text(title, color = AirInk, fontSize = 16.sp, fontWeight = FontWeight.SemiBold, lineHeight = 23.sp)
                Spacer(Modifier.height(8.dp))
            }
            SelectionContainer {
                Text(
                    item.text.orEmpty(),
                    color = AirSub,
                    fontSize = 14.sp,
                    lineHeight = 22.sp,
                )
            }
            if (item.images.isNotEmpty()) {
                Spacer(Modifier.height(16.dp))
                item.images.forEachIndexed { index, url ->
                    val preview = rememberNotificationImage(item.id, index, url)
                    preview?.let {
                        Image(
                            it.bitmap.asImageBitmap(),
                            contentDescription = "通知图片",
                            contentScale = ContentScale.Fit,
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(max = 360.dp)
                                .clip(RoundedCornerShape(14.dp))
                                .padding(bottom = 8.dp),
                        )
                    }
                }
                OutlinedButton(
                    onClick = { saveNotificationImages(context, item, onToast) },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(top = 4.dp),
                    shape = RoundedCornerShape(14.dp),
                ) {
                    Icon(Icons.Filled.Download, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(Modifier.width(8.dp))
                    Text("保存图片", fontSize = 14.sp)
                }
            }
            Spacer(Modifier.height(22.dp))
            Button(
                onClick = {
                    copyText(context, item.text.orEmpty())
                    onToast("通知内容已复制")
                },
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(14.dp),
                colors = ButtonDefaults.buttonColors(containerColor = AirCharcoal, contentColor = Color.White),
            ) {
                Icon(Icons.Filled.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
                Spacer(Modifier.width(8.dp))
                Text("复制内容", fontSize = 14.sp)
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class, ExperimentalMaterial3Api::class)
@Composable
private fun TextFeedCard(
    item: FeedItem,
    onToast: (String) -> Unit,
    onTogglePin: (FeedItem) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
) {
    val context = LocalContext.current
    var menu by remember(item.id) { mutableStateOf(false) }
    var detail by remember(item.id) { mutableStateOf(false) }
    var copiedTick by remember(item.id) { mutableStateOf(false) }
    val raw = item.text.orEmpty()
    val code = extractCode(raw)
    val link = if (code == null) singleUrl(raw) else null

    LaunchedEffect(copiedTick) {
        if (copiedTick) {
            delay(1_500L)
            copiedTick = false
        }
    }

    fun copyAll() {
        if (raw.isNotBlank()) {
            copyText(context, raw)
            copiedTick = true
            onToast("已复制")
        } else {
            onToast("没有可复制的内容")
        }
    }

    Column(
        Modifier
            .fillMaxWidth()
            .airCard()
            .combinedClickable(onClick = { detail = true }, onLongClick = { menu = true })
            .padding(14.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Box(
                Modifier
                    .size(30.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(AirBlueSoft),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.ContentCopy,
                    contentDescription = null,
                    tint = AirBlue,
                    modifier = Modifier.size(15.dp),
                )
            }
            Spacer(Modifier.width(9.dp))
            Text(
                if (item.kind == "clipboard") "剪贴板" else "内容",
                color = AirSub,
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
                modifier = Modifier.weight(1f),
            )
            if (item.pinned) {
                MinimalPinIcon(
                    tint = AirBlue,
                    modifier = Modifier
                        .padding(end = 4.dp)
                        .size(11.dp),
                )
            }
            Text(timeLabel(item.ts), color = AirFaint, fontSize = 10.sp)
            MenuAnchor(expanded = menu, onToggle = { menu = it }, compact = true) {
                FeedMenu(
                    expanded = menu,
                    onDismiss = { menu = false },
                    pinned = item.pinned,
                    onTogglePin = { onTogglePin(item) },
                    copyLabel = null,
                    onCopy = {},
                    onDelete = { onRequestDelete(item) },
                )
            }
        }
        Spacer(Modifier.height(10.dp))

        when {
            code != null -> {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Box(
                        Modifier
                            .clip(RoundedCornerShape(12.dp))
                            .background(AirBlueBadge)
                            .clickable {
                                copyText(context, code)
                                onToast("验证码已复制")
                            }
                            .padding(horizontal = 16.dp, vertical = 9.dp),
                    ) {
                        Text(
                            code,
                            color = AirBlue,
                            fontSize = 22.sp,
                            fontWeight = FontWeight.Bold,
                            letterSpacing = 3.sp,
                        )
                    }
                    Spacer(Modifier.width(10.dp))
                    Text("点击即复制", color = AirFaint, fontSize = 10.5.sp)
                }
                if (raw.trim() != code) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        raw.replace("\n", " "),
                        color = AirSub,
                        fontSize = 11.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            link != null -> {
                LinkBookmark(link, onToast = onToast)
            }

            else -> {
                if (raw.isBlank()) {
                    Text("空剪贴板内容", color = AirFaint, fontSize = 12.5.sp)
                } else {
                    Box(Modifier.fillMaxWidth()) {
                        Box(
                            Modifier
                                .fillMaxWidth()
                                .padding(end = 48.dp)
                                .align(Alignment.TopStart),
                        ) {
                            Text(
                                raw,
                                color = AirInk,
                                fontSize = 13.sp,
                                lineHeight = 20.sp,
                                maxLines = 3,
                                overflow = TextOverflow.Ellipsis,
                            )
                            if (raw.length > 72) {
                                Box(
                                    Modifier
                                        .align(Alignment.BottomStart)
                                        .fillMaxWidth()
                                        .height(14.dp)
                                        .background(
                                            Brush.verticalGradient(
                                                listOf(Color.Transparent, AirCard),
                                            ),
                                        ),
                                )
                            }
                        }
                        Box(
                            Modifier
                                .align(Alignment.BottomEnd)
                                .offset(x = 4.dp, y = 4.dp)
                                .size(40.dp)
                                .clickable(
                                    interactionSource = remember { MutableInteractionSource() },
                                    indication = null,
                                ) { copyAll() },
                            contentAlignment = Alignment.Center,
                        ) {
                            if (copiedTick) {
                                Icon(
                                    Icons.Filled.Check,
                                    contentDescription = "已复制",
                                    tint = AirGreen,
                                    modifier = Modifier.size(20.dp),
                                )
                            } else {
                                OutlineCopyIcon(
                                    tint = AirSub,
                                    modifier = Modifier.size(20.dp),
                                )
                            }
                        }
                    }
                }
            }
        }
    }

    if (detail) {
        ClipboardDetailSheet(
            item = item,
            onDismiss = { detail = false },
            onCopyAll = {
                if (raw.isNotBlank()) {
                    copyText(context, raw)
                    onToast("已复制")
                } else {
                    onToast("没有可复制的内容")
                }
            },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ClipboardDetailSheet(
    item: FeedItem,
    onDismiss: () -> Unit,
    onCopyAll: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val raw = item.text.orEmpty()
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val maxTextHeight = (LocalConfiguration.current.screenHeightDp * 0.52f).dp

    fun dismissSmoothly(after: (() -> Unit)? = null) {
        scope.launch {
            runCatchingCancellable { sheetState.hide() }
        }.invokeOnCompletion {
            onDismiss()
            after?.invoke()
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
                .padding(start = 20.dp, end = 20.dp, top = 4.dp, bottom = 24.dp),
        ) {
            Row(
                Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "剪贴板详情",
                    color = AirInk,
                    fontSize = 16.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.weight(1f),
                )
                Text(
                    "${timeLabel(item.ts)} · ${raw.length} 字",
                    color = AirSub,
                    fontSize = 11.5.sp,
                )
            }
            Spacer(Modifier.height(14.dp))
            Box(
                Modifier
                    .fillMaxWidth()
                    .heightIn(max = maxTextHeight)
                    .clip(RoundedCornerShape(16.dp))
                    .background(Color(0xFFF8FAFC))
                    .border(1.dp, AirHairline, RoundedCornerShape(16.dp))
                    .verticalScroll(rememberScrollState())
                    .padding(14.dp),
            ) {
                SelectionContainer {
                    Text(
                        raw.ifBlank { "空剪贴板内容" },
                        color = if (raw.isBlank()) AirFaint else AirInk,
                        fontSize = 14.sp,
                        lineHeight = 22.sp,
                    )
                }
            }
            Spacer(Modifier.height(16.dp))
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                OutlinedButton(
                    onClick = { dismissSmoothly() },
                    modifier = Modifier
                        .weight(1f)
                        .height(44.dp),
                    shape = RoundedCornerShape(14.dp),
                ) {
                    Text("关闭", color = AirSub, fontSize = 14.sp)
                }
                Button(
                    onClick = {
                        onCopyAll()
                        dismissSmoothly()
                    },
                    modifier = Modifier
                        .weight(1f)
                        .height(44.dp),
                    shape = RoundedCornerShape(14.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = AirCharcoal,
                        contentColor = Color.White,
                    ),
                ) {
                    Text("复制全部", fontSize = 14.sp)
                }
            }
        }
    }
}

@Composable
private fun OutlineCopyIcon(
    tint: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        val strokeWidth = (w * 0.085f).coerceAtLeast(1.5f)
        val stroke = Stroke(width = strokeWidth, cap = StrokeCap.Round, join = StrokeJoin.Round)
        val r = CornerRadius(w * 0.12f, h * 0.12f)
        drawRoundRect(
            color = tint,
            topLeft = Offset(w * 0.34f, h * 0.34f),
            size = Size(w * 0.50f, h * 0.50f),
            cornerRadius = r,
            style = stroke,
        )
        val backPath = Path().apply {
            moveTo(w * 0.34f, h * 0.64f)
            lineTo(w * 0.24f, h * 0.64f)
            quadraticTo(w * 0.16f, h * 0.64f, w * 0.16f, h * 0.56f)
            lineTo(w * 0.16f, h * 0.24f)
            quadraticTo(w * 0.16f, h * 0.16f, w * 0.24f, h * 0.16f)
            lineTo(w * 0.56f, h * 0.16f)
            quadraticTo(w * 0.64f, h * 0.16f, w * 0.64f, h * 0.24f)
            lineTo(w * 0.64f, h * 0.34f)
        }
        drawPath(path = backPath, color = tint, style = stroke)
    }
}

@Composable
private fun MinimalPinIcon(
    tint: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        val stroke = Stroke(width = (w * 0.13f).coerceAtLeast(1.4f), cap = StrokeCap.Round, join = StrokeJoin.Round)
        val body = Path().apply {
            moveTo(w * 0.34f, h * 0.16f)
            lineTo(w * 0.78f, h * 0.44f)
            lineTo(w * 0.62f, h * 0.58f)
            lineTo(w * 0.56f, h * 0.72f)
            lineTo(w * 0.24f, h * 0.46f)
            lineTo(w * 0.34f, h * 0.34f)
            close()
        }
        drawPath(body, color = tint, style = stroke)
        drawLine(
            color = tint,
            start = Offset(w * 0.40f, h * 0.59f),
            end = Offset(w * 0.16f, h * 0.86f),
            strokeWidth = (w * 0.13f).coerceAtLeast(1.4f),
            cap = StrokeCap.Round,
        )
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun ImageFeedCard(
    item: FeedItem,
    preview: PreviewImage,
    onToast: (String) -> Unit,
    onTogglePin: (FeedItem) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var menu by remember(item.id) { mutableStateOf(false) }

    fun copyOriginal() {
        scope.launch {
            val ok = withContext(Dispatchers.IO) {
                runCatchingCancellable { copyImageToClipboard(context, item, preview) }.getOrDefault(false)
            }
            onToast(if (ok) "原图已复制" else "复制失败")
        }
    }

    Column(
        Modifier
            .fillMaxWidth()
            .airCard(),
    ) {
        Box(
            Modifier
                .fillMaxWidth()
                .height(210.dp)
                .combinedClickable(onClick = { copyOriginal() }, onLongClick = { menu = true }),
        ) {
            Image(
                bitmap = preview.bitmap.asImageBitmap(),
                contentDescription = item.title,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize(),
            )
            Box(
                Modifier
                    .align(Alignment.BottomStart)
                    .padding(10.dp)
                    .clip(RoundedCornerShape(7.dp))
                    .background(Color(0x99000000))
                    .padding(horizontal = 8.dp, vertical = 3.dp),
            ) {
                Text(
                    if (preview.width > 0 && preview.height > 0) {
                        "${preview.width} × ${preview.height}"
                    } else {
                        "图片"
                    },
                    color = Color.White,
                    fontSize = 10.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
            Row(
                Modifier
                    .align(Alignment.TopEnd)
                    .padding(10.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                CircleOverlayButton(
                    icon = Icons.Filled.ContentCopy,
                    description = "复制原图",
                    onClick = { copyOriginal() },
                )
                Box {
                    CircleOverlayButton(
                        icon = Icons.Filled.MoreVert,
                        description = "更多",
                        onClick = { menu = true },
                    )
                    FeedMenu(
                        expanded = menu,
                        onDismiss = { menu = false },
                        pinned = item.pinned,
                        onTogglePin = { onTogglePin(item) },
                        copyLabel = null,
                        onCopy = {},
                        onDelete = { onRequestDelete(item) },
                    )
                }
            }
        }
        Row(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 11.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                Icons.Filled.Image,
                contentDescription = null,
                tint = AirFaint,
                modifier = Modifier.size(14.dp),
            )
            Spacer(Modifier.width(8.dp))
            Text(
                item.title,
                color = AirInk,
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (item.pinned) {
                MinimalPinIcon(
                    tint = AirBlue,
                    modifier = Modifier
                        .padding(end = 4.dp)
                        .size(11.dp),
                )
            }
            Text("${sourceLabel(item)} · ${timeLabel(item.ts)}", color = AirFaint, fontSize = 10.sp)
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun FileFeedCard(
    item: FeedItem,
    onToast: (String) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
) {
    val context = LocalContext.current
    var menu by remember(item.id) { mutableStateOf(false) }

    fun open() {
        val path = item.path ?: return
        val intent = openLocal(context, path)
        if (intent == null) {
            onToast("无法打开文件")
        } else {
            runCatchingCancellable { context.startActivity(intent) }
                .onSuccess { onToast("正在打开") }
                .onFailure { onToast("无法打开文件") }
        }
    }

    Row(
        Modifier
            .fillMaxWidth()
            .airCard()
            .combinedClickable(onClick = { open() }, onLongClick = { menu = true })
            .padding(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .size(42.dp)
                .clip(RoundedCornerShape(13.dp))
                .background(Color(0xFFF1F5F9)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                Icons.Filled.InsertDriveFile,
                contentDescription = null,
                tint = AirSub,
                modifier = Modifier.size(20.dp),
            )
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(
                item.title,
                color = AirInk,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (!item.text.isNullOrBlank()) {
                Text(
                    item.text,
                    color = AirSub,
                    fontSize = 11.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
            Text(
                "${sourceLabel(item)} · ${timeLabel(item.ts)}",
                color = AirFaint,
                fontSize = 10.sp,
                modifier = Modifier.padding(top = 5.dp),
            )
        }
        MenuAnchor(expanded = menu, onToggle = { menu = it }, compact = true) {
            FeedMenu(
                expanded = menu,
                onDismiss = { menu = false },
                copyLabel = null,
                onCopy = {},
                onDelete = { onRequestDelete(item) },
                extraLabel = "打开文件",
                onExtra = { open() },
            )
        }
    }
}

@Composable
private fun EmptyFeed(categoryEmpty: Boolean) {
    Column(
        Modifier
            .fillMaxWidth()
            .padding(top = 26.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            Modifier
                .fillMaxWidth()
                .height(132.dp),
            contentAlignment = Alignment.Center,
        ) {
            Box(
                Modifier
                    .width(232.dp)
                    .height(96.dp)
                    .offset(x = (-14).dp, y = 12.dp)
                    .rotate(-5f)
                    .airCard(shape = RoundedCornerShape(18.dp), elevation = 3.dp, color = Color(0x8CFFFFFF)),
            )
            Box(
                Modifier
                    .width(232.dp)
                    .height(96.dp)
                    .offset(x = 12.dp, y = (-6).dp)
                    .rotate(4f)
                    .airCard(shape = RoundedCornerShape(18.dp), elevation = 2.dp, color = Color(0x66FFFFFF)),
            )
        }
        Spacer(Modifier.height(10.dp))
        Text(
            if (categoryEmpty) "该分类暂无记录" else "暂无同步记录",
            color = AirInk,
            fontSize = 14.sp,
            fontWeight = FontWeight.Medium,
        )
        Spacer(Modifier.height(4.dp))
        Text(
            "手机与电脑的内容会出现在这里",
            color = AirSub,
            fontSize = 12.sp,
        )
    }
}

// -- Feed building blocks ------------------------------------------------------------

@Composable
private fun MenuAnchor(
    expanded: Boolean,
    onToggle: (Boolean) -> Unit,
    compact: Boolean = false,
    menu: @Composable () -> Unit,
) {
    Box {
        Box(
            Modifier
                .size(if (compact) 32.dp else 34.dp)
                .clip(CircleShape)
                .clickable { onToggle(true) },
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                Icons.Filled.MoreVert,
                contentDescription = "更多操作",
                tint = AirFaint,
                modifier = Modifier.size(16.dp),
            )
        }
        menu()
    }
}

@Composable
private fun FeedMenu(
    expanded: Boolean,
    onDismiss: () -> Unit,
    pinned: Boolean? = null,
    onTogglePin: (() -> Unit)? = null,
    copyLabel: String?,
    onCopy: () -> Unit,
    onDelete: () -> Unit,
    extraLabel: String? = null,
    onExtra: () -> Unit = {},
) {
    DropdownMenu(
        expanded = expanded,
        onDismissRequest = onDismiss,
        shape = RoundedCornerShape(14.dp),
        containerColor = AirCard,
    ) {
        if (pinned != null && onTogglePin != null) {
            DropdownMenuItem(
                text = { Text(if (pinned) "取消置顶" else "置顶", fontSize = 13.sp, color = AirInk) },
                onClick = {
                    onDismiss()
                    onTogglePin()
                },
            )
        }
        extraLabel?.let { label ->
            DropdownMenuItem(
                text = { Text(label, fontSize = 13.sp, color = AirInk) },
                onClick = {
                    onDismiss()
                    onExtra()
                },
            )
        }
        copyLabel?.let { label ->
            DropdownMenuItem(
                text = { Text(label, fontSize = 13.sp, color = AirInk) },
                onClick = {
                    onDismiss()
                    onCopy()
                },
            )
        }
        DropdownMenuItem(
            text = { Text("删除", fontSize = 13.sp, color = AirDanger) },
            onClick = {
                onDismiss()
                onDelete()
            },
        )
    }
}

@Composable
private fun CircleOverlayButton(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    description: String,
    onClick: () -> Unit,
) {
    Box(
        Modifier
            .size(34.dp)
            .clip(CircleShape)
            .background(Color(0xE6FFFFFF))
            .clickable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, contentDescription = description, tint = AirInk, modifier = Modifier.size(16.dp))
    }
}

@Composable
private fun LinkBookmark(url: String, onToast: (String) -> Unit) {
    val context = LocalContext.current
    val host = runCatchingCancellable { Uri.parse(url).host }.getOrNull().orEmpty().ifBlank { "链接" }

    fun open() {
        val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url))
        val ok = runCatchingCancellable { context.startActivity(intent) }.isSuccess
        if (!ok) onToast("无法打开链接")
    }

    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(Color(0xFFF7F9FC))
            .border(1.dp, AirHairline, RoundedCornerShape(12.dp))
            .clickable { open() }
            .padding(11.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .size(34.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(AirBlueSoft),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                host.take(1).uppercase(Locale.getDefault()),
                color = AirBlue,
                fontSize = 14.sp,
                fontWeight = FontWeight.Bold,
            )
        }
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f)) {
            Text(
                host,
                color = AirInk,
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                url,
                color = AirSub,
                fontSize = 10.5.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Spacer(Modifier.width(8.dp))
        Box(
            Modifier
                .clip(PillShape)
                .background(AirBlue)
                .padding(horizontal = 12.dp, vertical = 6.dp),
        ) {
            Text("打开", color = Color.White, fontSize = 11.sp, fontWeight = FontWeight.Medium)
        }
    }
}

// -- File hero card ------------------------------------------------------------------

private data class PendingUploadChoice(
    val uri: Uri,
    val name: String,
    val sizeBytes: Long,
)

@Composable
private fun FileHeroCard(
    status: FfiStatus?,
    reconnecting: Boolean,
    onReconnect: () -> Unit,
    onPair: () -> Unit,
    onToast: (String) -> Unit,
    confirmLarge: ((() -> Unit)?) -> Unit,
    onZeroTraffic: (root: String, rel: String, name: String, reason: String, destRel: String?) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var expanded by remember { mutableStateOf(false) }
    var preparingUpload by remember { mutableStateOf<String?>(null) }
    var pendingChoice by remember { mutableStateOf<PendingUploadChoice?>(null) }
    val online = status?.peer?.online == true
    val paired = (status?.trustedPeers ?: 0u) > 0u
    val headerInteraction = remember { MutableInteractionSource() }
    val uploadInteraction = remember { MutableInteractionSource() }
    val density = LocalDensity.current
    val expandProgress by animateFloatAsState(
        targetValue = if (expanded) 1f else 0f,
        animationSpec = spring(dampingRatio = 0.86f, stiffness = 320f),
        label = "file-expand",
    )
    val clampedExpand = expandProgress.coerceIn(0f, 1f)
    val arrowRotation by animateFloatAsState(
        targetValue = if (expanded) 270f else 180f,
        animationSpec = spring(dampingRatio = 0.78f, stiffness = 320f),
        label = "file-arrow",
    )

    fun startPickedUpload(uri: Uri, name: String, sizeBytes: Long, forceRelay: Boolean) {
        if (status?.peer?.online != true) {
            expanded = true
            onToast("当前未连接电脑，请先确认连接")
            return
        }
        if (preparingUpload != null) {
            onToast("正在准备上一个文件，请稍候")
            return
        }
        val safeName = name.replace('/', '_')
        CoreHolder.clearTerminalTransfersFor(name)
        preparingUpload = name
        val shouldWarmupWfd = !forceRelay &&
            status?.channel != "lan" &&
            !NearbyLink.isWfdWarm() &&
            status?.wifiDirectActive != true &&
            (sizeBytes <= 0L || sizeBytes > CoreHolder.bluetoothLimitBytes())
        scope.launch {
            var stagedFile: File? = null
            var keepForRelay = false
            var uploadInvoked = false
            var warmupJob: kotlinx.coroutines.Job? = null
            try {
                runCatchingCancellable {
                    if (shouldWarmupWfd) {
                        // Start SoftAP warmup in parallel while the large file is being staged,
                        // instead of serializing copy time before AP creation + BSSID/SSID join.
                        warmupJob = launch(Dispatchers.IO) {
                            NearbyLink.prepareHighSpeed()
                        }
                    }
                    val copied = withContext(Dispatchers.IO) {
                        val dir = CoreHolder.transferStagingDir(context)
                        var candidate = File(dir, safeName)
                        var idx = 1
                        while (candidate.exists()) {
                            candidate = File(dir, "$idx-$safeName")
                            idx++
                        }
                        context.contentResolver.openInputStream(uri)?.use { input ->
                            candidate.outputStream().use { input.copyTo(it) }
                        }
                        candidate
                    }
                    stagedFile = copied
                    // Wait until the entire staging copy completes before clearing
                    // preparing state or invoking CoreHolder.upload.
                    preparingUpload = null
                    uploadInvoked = true
                    if (forceRelay) {
                        CoreHolder.uploadOverRelay("share", copied.name)
                    } else {
                        withContext(Dispatchers.IO) {
                            CoreHolder.clientOrNull()?.let { client ->
                                if (client.wifiDirectError()?.contains("请先打开手机 Wi-Fi") == true) {
                                    client.clearWifiDirectError()
                                }
                            }
                        }
                        CoreHolder.upload("share", copied.name)
                    }
                }.onFailure { failure ->
                    if (!forceRelay && CoreHolder.isZeroTrafficBlock(failure) && stagedFile != null) {
                        keepForRelay = true
                        onZeroTraffic(
                            "share",
                            stagedFile!!.name,
                            name,
                            CoreHolder.zeroTrafficReason(failure),
                            null,
                        )
                    } else if (!CoreHolder.isCancellation(failure)) {
                        onToast(CoreHolder.exceptionMessage(failure))
                    }
                }
            } finally {
                preparingUpload = null
                warmupJob?.cancel()
                if (shouldWarmupWfd && !uploadInvoked) {
                    CoreHolder.cancelWfdWait()
                }
                if (!keepForRelay) {
                    stagedFile?.let { file -> runCatching { file.delete() } }
                }
            }
        }
    }

    val uploadLauncher = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        uri ?: return@rememberLauncherForActivityResult
        if (status?.peer?.online != true) {
            expanded = true
            onToast("当前未连接电脑，请先确认连接")
            return@rememberLauncherForActivityResult
        }
        if (preparingUpload != null) {
            onToast("正在准备上一个文件，请稍候")
            return@rememberLauncherForActivityResult
        }
        val (name, sizeBytes) = queryFileMeta(context, uri)
        val wfdWarm = status?.channel == "wifi_direct" ||
            status?.wifiDirectActive == true ||
            NearbyLink.isWfdWarm()
        if (!wfdWarm && status?.channel != "lan" && sizeBytes > CoreHolder.bluetoothLimitBytes()) {
            pendingChoice = PendingUploadChoice(uri, name, sizeBytes)
        } else {
            startPickedUpload(uri, name, sizeBytes, forceRelay = false)
        }
    }

    Column(
        Modifier
            .fillMaxWidth()
            .airCard(shape = HeroShape, elevation = 9.dp, color = Color.Transparent)
            .background(
                Brush.linearGradient(listOf(AirCard, AirCardTint)),
                HeroShape,
            ),
    ) {
        Row(
            Modifier
                .fillMaxWidth()
                .airPressScale(headerInteraction)
                .clickable(
                    interactionSource = headerInteraction,
                    indication = null,
                ) {
                    expanded = !expanded
                }
                .padding(15.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                Modifier
                    .size(44.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(AirBlueBadge)
                    .border(1.dp, Color(0x142563EB), RoundedCornerShape(14.dp)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.Folder,
                    contentDescription = null,
                    tint = AirBlue,
                    modifier = Modifier.size(22.dp),
                )
            }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    "文件浏览与传输",
                    color = AirInk,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                val subtitleKey = when {
                    preparingUpload != null -> "prep"
                    expanded -> "open"
                    else -> "closed"
                }
                AnimatedContent(
                    targetState = subtitleKey,
                    transitionSpec = {
                        val slideDy = with(density) { 6.dp.roundToPx() }
                        val entering = targetState == "open"
                        val enter = fadeIn(tween(durationMillis = 150, delayMillis = 90)) +
                            slideInVertically(tween(durationMillis = 180, delayMillis = 70)) {
                                if (entering) -slideDy else slideDy
                            }
                        val exit = fadeOut(tween(durationMillis = 85)) +
                            slideOutVertically(tween(durationMillis = 90)) {
                                if (entering) slideDy else -slideDy
                            }
                        enter togetherWith exit
                    },
                    label = "file-subtitle",
                ) { mode ->
                    Text(
                        when (mode) {
                            "prep" -> "正在准备 ${preparingUpload?.take(18)}…"
                            "open" -> "点击收起"
                            else -> "在电脑与手机之间收发文件"
                        },
                        color = AirSub,
                        fontSize = 11.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
            }
            Box(
                Modifier
                    .size(38.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(AirCard)
                    .border(1.dp, AirHairline, RoundedCornerShape(12.dp))
                    .airPressScale(uploadInteraction)
                    .clickable(
                        interactionSource = uploadInteraction,
                        indication = null,
                    ) {
                        if (preparingUpload != null) {
                            onToast("正在准备上一个文件，请稍候")
                            return@clickable
                        }
                        if (online) {
                            if (!expanded) {
                                expanded = true
                            }
                            uploadLauncher.launch(arrayOf("*/*"))
                        } else {
                            expanded = true
                            onToast("当前未连接电脑，请先确认连接")
                        }
                    },
                contentAlignment = Alignment.Center,
            ) {
                if (preparingUpload != null) {
                    CircularProgressIndicator(
                        Modifier.size(16.dp),
                        strokeWidth = 1.8.dp,
                        color = AirBlue,
                    )
                } else {
                    Icon(
                        Icons.Filled.Upload,
                        contentDescription = "上传文件",
                        tint = AirBlue,
                        modifier = Modifier.size(18.dp),
                    )
                }
            }
            Spacer(Modifier.width(8.dp))
            Icon(
                Icons.Filled.ArrowBack,
                contentDescription = if (expanded) "收起" else "展开",
                tint = AirFaint,
                modifier = Modifier
                    .size(17.dp)
                    .rotate(arrowRotation),
            )
        }
        if (expanded || clampedExpand > 0.002f) {
            val contentAlpha = if (expanded) {
                ((clampedExpand - 0.12f) / 0.70f).coerceIn(0f, 1f)
            } else {
                clampedExpand.pow(1.6f).coerceIn(0f, 1f)
            }
            val contentSlideY = with(density) { 8.dp.toPx() } * (1f - clampedExpand)
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clipToBounds()
                    .layout { measurable, constraints ->
                        val placeable = measurable.measure(constraints)
                        val collapsedHeight = (placeable.height * clampedExpand).roundToInt().coerceAtLeast(0)
                        layout(placeable.width, collapsedHeight) {
                            placeable.placeRelative(0, 0)
                        }
                    }
                    .graphicsLayer {
                        alpha = contentAlpha
                        translationY = contentSlideY
                    },
            ) {
                if (online) {
                    FileBrowser(
                        modifier = Modifier.fillMaxWidth(),
                        channel = status?.channel,
                        online = online,
                        onToast = onToast,
                        onPickUpload = {
                            if (preparingUpload != null) {
                                onToast("正在准备上一个文件，请稍候")
                            } else {
                                uploadLauncher.launch(arrayOf("*/*"))
                            }
                        },
                        confirmLarge = confirmLarge,
                        onZeroTrafficDownload = { root, rel, name, reason, destRel ->
                            onZeroTraffic(root, rel, name, reason, destRel)
                        },
                    )
                } else {
                    FileOfflineNotice(
                        paired = paired,
                        reconnecting = reconnecting,
                        onReconnect = onReconnect,
                        onPair = onPair,
                    )
                }
            }
        }
    }

    pendingChoice?.let { choice ->
        TransferModeDialog(
            title = "选择发送方式",
            fileName = choice.name,
            sizeBytes = choice.sizeBytes,
            zeroTrafficDesc = "通过电脑临时热点高速传输，不消耗移动数据",
            relayTitle = "远程发送",
            relayDesc = "跳过热点，直接通过当前 iroh 网络发送（可能消耗流量）",
            onDismiss = { pendingChoice = null },
            onSelectZeroTraffic = {
                pendingChoice = null
                startPickedUpload(choice.uri, choice.name, choice.sizeBytes, forceRelay = false)
            },
            onSelectRelay = {
                pendingChoice = null
                startPickedUpload(choice.uri, choice.name, choice.sizeBytes, forceRelay = true)
            },
        )
    }
}

@Composable
private fun TransferModeDialog(
    title: String,
    fileName: String,
    sizeBytes: Long,
    zeroTrafficDesc: String,
    relayTitle: String,
    relayDesc: String,
    onDismiss: () -> Unit,
    onSelectZeroTraffic: () -> Unit,
    onSelectRelay: () -> Unit,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val wifiManager = remember(context) {
        context.applicationContext.getSystemService(WifiManager::class.java)
    }
    var wifiEnabled by remember {
        mutableStateOf(runCatching { wifiManager?.isWifiEnabled == true }.getOrDefault(false))
    }

    DisposableEffect(context, lifecycleOwner, wifiManager) {
        wifiEnabled = runCatching { wifiManager?.isWifiEnabled == true }.getOrDefault(false)
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context?, intent: Intent?) {
                val state = intent?.getIntExtra(
                    WifiManager.EXTRA_WIFI_STATE,
                    WifiManager.WIFI_STATE_UNKNOWN,
                )
                wifiEnabled = when (state) {
                    WifiManager.WIFI_STATE_ENABLED -> true
                    WifiManager.WIFI_STATE_DISABLED,
                    WifiManager.WIFI_STATE_DISABLING -> false
                    else -> runCatching { wifiManager?.isWifiEnabled == true }.getOrDefault(false)
                }
            }
        }
        val filter = IntentFilter(WifiManager.WIFI_STATE_CHANGED_ACTION)
        runCatching {
            ContextCompat.registerReceiver(
                context,
                receiver,
                filter,
                ContextCompat.RECEIVER_EXPORTED,
            )
        }
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                wifiEnabled = runCatching { wifiManager?.isWifiEnabled == true }.getOrDefault(false)
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            runCatching { context.unregisterReceiver(receiver) }
        }
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        shape = RoundedCornerShape(20.dp),
        containerColor = AirCard,
        title = {
            Column {
                Text(
                    title,
                    color = AirInk,
                    fontSize = 16.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    "${fileName}（${humanSize(sizeBytes)}）",
                    color = AirSub,
                    fontSize = 12.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 4.dp),
                )
            }
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Column(
                    Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(if (wifiEnabled) AirBlueBadge else Color(0xFFF4F7FB))
                        .border(
                            1.dp,
                            if (wifiEnabled) Color(0x332563EB) else AirHairline,
                            RoundedCornerShape(14.dp),
                        )
                        .then(if (wifiEnabled) Modifier.clickable(onClick = onSelectZeroTraffic) else Modifier)
                        .padding(14.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Box(
                            Modifier
                                .size(8.dp)
                                .clip(CircleShape)
                                .background(if (wifiEnabled) AirBlue else AirDanger),
                        )
                        Spacer(Modifier.width(8.dp))
                        Text(
                            "零流量直连",
                            color = if (wifiEnabled) AirInk else AirSub,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                    Text(
                        zeroTrafficDesc,
                        color = AirSub,
                        fontSize = 12.sp,
                        modifier = Modifier.padding(top = 4.dp),
                    )
                    if (!wifiEnabled) {
                        Text(
                            "请先打开手机 Wi-Fi（无需连接路由器）",
                            color = AirDanger,
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.padding(top = 6.dp),
                        )
                        OutlinedButton(
                            onClick = {
                                val panelIntent = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                                    Intent(Settings.Panel.ACTION_WIFI)
                                } else {
                                    Intent(Settings.ACTION_WIFI_SETTINGS)
                                }
                                runCatching {
                                    context.startActivity(panelIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                                }.onFailure {
                                    runCatching {
                                        context.startActivity(
                                            Intent(Settings.ACTION_WIFI_SETTINGS)
                                                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                                        )
                                    }
                                }
                            },
                            shape = PillShape,
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 0.dp),
                            modifier = Modifier
                                .padding(top = 8.dp)
                                .height(32.dp),
                        ) {
                            Text("打开 Wi-Fi 设置", fontSize = 12.sp, color = AirBlue)
                        }
                    }
                }

                Column(
                    Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(Color(0xFFF6F8FB))
                        .border(1.dp, AirHairline, RoundedCornerShape(14.dp))
                        .clickable(onClick = onSelectRelay)
                        .padding(14.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Box(
                            Modifier
                                .size(8.dp)
                                .clip(CircleShape)
                                .background(AirSub),
                        )
                        Spacer(Modifier.width(8.dp))
                        Text(
                            relayTitle,
                            color = AirInk,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                    Text(
                        relayDesc,
                        color = AirSub,
                        fontSize = 12.sp,
                        modifier = Modifier.padding(top = 4.dp),
                    )
                }
            }
        },
        confirmButton = {},
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text("取消", color = AirSub)
            }
        },
    )
}

@Composable
private fun FileOfflineNotice(
    paired: Boolean,
    reconnecting: Boolean,
    onReconnect: () -> Unit,
    onPair: () -> Unit,
) {
    Row(
        Modifier
            .fillMaxWidth()
            .padding(start = 15.dp, end = 15.dp, top = 4.dp, bottom = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .size(40.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(Color(0xFFF1F4F9))
                .border(1.dp, AirHairline, RoundedCornerShape(12.dp)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                Icons.Filled.Folder,
                contentDescription = null,
                tint = AirSub,
                modifier = Modifier.size(19.dp),
            )
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(
                "电脑待命中",
                color = AirInk,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                "连接电脑后可浏览和传输文件",
                color = AirSub,
                fontSize = 11.5.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(top = 2.dp),
            )
        }
        Spacer(Modifier.width(10.dp))
        OutlinedButton(
            onClick = { if (paired) onReconnect() else onPair() },
            enabled = !reconnecting,
            shape = PillShape,
            contentPadding = PaddingValues(horizontal = 13.dp, vertical = 0.dp),
            modifier = Modifier.height(36.dp),
        ) {
            Text(
                when {
                    reconnecting -> "重新连接中"
                    paired -> "重新连接"
                    else -> "配对电脑"
                },
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
            )
        }
    }
}

private fun friendlyRemoteRootLabel(root: FfiRemoteRoot): String {
    val id = root.id.lowercase()
    return when {
        id == "desktop" -> "桌面"
        id == "downloads" || id == "download" -> "下载"
        id == "documents" -> "文档"
        id == "pictures" -> "图片"
        id == "files" -> "应用目录"
        id == "storage" -> "内部存储"
        id.startsWith("drive-") -> {
            val letter = id.removePrefix("drive-").uppercase()
            if (letter.isNotEmpty()) "$letter:" else root.label
        }
        else -> root.label.ifBlank { root.id }
    }
}

@Composable
private fun FileBrowser(
    modifier: Modifier = Modifier,
    channel: String? = null,
    online: Boolean = true,
    onToast: (String) -> Unit,
    onPickUpload: () -> Unit,
    confirmLarge: ((() -> Unit)?) -> Unit,
    onZeroTrafficDownload: (root: String, rel: String, name: String, reason: String, destRel: String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var roots by remember { mutableStateOf<List<FfiRemoteRoot>>(emptyList()) }
    var rootId by remember { mutableStateOf<String?>(null) }
    var path by remember { mutableStateOf<List<String>>(emptyList()) }
    var entries by remember { mutableStateOf<List<FfiEntry>>(emptyList()) }
    var loading by remember { mutableStateOf(false) }
    var grid by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var pendingDelete by remember { mutableStateOf<FfiEntry?>(null) }
    var pendingDownloadChoice by remember { mutableStateOf<FfiEntry?>(null) }
    var reloadKey by remember { mutableIntStateOf(0) }
    var prevOnline by remember { mutableStateOf(online) }
    var prevChannel by remember { mutableStateOf(channel) }

    LaunchedEffect(online, channel) {
        val recovered = (online && !prevOnline) || (online && channel != prevChannel && channel != "standby")
        prevOnline = online
        prevChannel = channel
        if (recovered && error != null && !loading) {
            reloadKey++
        }
    }

    LaunchedEffect(rootId, path, reloadKey) {
        loading = true
        error = null
        if (roots.isEmpty()) {
            val rootsRes = runCatchingCancellable { CoreHolder.remoteRoots() }
            val loadedRoots = rootsRes.getOrElse {
                error = CoreHolder.exceptionMessage(it)
                loading = false
                return@LaunchedEffect
            }
            roots = loadedRoots.filterNot { it.id == "outbox" || it.id == "share" }
        }
        val currentRoot = rootId
        if (currentRoot == null) {
            loading = false
            return@LaunchedEffect
        }
        runCatchingCancellable { CoreHolder.listDir(currentRoot, path.joinToString("/")) }
            .onSuccess { list ->
                entries = list.sortedWith(compareByDescending<FfiEntry> { it.isDir }.thenBy { it.name.lowercase() })
            }
            .onFailure { error = CoreHolder.exceptionMessage(it) }
        loading = false
    }

    fun startDownload(entry: FfiEntry, forceRelay: Boolean) {
        val currentRoot = rootId ?: return
        val rel = (path + entry.name).joinToString("/")
        val execute = {
            CoreHolder.clearTerminalTransfersFor(entry.name)
            scope.launch {
                runCatchingCancellable {
                    if (forceRelay) {
                        CoreHolder.downloadOverRelay(currentRoot, rel, entry.name)
                    } else {
                        CoreHolder.download(currentRoot, rel, entry.name)
                    }
                }.onFailure { failure ->
                    if (!forceRelay && CoreHolder.isZeroTrafficBlock(failure)) {
                        onZeroTrafficDownload(
                            currentRoot,
                            rel,
                            entry.name,
                            CoreHolder.zeroTrafficReason(failure),
                            entry.name,
                        )
                    } else if (!CoreHolder.isCancellation(failure)) {
                        onToast(CoreHolder.exceptionMessage(failure))
                    }
                }
            }
        }
        val large = entry.size > (50L * 1024 * 1024).toULong()
        if (forceRelay && large && isMobileData(context) && AppSettings.get(context).confirmMobileData) {
            confirmLarge { execute() }
        } else {
            execute()
        }
    }

    fun download(entry: FfiEntry) {
        val wfdWarm = channel == "wifi_direct" || NearbyLink.isWfdWarm()
        if (!wfdWarm && channel != "lan" && entry.size.toLong() > CoreHolder.bluetoothLimitBytes()) {
            pendingDownloadChoice = entry
        } else {
            startDownload(entry, forceRelay = false)
        }
    }

    fun copyImage(entry: FfiEntry) {
        val currentRoot = rootId ?: return
        CoreHolder.clearTerminalTransfersFor(entry.name)
        scope.launch {
            runCatchingCancellable {
                val saved = CoreHolder.download(currentRoot, (path + entry.name).joinToString("/"), entry.name)
                val bytes = File(saved).readBytes()
                ClipboardBridge.writeRemoteImage(context, bytes)
                onToast("原图已复制到剪贴板")
            }.onFailure { failure ->
                if (!CoreHolder.isCancellation(failure)) {
                    onToast(CoreHolder.exceptionMessage(failure))
                }
            }
        }
    }
    fun delete(entry: FfiEntry) {
        val currentRoot = rootId ?: return
        scope.launch {
            runCatchingCancellable {
                CoreHolder.deleteRemote(currentRoot, (path + entry.name).joinToString("/"))
                entries = entries.filterNot { it.name == entry.name }
                onToast("已删除 ${entry.name}")
            }.onFailure { onToast(CoreHolder.exceptionMessage(it)) }
        }
    }

    val activeRoot = roots.firstOrNull { it.id == rootId }
    val canStepUp = path.isNotEmpty() || rootId != null

    Column(modifier) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 6.dp, end = 6.dp, top = 4.dp, bottom = 2.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .clickable(enabled = canStepUp) {
                        if (path.isNotEmpty()) {
                            path = path.dropLast(1)
                        } else if (rootId != null) {
                            rootId = null
                        }
                    },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.ArrowBack,
                    contentDescription = "返回上一级",
                    tint = if (canStepUp) AirSub else Color(0xFFCBD5E1),
                    modifier = Modifier.size(17.dp),
                )
            }
            LazyRow(
                Modifier.weight(1f),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                item {
                    Text(
                        "全部目录",
                        color = if (rootId == null) AirInk else AirSub,
                        fontSize = 12.sp,
                        fontWeight = if (rootId == null) FontWeight.SemiBold else FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .clickable {
                                rootId = null
                                path = emptyList()
                            }
                            .padding(horizontal = 4.dp, vertical = 4.dp),
                    )
                }
                if (activeRoot != null) {
                    item {
                        Text(">", color = AirFaint, fontSize = 11.sp, modifier = Modifier.padding(horizontal = 2.dp))
                        Text(
                            friendlyRemoteRootLabel(activeRoot),
                            color = if (path.isEmpty()) AirInk else AirSub,
                            fontSize = 12.sp,
                            fontWeight = if (path.isEmpty()) FontWeight.SemiBold else FontWeight.Medium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier
                                .clip(RoundedCornerShape(6.dp))
                                .clickable { path = emptyList() }
                                .padding(horizontal = 4.dp, vertical = 4.dp),
                        )
                    }
                    itemsIndexed(path) { idx, segment ->
                        val isLast = idx == path.lastIndex
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(">", color = AirFaint, fontSize = 11.sp, modifier = Modifier.padding(horizontal = 2.dp))
                            Text(
                                segment,
                                color = if (isLast) AirInk else AirSub,
                                fontSize = 12.sp,
                                fontWeight = if (isLast) FontWeight.SemiBold else FontWeight.Medium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .clickable { path = path.take(idx + 1) }
                                    .padding(horizontal = 4.dp, vertical = 4.dp),
                            )
                        }
                    }
                }
            }
            Box(
                Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .clickable(enabled = !loading) {
                        if (rootId == null) roots = emptyList()
                        reloadKey++
                    },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.Refresh,
                    contentDescription = "刷新",
                    tint = AirSub,
                    modifier = Modifier.size(16.dp),
                )
            }
            Box(
                Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .clickable { grid = !grid },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    if (grid) Icons.Filled.List else Icons.Filled.GridView,
                    contentDescription = "切换视图",
                    tint = AirSub,
                    modifier = Modifier.size(17.dp),
                )
            }
            Box(
                Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .clickable(onClick = onPickUpload),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.Upload,
                    contentDescription = "上传",
                    tint = AirSub,
                    modifier = Modifier.size(17.dp),
                )
            }
        }
        when {
            loading -> Box(
                Modifier
                    .fillMaxWidth()
                    .height(90.dp),
                contentAlignment = Alignment.Center,
            ) {
                CircularProgressIndicator(Modifier.size(22.dp), strokeWidth = 2.dp, color = AirSub)
            }

            error != null -> {
                val rawErr = error ?: ""
                val retryLabel = if (rawErr.isBlank() || rawErr == "操作失败，请重试") {
                    "操作失败，点击重试"
                } else {
                    "$rawErr，点击重试"
                }
                Box(
                    Modifier
                        .fillMaxWidth()
                        .height(80.dp)
                        .clip(RoundedCornerShape(14.dp))
                        .clickable(enabled = !loading) { reloadKey++ },
                    contentAlignment = Alignment.Center,
                ) {
                    Row(
                        modifier = Modifier
                            .clip(PillShape)
                            .background(Color(0xFFF4F7FB))
                            .border(1.dp, AirHairline, PillShape)
                            .padding(horizontal = 14.dp, vertical = 7.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Icon(
                            Icons.Filled.Refresh,
                            contentDescription = "重试",
                            tint = AirBlue,
                            modifier = Modifier.size(14.dp),
                        )
                        Text(retryLabel, color = AirSub, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                    }
                }
            }

            rootId == null -> {
                val quickOrder = remember { listOf("desktop", "downloads", "download", "documents") }
                val shortcuts = remember(roots) {
                    quickOrder.mapNotNull { id -> roots.firstOrNull { it.id.equals(id, ignoreCase = true) } }
                }
                val drivesAndDirs = remember(roots) {
                    val drives = roots.filter { it.id.startsWith("drive-", ignoreCase = true) }
                    if (drives.isNotEmpty()) drives
                    else roots.filterNot { r -> quickOrder.any { it.equals(r.id, ignoreCase = true) } }.ifEmpty { roots }
                }
                Column(Modifier.fillMaxWidth().padding(bottom = 8.dp)) {
                    if (shortcuts.isNotEmpty()) {
                        LazyRow(
                            Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 14.dp, vertical = 6.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            items(shortcuts, key = { it.id }) { shortcut ->
                                Box(
                                    Modifier
                                        .clip(PillShape)
                                        .background(Color(0xFFF1F5F9))
                                        .border(1.dp, AirHairline, PillShape)
                                        .clickable {
                                            rootId = shortcut.id
                                            path = emptyList()
                                        }
                                        .padding(horizontal = 13.dp, vertical = 6.dp),
                                ) {
                                    Text(
                                        friendlyRemoteRootLabel(shortcut),
                                        color = AirInk,
                                        fontSize = 11.5.sp,
                                        fontWeight = FontWeight.Medium,
                                    )
                                }
                            }
                        }
                    }
                    if (drivesAndDirs.isEmpty()) {
                        Box(
                            Modifier.fillMaxWidth().height(80.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text("没有可用目录", color = AirFaint, fontSize = 12.sp)
                        }
                    } else {
                        LazyColumn(
                            Modifier
                                .fillMaxWidth()
                                .heightIn(min = 100.dp, max = 260.dp),
                        ) {
                            items(drivesAndDirs, key = { it.id }) { item ->
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clickable {
                                            rootId = item.id
                                            path = emptyList()
                                        }
                                        .padding(horizontal = 14.dp, vertical = 10.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Icon(
                                        Icons.Filled.Folder,
                                        contentDescription = null,
                                        tint = AirBlue,
                                        modifier = Modifier.size(19.dp),
                                    )
                                    Spacer(Modifier.width(12.dp))
                                    Text(
                                        friendlyRemoteRootLabel(item),
                                        color = AirInk,
                                        fontSize = 13.5.sp,
                                        fontWeight = FontWeight.Medium,
                                        modifier = Modifier.weight(1f),
                                    )
                                    Text(
                                        if (item.id.startsWith("drive-", ignoreCase = true)) "本地磁盘" else "文件夹",
                                        color = AirFaint,
                                        fontSize = 11.sp,
                                    )
                                }
                            }
                        }
                    }
                }
            }

            entries.isEmpty() -> Box(
                Modifier
                    .fillMaxWidth()
                    .height(80.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text("空目录", color = AirFaint, fontSize = 12.sp)
            }

            grid -> LazyVerticalGrid(
                columns = GridCells.Fixed(3),
                modifier = Modifier
                    .fillMaxWidth()
                    .height(300.dp),
                contentPadding = PaddingValues(start = 10.dp, end = 10.dp, bottom = 10.dp),
            ) {
                items(entries, key = { it.name }) { entry ->
                    GridEntry(
                        entry = entry,
                        rootId = rootId!!,
                        rel = (path + entry.name).joinToString("/"),
                        onClick = {
                            if (entry.isDir) path = path + entry.name else download(entry)
                        },
                        onCopy = { copyImage(entry) },
                        onDelete = { pendingDelete = entry },
                    )
                }
            }

            else -> LazyColumn(
                Modifier
                    .fillMaxWidth()
                    .height(300.dp),
                contentPadding = PaddingValues(bottom = 8.dp),
            ) {
                items(entries, key = { it.name }) { entry ->
                    ListEntry(
                        entry = entry,
                        rootId = rootId!!,
                        rel = (path + entry.name).joinToString("/"),
                        onClick = {
                            if (entry.isDir) path = path + entry.name else download(entry)
                        },
                        onCopy = { copyImage(entry) },
                        onDelete = { pendingDelete = entry },
                    )
                }
            }
        }
    }

    pendingDownloadChoice?.let { entry ->
        TransferModeDialog(
            title = "选择下载方式",
            fileName = entry.name,
            sizeBytes = entry.size.toLong(),
            zeroTrafficDesc = "通过电脑临时热点高速下载，不消耗移动数据",
            relayTitle = "远程下载",
            relayDesc = "跳过热点，直接通过当前网络或中继下载（可能消耗流量）",
            onDismiss = { pendingDownloadChoice = null },
            onSelectZeroTraffic = {
                pendingDownloadChoice = null
                startDownload(entry, forceRelay = false)
            },
            onSelectRelay = {
                pendingDownloadChoice = null
                startDownload(entry, forceRelay = true)
            },
        )
    }

    pendingDelete?.let { entry ->
        AlertDialog(
            onDismissRequest = { pendingDelete = null },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text("删除 ${entry.name}？", color = AirInk, fontSize = 15.sp, fontWeight = FontWeight.SemiBold) },
            text = { Text("将从电脑端移除该文件。", color = AirSub, fontSize = 13.sp) },
            confirmButton = {
                Button(
                    onClick = {
                        pendingDelete = null
                        delete(entry)
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = AirDanger),
                ) { Text("删除") }
            },
            dismissButton = { TextButton(onClick = { pendingDelete = null }) { Text("取消", color = AirSub) } },
        )
    }
}

@Composable
private fun ListEntry(
    entry: FfiEntry,
    rootId: String,
    rel: String,
    onClick: () -> Unit,
    onCopy: () -> Unit,
    onDelete: () -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (entry.isImage) {
            Thumbnail(rootId, rel)
        } else {
            Box(
                Modifier
                    .size(40.dp)
                    .clip(RoundedCornerShape(11.dp))
                    .background(Color(0xFFF4F7FB)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    if (entry.isDir) Icons.Filled.Folder else Icons.Filled.InsertDriveFile,
                    contentDescription = null,
                    tint = if (entry.isDir) AirSub else AirFaint,
                    modifier = Modifier.size(19.dp),
                )
            }
        }
        Spacer(Modifier.width(11.dp))
        Column(Modifier.weight(1f)) {
            Text(entry.name, color = AirInk, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (!entry.isDir) {
                Text(humanSize(entry.size.toLong()), color = AirFaint, fontSize = 10.5.sp)
            }
        }
        if (entry.isImage) {
            Box(
                Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .clickable(onClick = onCopy),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.ContentCopy,
                    contentDescription = "复制原图",
                    tint = AirSub,
                    modifier = Modifier.size(15.dp),
                )
            }
        }
        Box {
            Box(
                Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .clickable { menu = true },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.MoreVert,
                    contentDescription = "更多",
                    tint = AirFaint,
                    modifier = Modifier.size(15.dp),
                )
            }
            DropdownMenu(
                expanded = menu,
                onDismissRequest = { menu = false },
                shape = RoundedCornerShape(14.dp),
                containerColor = AirCard,
            ) {
                DropdownMenuItem(
                    text = { Text("下载", fontSize = 13.sp, color = AirInk) },
                    onClick = { menu = false; onClick() },
                )
                if (entry.isImage) {
                    DropdownMenuItem(
                        text = { Text("复制原图", fontSize = 13.sp, color = AirInk) },
                        onClick = { menu = false; onCopy() },
                    )
                }
                DropdownMenuItem(
                    text = { Text("删除", fontSize = 13.sp, color = AirDanger) },
                    onClick = { menu = false; onDelete() },
                )
            }
        }
    }
}

@Composable
private fun GridEntry(
    entry: FfiEntry,
    rootId: String,
    rel: String,
    onClick: () -> Unit,
    onCopy: () -> Unit,
    onDelete: () -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    Column(
        modifier = Modifier
            .padding(4.dp)
            .clip(RoundedCornerShape(12.dp))
            .background(Color(0x66FFFFFF))
            .clickable(onClick = onClick)
            .padding(4.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            Modifier
                .fillMaxWidth()
                .height(84.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(Color(0xFFF4F7FB)),
            contentAlignment = Alignment.Center,
        ) {
            when {
                entry.isDir -> Icon(
                    Icons.Filled.Folder,
                    contentDescription = null,
                    tint = AirSub,
                    modifier = Modifier.size(28.dp),
                )

                entry.isImage -> Thumbnail(rootId, rel, Modifier.fillMaxSize())
                else -> Icon(
                    Icons.Filled.InsertDriveFile,
                    contentDescription = null,
                    tint = AirFaint,
                    modifier = Modifier.size(28.dp),
                )
            }
        }
        Text(
            entry.name,
            color = AirInk,
            fontSize = 11.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(top = 4.dp),
        )
        Box {
            Box(
                Modifier
                    .size(30.dp)
                    .clip(CircleShape)
                    .clickable { menu = true },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.MoreVert,
                    contentDescription = "更多",
                    tint = AirFaint,
                    modifier = Modifier.size(14.dp),
                )
            }
            DropdownMenu(
                expanded = menu,
                onDismissRequest = { menu = false },
                shape = RoundedCornerShape(14.dp),
                containerColor = AirCard,
            ) {
                DropdownMenuItem(
                    text = { Text("下载", fontSize = 13.sp, color = AirInk) },
                    onClick = { menu = false; onClick() },
                )
                if (entry.isImage) {
                    DropdownMenuItem(
                        text = { Text("复制原图", fontSize = 13.sp, color = AirInk) },
                        onClick = { menu = false; onCopy() },
                    )
                }
                DropdownMenuItem(
                    text = { Text("删除", fontSize = 13.sp, color = AirDanger) },
                    onClick = { menu = false; onDelete() },
                )
            }
        }
    }
}

@Composable
private fun Thumbnail(rootId: String, rel: String, modifier: Modifier = Modifier.size(40.dp)) {
    // Remote thumbnails are cached by root/relative path for this session.
    var bitmap by remember(rootId, rel) { mutableStateOf<Bitmap?>(null) }
    LaunchedEffect(rootId, rel) {
        runCatchingCancellable { ThumbCache.thumbnail(rootId, rel) }.onSuccess { bitmap = it }
    }
    val bmp = bitmap
    if (bmp != null) {
        Image(
            bitmap = bmp.asImageBitmap(),
            contentDescription = null,
            contentScale = ContentScale.Crop,
            modifier = modifier.clip(RoundedCornerShape(10.dp)),
        )
    } else {
        Box(
            modifier
                .clip(RoundedCornerShape(10.dp))
                .background(Color(0xFFF4F7FB)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(Icons.Filled.Image, contentDescription = null, tint = AirFaint, modifier = Modifier.size(17.dp))
        }
    }
}

/** Bounded in-memory thumbnail cache keyed by root/relative path. */
private object ThumbCache {
    private val map = object : LruCache<String, Bitmap>(8 * 1024) {
        override fun sizeOf(key: String, value: Bitmap): Int =
            (value.allocationByteCount / 1024).coerceAtLeast(1)
    }

    suspend fun thumbnail(rootId: String, rel: String): Bitmap? {
        val key = "$rootId/$rel"
        map.get(key)?.let { return it }
        return runCatchingCancellable {
            val bytes = CoreHolder.thumbnail(rootId, rel)
            withContext(Dispatchers.IO) {
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.also { map.put(key, it) }
            }
        }.getOrNull()
    }
}

// -- Transfer pill -------------------------------------------------------------------

@Composable
private fun TransferPill(
    transfers: List<FfiTransfer>,
    channel: String?,
    channelLabel: String?,
    wfdWaiting: Boolean,
    wifiDirectActive: Boolean,
    relayTransferActive: Boolean,
    modifier: Modifier = Modifier,
    onAction: (String, FfiTransferAction) -> Unit,
    onRequestCancel: (FfiTransfer) -> Unit,
    onDismiss: (String) -> Unit,
    onOpenHistory: (String) -> Unit = {},
) {
    val activeDataLabel = when {
        relayTransferActive && !wifiDirectActive && channel != "lan" ->
            channelLabel?.takeIf { it == "远程 P2P" || it == "中继" } ?: "远程通道"
        wifiDirectActive || channel == "wifi_direct" -> "Wi-Fi 直连"
        channel == "lan" -> "局域网"
        channel == "bluetooth" -> "远程通道"
        else -> channelLabel?.trim()?.takeIf { it.isNotEmpty() } ?: "远程通道"
    }
    Column(
        modifier = modifier
            .fillMaxWidth()
            .airCard(shape = RoundedCornerShape(20.dp), elevation = 12.dp)
            .animateContentSize(animationSpec = tween(180))
            .padding(horizontal = 14.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        transfers.forEach { t ->
            androidx.compose.runtime.key(t.transferId) {
                val failed = t.state.equals("failed", ignoreCase = true)
                val cancelled = t.state.equals("cancelled", ignoreCase = true)
                val completed = t.state.equals("completed", ignoreCase = true)
                val paused = t.state.equals("paused", ignoreCase = true)
                val terminal = failed || cancelled || completed
                val total = t.total.toLong()
                val transferred = t.transferred.toLong()
                val progress = when {
                    completed -> 1f
                    total > 0L -> (transferred.toFloat() / total.toFloat()).coerceIn(0f, 1f)
                    else -> 0f
                }
                val preparing = !terminal && !paused && transferred == 0L
                val tint = when {
                    failed -> AirDanger
                    completed -> AirGreen
                    cancelled -> AirSub
                    else -> AirBlue
                }
                val badge = when {
                    failed -> Color(0xFFFEF2F2)
                    completed -> Color(0xFFECFDF5)
                    cancelled -> Color(0xFFF1F5F9)
                    else -> AirBlueSoft
                }

                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .then(
                            if (completed) {
                                Modifier.clickable { onOpenHistory(t.direction) }
                            } else {
                                Modifier
                            },
                        ),
                    verticalAlignment = Alignment.Top,
                ) {
                    Box(
                        Modifier
                            .size(34.dp)
                            .clip(CircleShape)
                            .background(badge),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            if (t.direction == "send") Icons.Filled.Upload else Icons.Filled.Download,
                            contentDescription = null,
                            tint = tint,
                            modifier = Modifier.size(16.dp),
                        )
                    }
                    Spacer(Modifier.width(10.dp))
                    Column(Modifier.weight(1f)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                t.name,
                                color = AirInk,
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.Medium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f),
                            )
                            Spacer(Modifier.width(8.dp))
                            Text(
                                when {
                                    failed -> "失败"
                                    cancelled -> "已取消"
                                    completed -> "已完成"
                                    preparing -> "准备中"
                                    else -> "${(progress * 100).toInt()}%"
                                },
                                color = tint,
                                fontSize = 11.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                        Spacer(Modifier.height(6.dp))
                        if (preparing) {
                            LinearProgressIndicator(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .height(4.dp),
                                color = tint,
                                trackColor = AirTrack,
                                strokeCap = StrokeCap.Round,
                            )
                        } else {
                            LinearProgressIndicator(
                                progress = { progress },
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .height(4.dp),
                                color = if (cancelled) AirFaint else tint,
                                trackColor = AirTrack,
                                strokeCap = StrokeCap.Round,
                            )
                        }
                        Spacer(Modifier.height(4.dp))
                        Text(
                            when {
                                failed -> CoreHolder.transferErrorMessage(t)
                                cancelled -> if (transferred > 0L && total > 0L) {
                                    "已取消 · ${humanSize(transferred)} / ${humanSize(total)}"
                                } else {
                                    "已取消"
                                }
                                completed -> (if (t.direction == "send") "已发送" else "已接收") +
                                    " · ${humanSize(total)} · 点击查看传输记录"
                                paused -> "已暂停 · ${humanSize(transferred)} / ${humanSize(total)}"
                                preparing -> if (!relayTransferActive && (wfdWaiting || wifiDirectActive || (channel != "lan" && total > CoreHolder.bluetoothLimitBytes()))) {
                                    "正在建立高速通道 · Wi-Fi 直连"
                                } else {
                                    "正在建立传输通道 · $activeDataLabel"
                                }
                                else -> (if (t.direction == "send") "发送中" else "接收中") +
                                    " · $activeDataLabel" +
                                    " · ${humanSize(transferred)} / ${humanSize(total)}"
                            },
                            color = if (failed) AirDanger else if (completed) AirGreen else AirFaint,
                            fontSize = 10.sp,
                        )
                        if (activeDataLabel == "中继" && !terminal) {
                            Text(
                                "中继通道速度较慢，建议两台设备连接同一 Wi-Fi",
                                color = AirSub,
                                fontSize = 9.5.sp,
                                modifier = Modifier.padding(top = 3.dp),
                            )
                        }
                    }
                    Spacer(Modifier.width(6.dp))
                    if (terminal) {
                        Box(
                            Modifier
                                .size(34.dp)
                                .clip(CircleShape)
                                .background(Color(0xFFF4F7FB))
                                .clickable { onDismiss(t.transferId) },
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                Icons.Filled.Close,
                                contentDescription = "关闭",
                                tint = AirSub,
                                modifier = Modifier.size(15.dp),
                            )
                        }
                    } else {
                        Box(
                            Modifier
                                .size(34.dp)
                                .clip(CircleShape)
                                .background(Color(0xFFF4F7FB))
                                .clickable {
                                    if (paused) {
                                        onAction(t.transferId, FfiTransferAction.RESUME)
                                    } else {
                                        onAction(t.transferId, FfiTransferAction.PAUSE)
                                    }
                                },
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                if (paused) Icons.Filled.PlayArrow else Icons.Filled.Pause,
                                contentDescription = if (paused) "续传" else "暂停",
                                tint = AirSub,
                                modifier = Modifier.size(15.dp),
                            )
                        }
                        Spacer(Modifier.width(6.dp))
                        Box(
                            Modifier
                                .size(34.dp)
                                .clip(CircleShape)
                                .background(Color(0xFFF4F7FB))
                                .clickable { onRequestCancel(t) },
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                Icons.Filled.Close,
                                contentDescription = "取消",
                                tint = AirSub,
                                modifier = Modifier.size(15.dp),
                            )
                        }
                    }
                }
            }
        }
    }
}

// -- Feed text intelligence ----------------------------------------------------------

private val CodeOnly = Regex("^\\s*(\\d{4,6})\\s*$")
private val CodeKeyword = Regex("验证码|校验码|动态码|verification code", RegexOption.IGNORE_CASE)
private val AnyCode = Regex("(?<!\\d)(\\d{4,6})(?!\\d)")
private val UrlOnly = Regex("^https?://\\S+$", RegexOption.IGNORE_CASE)

private fun extractCode(text: String): String? {
    val trimmed = text.trim()
    if (trimmed.isEmpty()) return null
    CodeOnly.find(trimmed)?.let { return it.groupValues[1] }
    if (CodeKeyword.containsMatchIn(trimmed)) {
        return AnyCode.find(trimmed)?.groupValues?.get(1)
    }
    return null
}

private fun singleUrl(text: String): String? {
    val trimmed = text.trim()
    if (trimmed.isEmpty() || trimmed.contains('\n')) return null
    return trimmed.takeIf { UrlOnly.matches(it) }
}

private fun cleanNotificationTitle(raw: String): String {
    var title = raw.trim()
    listOf("通知 · ", "通知·", "通知：", "通知:").forEach { prefix ->
        if (title.startsWith(prefix)) title = title.removePrefix(prefix).trim()
    }
    val looksLikePackage = Regex("^[a-zA-Z][a-zA-Z0-9_]*(\\.[a-zA-Z0-9_]+)+$").matches(title)
    return when {
        title.isBlank() -> "通知"
        looksLikePackage -> "应用通知"
        else -> title
    }
}

private fun appTint(key: String): Pair<Color, Color> {
    val k = key.lowercase(Locale.getDefault())
    return when {
        listOf("微信", "wechat", "weixin", "tencent.mm").any { k.contains(it) } ->
            Color(0xFFE6F7EC) to Color(0xFF15A34A)

        listOf("短信", "sms", "mms", "信息", "messaging").any { k.contains(it) } ->
            Color(0xFFE7F0FE) to AirBlue

        listOf("外卖", "美团", "饿了么", "meituan", "eleme").any { k.contains(it) } ->
            Color(0xFFFDF3DC) to Color(0xFFB45309)

        else -> Color(0xFFF1F5F9) to AirSub
    }
}

private fun sourceLabel(item: FeedItem): String = if (item.source == "phone") "手机" else "电脑"

private fun timeLabel(ts: Long): String {
    val then = Calendar.getInstance().apply { timeInMillis = ts }
    val now = Calendar.getInstance()
    val sameDay = then.get(Calendar.YEAR) == now.get(Calendar.YEAR) &&
        then.get(Calendar.DAY_OF_YEAR) == now.get(Calendar.DAY_OF_YEAR)
    val pattern = if (sameDay) "HH:mm" else "MM-dd HH:mm"
    return SimpleDateFormat(pattern, Locale.getDefault()).format(Date(ts))
}

// -- Image preview decoding ----------------------------------------------------------

private data class PreviewImage(val bitmap: Bitmap, val width: Int, val height: Int)

private object FeedImageCache {
    private val maxKb = ((Runtime.getRuntime().maxMemory() / 1024L).toInt() / 8)
        .coerceIn(8 * 1024, 32 * 1024)

    private val previews = object : LruCache<String, PreviewImage>(maxKb) {
        override fun sizeOf(key: String, value: PreviewImage): Int =
            (value.bitmap.allocationByteCount / 1024).coerceAtLeast(1)
    }

    private val icons = object : LruCache<String, ImageBitmap>(4 * 1024) {
        override fun sizeOf(key: String, value: ImageBitmap): Int =
            ((value.width * value.height * 4) / 1024).coerceAtLeast(1)
    }

    fun preview(key: String): PreviewImage? = previews.get(key)
    fun putPreview(key: String, image: PreviewImage) { previews.put(key, image) }
    fun icon(key: String): ImageBitmap? = icons.get(key)
    fun putIcon(key: String, image: ImageBitmap) { icons.put(key, image) }
}

private val ImageExtensions = setOf("png", "jpg", "jpeg", "webp", "gif", "bmp", "heic", "heif")

private fun isImagePath(path: String): Boolean =
    path.substringAfterLast('.', "").lowercase(Locale.getDefault()) in ImageExtensions

private fun sampleSize(width: Int, height: Int, target: Int): Int {
    var sample = 1
    var w = width
    var h = height
    while (w / 2 >= target || h / 2 >= target) {
        w /= 2
        h /= 2
        sample *= 2
    }
    return sample.coerceAtLeast(1)
}

/** Decodes a `data:image/...;base64,...` URL into a downsampled preview. */
private fun decodeDataUrlPreview(dataUrl: String): PreviewImage? = runCatchingCancellable {
    val comma = dataUrl.indexOf(',')
    if (comma <= 0) return@runCatchingCancellable null
    val meta = dataUrl.substring(0, comma)
    val payload = dataUrl.substring(comma + 1)
    val bytes = if (meta.contains("base64", ignoreCase = true)) {
        Base64.decode(payload, Base64.DEFAULT)
    } else {
        Uri.decode(payload).toByteArray()
    }
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    val options = BitmapFactory.Options().apply {
        inSampleSize = sampleSize(bounds.outWidth.coerceAtLeast(1), bounds.outHeight.coerceAtLeast(1), 1400)
    }
    val bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options) ?: return@runCatchingCancellable null
    PreviewImage(
        bitmap = bitmap,
        width = if (bounds.outWidth > 0) bounds.outWidth else bitmap.width,
        height = if (bounds.outHeight > 0) bounds.outHeight else bitmap.height,
    )
}.getOrNull()

private fun decodeFilePreview(path: String): PreviewImage? = runCatchingCancellable {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(path, bounds)
    if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return@runCatchingCancellable null
    val options = BitmapFactory.Options().apply {
        inSampleSize = sampleSize(bounds.outWidth, bounds.outHeight, 1400)
    }
    val bitmap = BitmapFactory.decodeFile(path, options) ?: return@runCatchingCancellable null
    PreviewImage(bitmap = bitmap, width = bounds.outWidth, height = bounds.outHeight)
}.getOrNull()

@Composable
private fun rememberPreviewImage(item: FeedItem): PreviewImage? {
    val cacheKey = remember(item.id, item.preview, item.path) {
        "${item.id}:${item.preview?.hashCode() ?: 0}:${item.path.orEmpty()}"
    }
    val state = produceState<PreviewImage?>(
        initialValue = remember(cacheKey) { FeedImageCache.preview(cacheKey) },
        cacheKey,
    ) {
        FeedImageCache.preview(cacheKey)?.let {
            value = it
            return@produceState
        }
        val loaded = withContext(Dispatchers.IO) {
            when {
                !item.preview.isNullOrBlank() -> decodeDataUrlPreview(item.preview)
                item.path != null && isImagePath(item.path) && File(item.path).exists() ->
                    decodeFilePreview(item.path)
                else -> null
            }
        }
        if (loaded != null) FeedImageCache.putPreview(cacheKey, loaded)
        value = loaded
    }
    return state.value
}

@Composable
private fun rememberNotificationImage(id: String, index: Int, url: String): PreviewImage? {
    val cacheKey = remember(id, index, url) {
        "notif:$id:$index:${url.hashCode()}"
    }
    val state = produceState<PreviewImage?>(
        initialValue = remember(cacheKey) { FeedImageCache.preview(cacheKey) },
        cacheKey,
    ) {
        FeedImageCache.preview(cacheKey)?.let {
            value = it
            return@produceState
        }
        val loaded = withContext(Dispatchers.IO) { decodeDataUrlPreview(url) }
        if (loaded != null) FeedImageCache.putPreview(cacheKey, loaded)
        value = loaded
    }
    return state.value
}

private fun saveNotificationImages(context: Context, item: FeedItem, onToast: (String) -> Unit) {
    var saved = 0
    item.images.forEachIndexed { index, url ->
        val comma = url.indexOf(',')
        if (comma <= 0) return@forEachIndexed
        val meta = url.substring(0, comma)
        val payload = url.substring(comma + 1)
        val bytes = runCatching {
            if (meta.contains("base64", ignoreCase = true)) {
                Base64.decode(payload, Base64.DEFAULT)
            } else {
                Uri.decode(payload).toByteArray()
            }
        }.getOrNull() ?: return@forEachIndexed
        val format = meta.substringAfter("data:image/", "png").substringBefore(';')
        val extension = if (format == "jpeg") "jpg" else format
        val name = "AirLoom_${System.currentTimeMillis()}_${index + 1}.$extension"
        if (ClipboardBridge.saveImage(context, bytes, format, name) != null) saved += 1
    }
    onToast(if (saved > 0) "已保存 $saved 张图片到相册" else "保存图片失败")
}

private fun copyImageToClipboard(context: Context, item: FeedItem, preview: PreviewImage?): Boolean =
    runCatchingCancellable {
        val path = item.path
        if (path != null && File(path).exists()) {
            val bytes = File(path).readBytes()
            val format = normalizeImageFormat(path.substringAfterLast('.', "png"))
            ClipboardBridge.writeRemoteImage(context, bytes, format) != null
        } else {
            val bitmap = preview?.bitmap ?: return@runCatchingCancellable false
            val out = ByteArrayOutputStream()
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
            ClipboardBridge.writeRemoteImage(context, out.toByteArray(), "png") != null
        }
    }.getOrDefault(false)

private fun normalizeImageFormat(ext: String): String = when (ext.lowercase(Locale.getDefault())) {
    "jpg", "jpeg" -> "jpeg"
    "webp" -> "webp"
    "bmp" -> "bmp"
    "gif" -> "gif"
    else -> "png"
}

// -- Platform helpers ----------------------------------------------------------------

private fun queryFileMeta(context: Context, uri: Uri): Pair<String, Long> {
    var name: String? = null
    var size = -1L
    runCatchingCancellable {
        context.contentResolver.query(
            uri,
            arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE),
            null,
            null,
            null,
        )?.use { c ->
            if (c.moveToFirst()) {
                val nameIdx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (nameIdx >= 0) name = c.getString(nameIdx)
                val sizeIdx = c.getColumnIndex(OpenableColumns.SIZE)
                if (sizeIdx >= 0 && !c.isNull(sizeIdx)) size = c.getLong(sizeIdx)
            }
        }
    }
    if (size <= 0L) {
        runCatchingCancellable {
            context.contentResolver.openAssetFileDescriptor(uri, "r")?.use { afd ->
                if (afd.length > 0L) size = afd.length
            }
        }
    }
    return (name ?: "upload-${System.currentTimeMillis()}") to size.coerceAtLeast(0L)
}

private fun copyText(context: Context, text: String) {
    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    cm.setPrimaryClip(ClipData.newPlainText("AirLoom", text))
}

private fun openLocal(context: Context, path: String): Intent? = runCatchingCancellable {
    val file = File(path)
    val uri = androidx.core.content.FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
    Intent(Intent.ACTION_VIEW).apply {
        setDataAndType(uri, context.contentResolver.getType(uri) ?: "*/*")
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
    }
}.getOrNull()

private fun isMobileData(context: Context): Boolean = runCatchingCancellable {
    val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
    caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) && !caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
}.getOrDefault(false)
