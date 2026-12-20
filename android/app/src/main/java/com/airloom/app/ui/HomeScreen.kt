package com.airloom.app.ui

import android.content.BroadcastReceiver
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
import android.util.Base64
import android.util.LruCache
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.togetherWith
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.expandVertically
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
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
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Android
import androidx.compose.material.icons.filled.ArrowBack
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.ChevronRight
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.DesktopWindows
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.ExpandLess
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.GridView
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.InsertDriveFile
import androidx.compose.material.icons.filled.List
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Storage
import androidx.compose.material.icons.filled.Upload
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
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
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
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
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.toSize
import androidx.compose.ui.util.lerp
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.zIndex
import kotlin.math.abs
import kotlin.math.pow
import kotlin.math.roundToInt
import com.airloom.app.data.AppSettings
import com.airloom.app.data.FeedItem
import com.airloom.app.data.normalizeChannelLabel
import com.airloom.app.sync.AppIconCache
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.LinkPresentation
import com.airloom.app.sync.LinkRoute
import com.airloom.app.sync.NearbyLink
import com.airloom.app.ui.components.AirLoomBouncyIconButton
import com.airloom.app.ui.components.AirLoomDialog
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirBlueBadge
import com.airloom.app.ui.theme.AirBlueSoft
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirCardTint
import com.airloom.app.ui.theme.AirCanvas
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
import com.airloom.app.ui.theme.CardRadius
import com.airloom.app.ui.theme.CardShape
import com.airloom.app.ui.theme.Gutter
import com.airloom.app.ui.theme.HeroShape
import com.airloom.app.ui.theme.PillShape
import com.airloom.app.ui.theme.airCard
import com.airloom.app.util.SystemSettingsNavigator
import com.airloom.app.util.humanSize
import com.airloom.app.util.runCatchingCancellable
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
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
    trustedPeerName: String? = null,
    feed: List<FeedItem>,
    contentPadding: PaddingValues,
    fileManager: FileManagerHostController,
    onOpenSettings: () -> Unit,
    onSettingsBounds: (Rect) -> Unit = {},
    onSettingsCoords: (LayoutCoordinates) -> Unit = {},
    settingsButtonHidden: Boolean = false,
    onPair: () -> Unit,
    reconnecting: Boolean = false,
    reconnectFailed: Boolean = false,
    onReconnect: () -> Unit,
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    // Status capsule and transfer card render from this one immutable snapshot.
    val uiState by CoreHolder.uiState.collectAsState()
    val status = uiState.status
    val link = uiState.link
    val wfdWaiting = uiState.wfdWaiting
    val filters = remember { listOf("剪贴板", "全部", "通知") }
    var filter by remember { mutableStateOf("全部") }
    var pendingConfirm by remember { mutableStateOf<(() -> Unit)?>(null) }
    var pendingDelete by remember { mutableStateOf<FeedItem?>(null) }
    var pendingRelay by remember { mutableStateOf<PendingRelay?>(null) }
    var preparingUpload by remember { mutableStateOf<String?>(null) }
    var pendingFileChoice by remember { mutableStateOf<PendingUploadChoice?>(null) }

    fun startPickedUploads(
        files: List<PickedUpload>,
        forceRelay: Boolean,
        forceWfd: Boolean = false,
    ) {
        if (files.isEmpty()) return
        if (status?.peer?.online != true) {
            onToast("当前未连接电脑，请先确认连接")
            return
        }
        if (preparingUpload != null) {
            onToast("正在准备上一个文件，请稍候")
            return
        }
        val displayName = if (files.size == 1) files[0].name else "${files[0].name} 等 ${files.size} 个文件"
        files.forEach { CoreHolder.clearTerminalTransfersFor(it.name) }
        // The click handler returns immediately after these two state writes so
        // Compose can render the preparing state / WFD dialog on the next frame.
        preparingUpload = displayName
        val forcedWfd = forceWfd && !forceRelay
        var localWaitToken: Long? = if (forcedWfd) CoreHolder.beginLocalWfdWait() else null
        scope.launch {
            var uploadInvoked = false
            var warmupJob: kotlinx.coroutines.Deferred<Boolean>? = null
            var shouldWarmupWfd = false
            var activeFile = files.first()
            try {
                runCatchingCancellable {
                    // Every binder/FFI touch stays off the main thread.
                    val setup = withContext(Dispatchers.IO) {
                        CoreHolder.refreshStatus()
                        val live = CoreHolder.status.value
                        val liveChannel = live?.channel ?: status?.channel
                        val onWifi = isOnWifi(context)
                        val wfdWarm = liveChannel == "wifi_direct" ||
                            live?.wifiDirectActive == true ||
                            NearbyLink.isWfdWarm()
                        val nearFieldData = isDirectLanChannel(liveChannel) ||
                            liveChannel == "wifi_direct" ||
                            liveChannel == "bluetooth"
                        val shouldWarmup = forcedWfd || (!forceRelay &&
                            !onWifi &&
                            !isDirectLanChannel(liveChannel) &&
                            liveChannel != "wifi_direct" &&
                            liveChannel != "bluetooth" &&
                            !wfdWarm &&
                            live?.wifiDirectActive != true)
                        UploadSetupSnapshot(liveChannel, shouldWarmup, nearFieldData)
                    }
                    shouldWarmupWfd = setup.shouldWarmupWfd
                    if (!forceRelay && !setup.nearFieldData) {
                        scope.launch(Dispatchers.IO) { CoreHolder.wakeFileChannel() }
                    }
                    if (shouldWarmupWfd) {
                        warmupJob = async(Dispatchers.IO) {
                            NearbyLink.prepareHighSpeed(forced = forcedWfd)
                        }
                        val warmupAccepted = warmupJob?.await() == true
                        val token = localWaitToken
                        val cancelledNow = { token != null && !CoreHolder.isLocalWfdWaitCurrent(token) }
                        val waitStartedNanos = System.nanoTime()
                        val ready = warmupAccepted &&
                            NearbyLink.awaitHostTunnelReady(forced = forcedWfd, cancelled = cancelledNow)
                        if (cancelledNow()) {
                            throw CancellationException("用户已取消局部直连")
                        }
                        val waitMs = (System.nanoTime() - waitStartedNanos) / 1_000_000L
                        android.util.Log.i(
                            "AirLoomUpload",
                            "host tunnel wait warmupAccepted=$warmupAccepted ready=$ready forced=$forcedWfd after ${waitMs}ms, source=content-uri name=$displayName size=${files.sumOf { it.sizeBytes }}",
                        )
                    }
                    localWaitToken?.let { CoreHolder.endLocalWfdWait(it); localWaitToken = null }
                    preparingUpload = null
                    uploadInvoked = true
                    for (file in files) {
                        activeFile = file
                        val safeName = file.name.replace('/', '_')
                        val route = when {
                            forceRelay -> "iroh"
                            forcedWfd -> "wifi_direct"
                            else -> "auto"
                        }
                        if (!forceRelay) {
                            withContext(Dispatchers.IO) {
                                CoreHolder.clientOrNull()?.let { client ->
                                    if (client.wifiDirectError()?.contains("请先打开手机 Wi-Fi") == true) {
                                        client.clearWifiDirectError()
                                    }
                                }
                            }
                        }
                        val sendStartedNanos = System.nanoTime()
                        val transferId = CoreHolder.uploadContentUri(
                            context,
                            file.uri,
                            safeName,
                            file.sizeBytes,
                            route = route,
                        )
                        val sendMs = (System.nanoTime() - sendStartedNanos) / 1_000_000L
                        android.util.Log.i(
                            "AirLoomUpload",
                            "upload returned $transferId after ${sendMs}ms for $safeName route=$route",
                        )
                    }
                }.onFailure { failure ->
                    val safeName = activeFile.name.replace('/', '_')
                    android.util.Log.w(
                        "AirLoomUpload",
                        "upload failed for ${activeFile.name} (size=${activeFile.sizeBytes}, wfdWarmup=$shouldWarmupWfd, forced=$forcedWfd): ${failure.message}",
                    )
                    if (!forceRelay && CoreHolder.isZeroTrafficBlock(failure)) {
                        pendingRelay = PendingRelay(
                            root = "share",
                            rel = safeName,
                            name = activeFile.name,
                            reason = CoreHolder.zeroTrafficReason(failure),
                            destRel = null,
                            diagnostic = CoreHolder.zeroTrafficDiagnostic(failure),
                            sourceUri = activeFile.uri,
                            sizeBytes = activeFile.sizeBytes,
                        )
                    } else if (!CoreHolder.isCancellation(failure)) {
                        onToast(CoreHolder.exceptionMessage(failure))
                    }
                }
            } finally {
                preparingUpload = null
                localWaitToken?.let { CoreHolder.endLocalWfdWait(it) }
                warmupJob?.cancel()
                if (shouldWarmupWfd && !uploadInvoked) {
                    CoreHolder.cancelWfdWait()
                }
            }
        }
    }

    val uploadLauncher = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isEmpty()) return@rememberLauncherForActivityResult
        if (status?.peer?.online != true) {
            onToast("当前未连接电脑，请先确认连接")
            return@rememberLauncherForActivityResult
        }
        if (preparingUpload != null) {
            onToast("正在准备上一个文件，请稍候")
            return@rememberLauncherForActivityResult
        }
        // Give immediate feedback on the main thread; metadata lookup runs on IO.
        preparingUpload = uris.firstOrNull()
            ?.lastPathSegment
            ?.substringAfterLast('/')
            ?.take(18)
            ?: "文件"
        scope.launch {
            val prepared = try {
                withContext(Dispatchers.IO) {
                    val picked = uris.map { uri ->
                        val (name, sizeBytes) = queryFileMeta(context, uri)
                        PickedUpload(uri, name, sizeBytes)
                    }
                    picked to CoreHolder.bluetoothLimitBytes()
                }
            } catch (cancelled: CancellationException) {
                preparingUpload = null
                throw cancelled
            } catch (failure: Throwable) {
                preparingUpload = null
                onToast("无法读取所选文件")
                return@launch
            }
            val (files, limitBytes) = prepared
            val liveStatus = CoreHolder.status.value ?: status
            val liveChannel = liveStatus?.channel
            val lanDirect = liveStatus?.localLanOnline == true ||
                isDirectLanChannel(liveChannel) ||
                liveChannel == "wifi_direct"
            val bluetoothConnected = liveStatus?.bleConnected == true || liveChannel == "bluetooth"
            val hasLargeFile = files.any { it.sizeBytes > limitBytes }
            val needsChoice = !lanDirect && (!bluetoothConnected || hasLargeFile)
            preparingUpload = null
            if (needsChoice) {
                pendingFileChoice = PendingUploadChoice(files)
            } else {
                startPickedUploads(files, forceRelay = false)
            }
        }
    }

    val triggerFileUpload: () -> Unit = {
        if (preparingUpload != null) {
            onToast("正在准备上一个文件，请稍候")
        } else if (status?.peer?.online != true) {
            onToast("当前未连接电脑，请先确认连接")
        } else {
            uploadLauncher.launch(arrayOf("*/*"))
        }
    }

    // 文件管理页已提升到窗口根层渲染，这里同步最新状态与回调。
    SideEffect {
        fileManager.preparingUpload = preparingUpload
        fileManager.onPickUpload = triggerFileUpload
        fileManager.confirmLarge = { action -> pendingConfirm = action }
        fileManager.onZeroTrafficDownload = { root, rel, name, reason, diagnostic, destRel ->
            pendingRelay = PendingRelay(
                root = root,
                rel = rel,
                name = name,
                reason = reason,
                destRel = destRel,
                diagnostic = diagnostic,
                sourceUri = null,
                sizeBytes = 0L,
            )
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
    val expandedNotificationGroups = remember { mutableStateMapOf<String, Boolean>() }

    // The feed is one ordered data source. A filter only selects a subset;
    // it never swaps LazyColumn implementations.
    val orderedFeed = remember(feed) {
        feed.filterNot { it.kind == "file" }.sortedByDescending { it.ts }
    }
    fun sideFor(item: FeedItem): Float = if (item.kind == "notification") 1f else -1f

    val shownEntries = remember(orderedFeed, filter) {
        buildFeedEntries(orderedFeed, filter)
    }
    // 分组降为单条或消失后清理展开态，保证下次重新聚合时默认折叠。
    LaunchedEffect(orderedFeed) {
        val multiKeys = buildFeedEntries(orderedFeed, "通知")
            .filter { it.isNotificationGroup }
            .mapNotNull { it.appKey }
            .toSet()
        expandedNotificationGroups.keys.retainAll(multiKeys)
    }

    fun commitFilter(next: String) {
        if (next == filter) return
        val nextEntries = buildFeedEntries(orderedFeed, next)
        val keep = nextEntries.flatMap { it.items }.mapTo(HashSet()) { it.id }
        // Snapshot visible exits before changing the filter. Their y is frozen
        // and they are removed from the main list in the same frame.
        val leaving = shownEntries.flatMap { it.items }.filter { it.id !in keep }.mapNotNull { item ->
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
            .graphicsLayer {
                val p = fileManager.drawerProgress.value.coerceIn(0f, 1f)
                // 底层主页始终常驻可见（alpha 恒为 1），仅随抽屉进度轻微退让至 0.97f。
                alpha = 1f
                val s = 1f - 0.03f * p
                scaleX = s
                scaleY = s
            }
            .pointerInput(fileManager.open) {
                if (fileManager.open) return@pointerInput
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
            verticalArrangement = Arrangement.Top,
        ) {
            item {
                Box(Modifier.padding(bottom = CardGap)) {
                    TopIsland(
                        status = status,
                        link = link,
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
            }
            item {
                Box(
                    Modifier
                        .padding(bottom = CardGap),
                ) {
                    FileQuickCard(
                        preparingUpload = preparingUpload,
                        onOpenBrowser = {
                            fileManager.open = true
                        },
                        onSendFile = triggerFileUpload,
                    )
                }
            }
            item {
                Box(Modifier.padding(bottom = CardGap)) {
                    FilterSegments(filter, onFilter = ::commitFilter, nudgePx = blankNudge)
                }
            }
            if (shownEntries.isEmpty()) {
                item { EmptyFeed(categoryEmpty = orderedFeed.isNotEmpty()) }
            } else {
                itemsIndexed(shownEntries, key = { _, entry -> entry.key }) { index, entry ->
                    val gapAfter = if (index == shownEntries.lastIndex) 0.dp else CardGap
                    Box(
                        Modifier
                            .padding(bottom = gapAfter)
                            .animateItem(
                                placementSpec = spring(dampingRatio = 0.71f, stiffness = 420f),
                                fadeInSpec = null,
                                fadeOutSpec = null,
                            ),
                    ) {
                        if (entry.isNotificationGroup) {
                            val appKey = entry.appKey.orEmpty()
                            val expanded = expandedNotificationGroups[appKey] == true
                            NotificationGroupCard(
                                entry = entry,
                                expanded = expanded,
                                onToggleExpand = { expandedNotificationGroups[appKey] = !expanded },
                                onToast = onToast,
                                onRequestDelete = { pendingDelete = it },
                                onBounds = { item, bounds -> cardBounds[item.id] = bounds },
                                onSwipeDelete = { item, dragX, velocityX ->
                                    deleteFeed(item, dragX, velocityX)
                                },
                            )
                        } else {
                            val item = entry.items.first()
                            FeedEntry(
                                item = item,
                                direction = sideFor(item),
                                onBounds = { bounds -> cardBounds[item.id] = bounds },
                                onToast = onToast,
                                onRequestDelete = { pendingDelete = it },
                                onSwipeDelete = { dragX, velocityX -> deleteFeed(item, dragX, velocityX) },
                            )
                        }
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
    }

    pendingConfirm?.let { action ->
        AirLoomDialog(
            onDismissRequest = { pendingConfirm = null },
            title = "使用移动数据继续？",
            confirmText = "继续",
            onConfirm = {
                pendingConfirm = null
                action()
            },
        ) {
            Text("当前处于移动数据网络，继续将消耗流量。", color = AirSub, fontSize = 13.sp)
        }
    }

    pendingDelete?.let { item ->
        AirLoomDialog(
            onDismissRequest = { pendingDelete = null },
            title = "删除这条记录？",
            confirmText = "删除",
            onConfirm = {
                pendingDelete = null
                deleteFeed(item, 0f, 0f)
            },
        ) {
            Text(
                "只会从手机的活动流中移除，不会影响电脑上的文件。",
                color = AirSub,
                fontSize = 13.sp,
            )
        }
    }

    pendingRelay?.let { pending ->
        val isDownload = pending.destRel != null
        fun cleanupPendingStaging() {
            if (!isDownload && pending.sourceUri == null && pending.root == "share") {
                CoreHolder.deleteStagedFile(pending.rel)
            }
        }
        AirLoomDialog(
            onDismissRequest = {
                pendingRelay = null
                cleanupPendingStaging()
            },
            title = if (isDownload) "无法零流量下载" else "无法零流量发送",
            confirmText = if (isDownload) "改用中继下载" else "改用中继发送",
            onConfirm = {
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
                            runCatchingCancellable {
                                val sourceUri = pending.sourceUri
                                if (sourceUri != null) {
                                    CoreHolder.uploadContentUri(
                                        context,
                                        sourceUri,
                                        pending.name,
                                        pending.sizeBytes,
                                        route = "iroh",
                                    )
                                } else {
                                    CoreHolder.uploadOverRelay(pending.root, pending.rel)
                                }
                            }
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
            dismissText = "取消",
        ) {
            val currentContext = LocalContext.current
            val relayAction = if (isDownload) "改用中继下载" else "改用中继发送"
            val networkHint = if (isMobileData(currentContext)) "（可能消耗移动数据）" else "（将经由中继通道）"
            var detailsExpanded by remember(pending) { mutableStateOf(false) }
            val diagnostic = pending.diagnostic.ifBlank { pending.reason }
            Column(Modifier.fillMaxWidth()) {
                Text(
                    "${pending.reason}\n\n是否${relayAction}${networkHint}「${pending.name}」？",
                    color = AirSub,
                    fontSize = 13.sp,
                    lineHeight = 20.sp,
                )
                Spacer(Modifier.height(6.dp))
                Text(
                    if (detailsExpanded) "收起详情" else "查看详情",
                    color = AirSub.copy(alpha = 0.72f),
                    fontSize = 11.sp,
                    lineHeight = 16.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(6.dp))
                        .clickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null,
                        ) { detailsExpanded = !detailsExpanded }
                        .padding(vertical = 4.dp),
                )
                AnimatedVisibility(
                    visible = detailsExpanded,
                    enter = fadeIn(tween(160)) + expandVertically(tween(180)),
                    exit = fadeOut(tween(100)) + shrinkVertically(tween(150)),
                ) {
                    Text(
                        diagnostic,
                        color = AirSub.copy(alpha = 0.80f),
                        fontSize = 11.5.sp,
                        lineHeight = 17.sp,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(top = 4.dp),
                    )
                }
            }
        }
    }

    if (wfdWaiting) {
        AirLoomDialog(
            onDismissRequest = { CoreHolder.cancelWfdWait() },
            title = "正在准备近场直连零流量通道…",
            confirmText = "取消",
            onConfirm = {
                CoreHolder.cancelWfdWait()
                onToast("已取消传输")
            },
            dismissText = null,
        ) {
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
        }
    }

    pendingFileChoice?.let { choice ->
        TransferModeDialog(
            title = "选择发送方式",
            fileName = choice.displayName,
            sizeBytes = choice.totalSizeBytes,
            zeroTrafficTitle = "Wi-Fi Direct（零流量近场直连）",
            zeroTrafficDesc = "通过电脑临时热点高速直传，不消耗移动数据",
            relayTitle = "远程直连（走当前网络 / Iroh P2P）",
            relayDesc = "不启动热点，直接通过当前 Iroh 网络发送（可能消耗流量）",
            onDismiss = { pendingFileChoice = null },
            onSelectZeroTraffic = {
                pendingFileChoice = null
                startPickedUploads(choice.files, forceRelay = false, forceWfd = true)
            },
            onSelectRelay = {
                pendingFileChoice = null
                startPickedUploads(choice.files, forceRelay = true)
            },
        )
    }
}

// -- Top floating island -------------------------------------------------------------

@Composable
private fun TopIsland(
    status: FfiStatus?,
    link: LinkPresentation,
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
            link = link,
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
    link: LinkPresentation,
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
    // The badge is the same immutable route projection consumed by TransferPill.
    // It never infers near-field from file size or a pending warm-up request.
    val side = if (showSpinner || showFailed || !online) "" else link.topBadge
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

private fun notificationGroupKey(item: FeedItem): String =
    item.packageName?.takeIf { it.isNotBlank() }
        ?: item.appName?.takeIf { it.isNotBlank() }
        ?: "unknown"

private fun notificationAppLabel(item: FeedItem): String =
    item.appName?.takeIf { it.isNotBlank() } ?: cleanNotificationTitle(item.title)

/** One rendered feed unit: a clipboard card or one app's notification group. */
private data class FeedDisplayEntry(
    val key: String,
    val appKey: String?,
    val appName: String,
    val items: List<FeedItem>,
) {
    val isNotificationGroup: Boolean
        get() = appKey != null && items.size > 1 && items.first().kind == "notification"
}

/**
 * Groups notifications by app (newest first inside each group). Clipboard cards
 * stay single entries. Groups are placed by their newest notification and
 * nothing is pinned.
 */
private fun buildFeedEntries(items: List<FeedItem>, filter: String): List<FeedDisplayEntry> {
    val sorted = items.filterNot { it.kind == "file" }.sortedByDescending { it.ts }
    if (filter == "剪贴板") {
        return sorted.filter { it.kind == "clipboard" }.map { item ->
            FeedDisplayEntry(key = item.id, appKey = null, appName = "", items = listOf(item))
        }
    }
    val notificationEntries = sorted
        .filter { it.kind == "notification" }
        .groupBy { notificationGroupKey(it) }
        .map { (appKey, group) ->
            val ordered = group.sortedByDescending { it.ts }
            FeedDisplayEntry(
                key = "notif:$appKey",
                appKey = appKey,
                appName = notificationAppLabel(ordered.first()),
                items = ordered,
            )
        }
        .sortedByDescending { it.items.first().ts }
    if (filter == "通知") return notificationEntries
    val clipboardEntries = sorted
        .filter { it.kind == "clipboard" }
        .map { item -> FeedDisplayEntry(key = item.id, appKey = null, appName = "", items = listOf(item)) }
    return (clipboardEntries + notificationEntries).sortedByDescending { it.items.first().ts }
}

@Composable
private fun NotificationGroupCard(
    entry: FeedDisplayEntry,
    expanded: Boolean,
    onToggleExpand: () -> Unit,
    onToast: (String) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
    onBounds: (FeedItem, Rect) -> Unit,
    onSwipeDelete: (FeedItem, Float, Float) -> Unit,
) {
    val latest = entry.items.first()
    val count = entry.items.size
    val extraItems = remember(entry.items) { entry.items.drop(1) }
    val density = LocalDensity.current
    Column(modifier = Modifier.fillMaxWidth()) {
        // 首条卡片在展开/收起期间始终原位锚定；数量胶囊位于卡片内部右侧。
        FeedEntry(
            item = latest,
            direction = 1f,
            onBounds = { bounds -> onBounds(latest, bounds) },
            onToast = onToast,
            onRequestDelete = onRequestDelete,
            onSwipeDelete = { dragX, velocityX -> onSwipeDelete(latest, dragX, velocityX) },
            onCardTap = if (expanded) null else onToggleExpand,
            trailingBadge = {
                if (expanded) {
                    NotificationCollapsePill(onClick = onToggleExpand)
                } else {
                    NotificationCountPill(count)
                }
            },
        )
        // 其余通知严格垂直向下依次展开：顶部锚定撑开 + 8dp 舒展位移 + 20ms 错峰淡入，无任何横向滑动。
        extraItems.forEachIndexed { index, item ->
            androidx.compose.runtime.key(item.id) {
                AnimatedVisibility(
                    visible = expanded,
                    enter = expandVertically(
                        animationSpec = spring<IntSize>(dampingRatio = 0.74f, stiffness = 380f),
                        expandFrom = Alignment.Top,
                    ) + fadeIn(
                        animationSpec = tween<Float>(durationMillis = 190, delayMillis = index * 20),
                    ) + slideInVertically(
                        animationSpec = spring<IntOffset>(dampingRatio = 0.76f, stiffness = 400f),
                        initialOffsetY = { with(density) { 8.dp.roundToPx() } },
                    ),
                    exit = shrinkVertically(
                        animationSpec = spring<IntSize>(dampingRatio = 0.82f, stiffness = 420f),
                        shrinkTowards = Alignment.Top,
                    ) + fadeOut(
                        animationSpec = tween<Float>(durationMillis = 140),
                    ) + slideOutVertically(
                        animationSpec = tween<IntOffset>(durationMillis = 180),
                        targetOffsetY = { with(density) { 8.dp.roundToPx() } },
                    ),
                ) {
                    Box(
                        Modifier.padding(
                            top = if (index == 0) 6.dp else 0.dp,
                            bottom = if (index == extraItems.lastIndex) 0.dp else 6.dp,
                        ),
                    ) {
                        FeedEntry(
                            item = item,
                            // 展开项不再做左右侧滑入，完全由垂直展开动画接管。
                            direction = 0f,
                            onBounds = { bounds -> onBounds(item, bounds) },
                            onToast = onToast,
                            onRequestDelete = onRequestDelete,
                            onSwipeDelete = { dragX, velocityX -> onSwipeDelete(item, dragX, velocityX) },
                        )
                    }
                }
            }
        }
    }
}

/** 折叠态数量标注：纯浅灰中性胶囊（#F1F3F6 底 + 深灰字），不使用红色。 */
@Composable
private fun NotificationCountPill(count: Int) {
    Box(
        Modifier
            .clip(PillShape)
            .background(Color(0xFFF1F3F6))
            .padding(horizontal = 9.dp, vertical = 5.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = "$count 条",
            color = Color(0xFF475569),
            fontSize = 10.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
        )
    }
}

/** 展开态顶部简洁「收起」按钮，复用首条卡片右侧胶囊位置，避免首条卡片发生位移。 */
@Composable
private fun NotificationCollapsePill(onClick: () -> Unit) {
    Row(
        Modifier
            .clip(PillShape)
            .background(Color(0xFFF1F3F6))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick,
            )
            .padding(start = 9.dp, end = 7.dp, top = 5.dp, bottom = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = "收起",
            color = Color(0xFF475569),
            fontSize = 10.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
        )
        Spacer(Modifier.width(1.dp))
        Icon(
            Icons.Filled.ExpandLess,
            contentDescription = "收起",
            tint = Color(0xFF475569),
            modifier = Modifier.size(13.dp),
        )
    }
}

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
    val diagnostic: String = "",
    val sourceUri: Uri? = null,
    val sizeBytes: Long = 0L,
)

@Composable
private fun FeedEntry(
    item: FeedItem,
    direction: Float,
    onBounds: (Rect) -> Unit,
    onToast: (String) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
    onSwipeDelete: (dragX: Float, velocityX: Float) -> Unit,
    onCardTap: (() -> Unit)? = null,
    trailingBadge: (@Composable () -> Unit)? = null,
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
            onRequestDelete = onRequestDelete,
            onSwipeDelete = onSwipeDelete,
            onCardTap = onCardTap,
            trailingBadge = trailingBadge,
        )
    }
}

@Composable
private fun SwipeToDeleteCard(
    item: FeedItem,
    onBounds: (Rect) -> Unit,
    onToast: (String) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
    onSwipeDelete: (dragX: Float, velocityX: Float) -> Unit,
    onCardTap: (() -> Unit)? = null,
    trailingBadge: (@Composable () -> Unit)? = null,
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
            onRequestDelete = onRequestDelete,
            onCardTap = onCardTap,
            trailingBadge = trailingBadge,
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
        FeedCard(item = exit.item, onToast = {}, onRequestDelete = {})
    }
}

@Composable
private fun FeedCard(
    item: FeedItem,
    onToast: (String) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
    onCardTap: (() -> Unit)? = null,
    trailingBadge: (@Composable () -> Unit)? = null,
) {
    val imageCandidate = !item.preview.isNullOrBlank() ||
        (item.path != null && isImagePath(item.path))

    if (imageCandidate) {
        val preview = rememberPreviewImage(item)
        if (preview != null) {
            ImageFeedCard(item, preview, onToast, onRequestDelete)
            return
        }
    }
    when {
        item.kind == "notification" -> NotificationFeedCard(
            item,
            onToast,
            onRequestDelete,
            onCardTap,
            trailingBadge,
        )
        item.path != null && item.kind == "file" -> FileFeedCard(item, onToast, onRequestDelete)
        else -> TextFeedCard(item, onToast, onRequestDelete)
    }
}

@OptIn(ExperimentalFoundationApi::class, ExperimentalMaterial3Api::class)
@Composable
private fun NotificationFeedCard(
    item: FeedItem,
    onToast: (String) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
    onCardTap: (() -> Unit)? = null,
    trailingBadge: (@Composable () -> Unit)? = null,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var menu by remember(item.id) { mutableStateOf(false) }
    var detail by remember(item.id) { mutableStateOf(false) }
    val label = item.appName?.takeIf { it.isNotBlank() } ?: cleanNotificationTitle(item.title)
    val title = cleanNotificationTitle(item.title)
    val (badgeBg, badgeFg) = appTint(label + " " + item.text.orEmpty())

    fun copyBody() {
        val body = item.text.orEmpty()
        if (body.isBlank()) return
        scope.launch {
            when (val result = ClipboardBridge.copyLocalText(context, body)) {
                ClipboardBridge.LocalCopyResult.Success -> onToast("已复制通知内容")
                is ClipboardBridge.LocalCopyResult.Failure -> onToast(result.message)
            }
        }
    }

    Box(
        Modifier
            .fillMaxWidth()
            .airCard()
            .combinedClickable(
                onClick = { if (onCardTap != null) onCardTap() else detail = true },
                onLongClick = { menu = true },
            )
            .padding(14.dp),
    ) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
            AppIcon(item, fallbackBg = badgeBg, fallbackFg = badgeFg, fallbackSize = 42)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        label,
                        color = AirInk,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Spacer(Modifier.width(6.dp))
                    Text(
                        "${sourceLabel(item)} · ${timeLabel(item.ts)}",
                        color = AirFaint,
                        fontSize = 10.sp,
                        maxLines = 1,
                    )
                    MenuAnchor(expanded = menu, onToggle = { menu = it }, compact = true) {
                        FeedMenu(
                            expanded = menu,
                            onDismiss = { menu = false },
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
            }
            if (trailingBadge != null) {
                Spacer(Modifier.width(8.dp))
                Box(Modifier.padding(top = 2.dp)) {
                    trailingBadge()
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
    val scope = rememberCoroutineScope()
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
                    val text = item.text.orEmpty()
                    if (text.isBlank()) {
                        onToast("没有可复制的内容")
                    } else {
                        scope.launch {
                            when (val result = ClipboardBridge.copyLocalText(context, text)) {
                                ClipboardBridge.LocalCopyResult.Success -> onToast("通知内容已复制")
                                is ClipboardBridge.LocalCopyResult.Failure -> onToast(result.message)
                            }
                        }
                    }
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
    onRequestDelete: (FeedItem) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var menu by remember(item.id) { mutableStateOf(false) }
    var copiedTick by remember(item.id) { mutableStateOf(false) }
    val raw = item.text.orEmpty()
    val cardText = if (raw.length > 200) raw.take(200) + "…" else raw
    val code = extractCode(raw)
    val link = if (code == null) singleUrl(raw) else null

    LaunchedEffect(copiedTick) {
        if (copiedTick) {
            delay(1_500L)
            copiedTick = false
        }
    }

    fun copyAll() {
        if (raw.isBlank()) {
            onToast("没有可复制的内容")
            return
        }
        scope.launch {
            when (val result = ClipboardBridge.copyLocalText(context, raw)) {
                ClipboardBridge.LocalCopyResult.Success -> {
                    copiedTick = true
                    onToast("已复制")
                }
                is ClipboardBridge.LocalCopyResult.Failure -> onToast(result.message)
            }
        }
    }

    Column(
        Modifier
            .fillMaxWidth()
            .airCard()
            .combinedClickable(
                onClick = { ClipboardDetailController.show(item) },
                onLongClick = { menu = true },
            )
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
            Text(timeLabel(item.ts), color = AirFaint, fontSize = 10.sp)
            MenuAnchor(expanded = menu, onToggle = { menu = it }, compact = true) {
                FeedMenu(
                    expanded = menu,
                    onDismiss = { menu = false },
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
                                scope.launch {
                                    when (val result = ClipboardBridge.copyLocalText(context, code)) {
                                        ClipboardBridge.LocalCopyResult.Success -> onToast("验证码已复制")
                                        is ClipboardBridge.LocalCopyResult.Failure -> onToast(result.message)
                                    }
                                }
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
                                cardText,
                                color = AirInk,
                                fontSize = 13.sp,
                                lineHeight = 20.sp,
                                maxLines = 3,
                                overflow = TextOverflow.Ellipsis,
                            )
                            if (cardText.length > 72) {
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
}

internal object ClipboardDetailController {
    var current by mutableStateOf<FeedItem?>(null)
        private set

    fun show(item: FeedItem) {
        current = item
    }

    fun dismiss() {
        current = null
    }
}

@Composable
internal fun ClipboardDetailHost(onToast: (String) -> Unit) {
    val item = ClipboardDetailController.current ?: return
    androidx.compose.runtime.key(item.id) {
        ClipboardDetailOverlay(
            item = item,
            onDismiss = { ClipboardDetailController.dismiss() },
            onToast = onToast,
        )
    }
}

/**
 * 剪贴板长文本详情层：纯浅色底部圆角卡片，挂在根层窗口。
 * 正文滚动拥有绝对优先级（onPreScroll 不拦截）；只有正文已在最顶部且手指继续向下拖拽时，
 * 才通过 onPostScroll 把剩余位移转成外层下拉关闭，彻底避免与滚动容器抢手势导致卡死。
 */
@Composable
private fun ClipboardDetailOverlay(
    item: FeedItem,
    onDismiss: () -> Unit,
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val raw = item.text.orEmpty()
    val scrollState = rememberScrollState()
    val maxTextHeight = (LocalConfiguration.current.screenHeightDp * 0.52f).dp
    val progress = remember { Animatable(0f) }
    val latestDismiss by rememberUpdatedState(onDismiss)
    var sheetHeightPx by remember { mutableFloatStateOf(0f) }
    var pullOffset by remember { mutableFloatStateOf(0f) }
    var closing by remember { mutableStateOf(false) }
    val dismissThresholdPx = with(density) { 96.dp.toPx() }
    val cardInteraction = remember { MutableInteractionSource() }
    val scrimInteraction = remember { MutableInteractionSource() }

    LaunchedEffect(Unit) {
        progress.animateTo(1f, spring(dampingRatio = 0.9f, stiffness = 380f))
        progress.snapTo(1f)
    }

    fun requestDismiss() {
        if (closing) return
        closing = true
        scope.launch {
            launch {
                if (pullOffset > 0f) {
                    val animation = Animatable(pullOffset)
                    animation.animateTo(
                        0f,
                        spring(dampingRatio = 0.92f, stiffness = 420f),
                    ) {
                        pullOffset = value
                    }
                    pullOffset = 0f
                }
            }
            progress.animateTo(0f, tween(durationMillis = 200, easing = FastOutSlowInEasing))
            progress.snapTo(0f)
            latestDismiss()
        }
    }

    val nestedScrollConnection = remember(scrollState) {
        object : androidx.compose.ui.input.nestedscroll.NestedScrollConnection {
            override fun onPreScroll(
                available: Offset,
                source: androidx.compose.ui.input.nestedscroll.NestedScrollSource,
            ): Offset {
                if (source != androidx.compose.ui.input.nestedscroll.NestedScrollSource.UserInput || closing) {
                    return Offset.Zero
                }
                // 只有卡片已被向下拉出位移时，向上拖拽才先回收位移；其余情况全部放行给正文滚动。
                if (pullOffset > 0f && available.y < 0f) {
                    val delta = available.y.coerceAtLeast(-pullOffset)
                    pullOffset = (pullOffset + delta).coerceAtLeast(0f)
                    return Offset(0f, delta)
                }
                return Offset.Zero
            }

            override fun onPostScroll(
                consumed: Offset,
                available: Offset,
                source: androidx.compose.ui.input.nestedscroll.NestedScrollSource,
            ): Offset {
                if (source != androidx.compose.ui.input.nestedscroll.NestedScrollSource.UserInput || closing) {
                    return Offset.Zero
                }
                // 仅当正文已经滚到最顶部且继续明确向下拖拽时，才允许外层下拉关闭。
                if (scrollState.value == 0 && available.y > 0f) {
                    val maxPull = sheetHeightPx.coerceAtLeast(1f)
                    pullOffset = (pullOffset + available.y).coerceIn(0f, maxPull)
                    return Offset(0f, available.y)
                }
                return Offset.Zero
            }

            override suspend fun onPreFling(
                available: androidx.compose.ui.unit.Velocity,
            ): androidx.compose.ui.unit.Velocity {
                if (closing || pullOffset <= 0f) {
                    return androidx.compose.ui.unit.Velocity.Zero
                }
                val dismiss = pullOffset >= dismissThresholdPx
                if (dismiss) {
                    closing = true
                    scope.launch {
                        val target = sheetHeightPx.coerceAtLeast(1f)
                        val animation = Animatable(pullOffset)
                        animation.animateTo(
                            target,
                            tween(durationMillis = 160, easing = FastOutSlowInEasing),
                        ) {
                            pullOffset = value
                        }
                        pullOffset = 0f
                        latestDismiss()
                    }
                } else {
                    scope.launch {
                        val animation = Animatable(pullOffset)
                        animation.animateTo(
                            0f,
                            spring(dampingRatio = 0.86f, stiffness = 380f),
                        ) {
                            pullOffset = value
                        }
                        pullOffset = 0f
                    }
                }
                return available
            }
        }
    }

    BackHandler(enabled = !closing) { requestDismiss() }

    Box(Modifier.fillMaxSize()) {
        Box(
            Modifier
                .fillMaxSize()
                .drawBehind {
                    val p = progress.value.coerceIn(0f, 1f)
                    drawRect(Color.Black.copy(alpha = 0.28f * p))
                }
                .clickable(
                    interactionSource = scrimInteraction,
                    indication = null,
                ) { requestDismiss() },
        )
        Column(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .onSizeChanged { sheetHeightPx = it.height.toFloat() }
                .graphicsLayer {
                    val p = progress.value.coerceIn(0f, 1f)
                    translationY = (1f - p) * sheetHeightPx + pullOffset
                    alpha = 1f
                }
                .clickable(
                    interactionSource = cardInteraction,
                    indication = null,
                    onClick = {},
                )
                .clip(RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp))
                .background(AirCard)
                .navigationBarsPadding()
                .padding(start = 20.dp, end = 20.dp, top = 4.dp, bottom = 24.dp),
        ) {
            Box(
                Modifier
                    .align(Alignment.CenterHorizontally)
                    .padding(top = 10.dp, bottom = 6.dp)
                    .size(width = 38.dp, height = 4.dp)
                    .clip(CircleShape)
                    .background(Color(0xFFD7DEE8)),
            )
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
                    .nestedScroll(nestedScrollConnection)
                    .verticalScroll(scrollState)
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
                    onClick = { requestDismiss() },
                    modifier = Modifier
                        .weight(1f)
                        .height(44.dp),
                    shape = RoundedCornerShape(14.dp),
                ) {
                    Text("关闭", color = AirSub, fontSize = 14.sp)
                }
                Button(
                    onClick = {
                        if (raw.isBlank()) {
                            onToast("没有可复制的内容")
                        } else {
                            scope.launch {
                                when (val result = ClipboardBridge.copyLocalText(context, raw)) {
                                    ClipboardBridge.LocalCopyResult.Success -> {
                                        onToast("已复制")
                                        requestDismiss()
                                    }
                                    is ClipboardBridge.LocalCopyResult.Failure -> onToast(result.message)
                                }
                            }
                        }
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

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun ImageFeedCard(
    item: FeedItem,
    preview: PreviewImage,
    onToast: (String) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val originCornerPx = remember(density) { with(density) { CardRadius.toPx() } }
    var menu by remember(item.id) { mutableStateOf(false) }
    var imageBounds by remember(item.id) { mutableStateOf(Rect.Zero) }
    // 预览覆盖层展开/缩回期间隐藏原卡片图片，防止双图重影；贴合瞬间同一帧恢复显示。
    val hideCardImage by remember(item.id) {
        derivedStateOf {
            val active = FullscreenPreviewController.current
            active is FullscreenPreview.ClipboardImage && active.item.id == item.id
        }
    }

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
                .onGloballyPositioned { imageBounds = it.boundsInRoot() }
                .combinedClickable(
                    onClick = {
                        FullscreenPreviewController.show(
                            FullscreenPreview.ClipboardImage(
                                item = item,
                                preview = preview,
                                origin = PreviewOrigin(
                                    rect = imageBounds,
                                    topCornerPx = originCornerPx,
                                    bottomCornerPx = 0f,
                                ),
                            ),
                        )
                    },
                    onLongClick = { menu = true },
                ),
        ) {
            Box(
                Modifier
                    .fillMaxSize()
                    .graphicsLayer { alpha = if (hideCardImage) 0f else 1f },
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
                    val displayWidth = if (item.width > 0) item.width else preview.width
                    val displayHeight = if (item.height > 0) item.height else preview.height
                    Text(
                        if (displayWidth > 0 && displayHeight > 0) {
                            "${displayWidth} × ${displayHeight}"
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
                            copyLabel = null,
                            onCopy = {},
                            onDelete = { onRequestDelete(item) },
                        )
                    }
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

private data class PickedUpload(
    val uri: Uri,
    val name: String,
    val sizeBytes: Long,
)

private data class PendingUploadChoice(
    val files: List<PickedUpload>,
) {
    val displayName: String
        get() = if (files.size == 1) files[0].name else "${files[0].name} 等 ${files.size} 个文件"
    val totalSizeBytes: Long
        get() = files.sumOf { it.sizeBytes.coerceAtLeast(0L) }
}

private data class UploadSetupSnapshot(
    val liveChannel: String?,
    val shouldWarmupWfd: Boolean,
    val nearFieldData: Boolean,
)

/** 文件管理抽屉宿主状态：由窗口根层渲染底部浮层，底层首页始终保持挂载。 */
class FileManagerHostController {
    var open by mutableStateOf(false)
    var preparingUpload by mutableStateOf<String?>(null)
    /** 抽屉唯一动画进度（0=收起，1=完全展开）：主页/遮罩/抽屉图层直接读取同一条进度，逐帧不触发重组。 */
    val drawerProgress = Animatable(0f)
    var onPickUpload: () -> Unit = {}
    var confirmLarge: ((() -> Unit)?) -> Unit = {}
    var onZeroTrafficDownload: (String, String, String, String, String, String) -> Unit =
        { _, _, _, _, _, _ -> }
}

private val FileCardCornerRadius = 24.dp
private val FileQuickCardShape = RoundedCornerShape(FileCardCornerRadius)
private val FileQuickCardHeight = 68.dp

@Composable
private fun FileQuickCard(
    preparingUpload: String?,
    onOpenBrowser: () -> Unit,
    onSendFile: () -> Unit,
) {
    val rowInteraction = remember { MutableInteractionSource() }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .height(FileQuickCardHeight)
            .airCard(shape = FileQuickCardShape, elevation = 6.dp, color = AirCard, outline = AirHairline)
            .airPressScale(rowInteraction, 0.985f)
            .clickable(
                interactionSource = rowInteraction,
                indication = null,
                onClick = onOpenBrowser,
            )
            .padding(start = 12.dp, end = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        QuickCardContent(
            preparingUpload = preparingUpload,
            onSendFile = onSendFile,
        )
    }
}

@Composable
private fun androidx.compose.foundation.layout.RowScope.QuickCardContent(
    preparingUpload: String?,
    onSendFile: (() -> Unit)?,
) {
    Box(
        Modifier
            .size(40.dp)
            .clip(RoundedCornerShape(13.dp))
            .background(AirBlueBadge)
            .border(1.dp, Color(0x142563EB), RoundedCornerShape(13.dp)),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            Icons.Filled.Folder,
            contentDescription = null,
            tint = AirBlue,
            modifier = Modifier.size(20.dp),
        )
    }
    Spacer(Modifier.width(11.dp))
    Column(Modifier.weight(1f)) {
        Text(
            "电脑文件",
            color = AirInk,
            fontSize = 14.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Spacer(Modifier.height(1.dp))
        Text(
            "浏览磁盘与文件",
            color = AirFaint,
            fontSize = 10.5.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
    Spacer(Modifier.width(8.dp))
    SendFilePill(
        loading = preparingUpload != null,
        onClick = onSendFile,
    )
}

@Composable
private fun SendFilePill(
    loading: Boolean,
    onClick: (() -> Unit)?,
) {
    val interaction = remember { MutableInteractionSource() }
    Row(
        modifier = Modifier
            .height(34.dp)
            .then(if (onClick != null) Modifier.airPressScale(interaction, 0.95f) else Modifier)
            .clip(PillShape)
            .background(AirBlueSoft, PillShape)
            .border(1.dp, Color(0x1F2563EB), PillShape)
            .then(
                if (onClick != null) {
                    Modifier.clickable(
                        interactionSource = interaction,
                        indication = null,
                        onClick = onClick,
                    )
                } else {
                    Modifier
                },
            )
            .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.Center,
    ) {
        if (loading) {
            CircularProgressIndicator(
                Modifier.size(13.dp),
                strokeWidth = 1.6.dp,
                color = AirBlue,
            )
        } else {
            Icon(
                Icons.Filled.Upload,
                contentDescription = null,
                tint = AirBlue,
                modifier = Modifier.size(13.dp),
            )
        }
        Spacer(Modifier.width(4.dp))
        Text(
            "发文件",
            color = AirBlue,
            fontSize = 12.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
        )
    }
}

// 极小的位移收敛阈值：临界阻尼弹簧末段不会出现 1% 屏高的吸附跳变（原默认 0.01f 即“顿一下再上窜”）。
private val FileDrawerOpenSpring = spring<Float>(
    dampingRatio = Spring.DampingRatioNoBouncy,
    stiffness = 500f,
    visibilityThreshold = 0.0003f,
)
private val FileDrawerCloseSpring = spring<Float>(
    dampingRatio = Spring.DampingRatioNoBouncy,
    stiffness = 620f,
    visibilityThreshold = 0.0003f,
)
private val FileDrawerCornerRadius = 24.dp
private val FileDrawerTopBreathing = 10.dp
private const val FileDrawerScrimMaxAlpha = 0.08f

/**
 * 底部弹性文件抽屉：纯浅色不透明浮层从屏幕底部弹出，固定为「屏幕可用高度 - 顶部安全留白」，
 * 不依赖内部内容撑开、不存在半展开/二段吸附。位移、遮罩透明度与底层主页退让全部在
 * graphicsLayer 内读取同一条动画进度，纯 GPU 合成。
 */
@Composable
internal fun FileManagerOverlay(
    progress: Animatable<Float, AnimationVector1D>,
    online: Boolean,
    paired: Boolean,
    channel: String?,
    reconnecting: Boolean,
    onReconnect: () -> Unit,
    onPair: () -> Unit,
    onToast: (String) -> Unit,
    onPickUpload: () -> Unit,
    confirmLarge: ((() -> Unit)?) -> Unit,
    onZeroTrafficDownload: (root: String, rel: String, name: String, reason: String, diagnostic: String, destRel: String) -> Unit,
    onExitFinished: () -> Unit,
) {
    val density = LocalDensity.current
    val scope = rememberCoroutineScope()
    val latestExit by rememberUpdatedState(onExitFinished)
    var rootSize by remember { mutableStateOf(IntSize.Zero) }
    var closing by remember { mutableStateOf(false) }
    // 从第 0 帧锁定屏幕高度，作为抽屉自底部滑入的完整行程。
    val screenHeightPx = remember(Unit) {
        android.content.res.Resources.getSystem().displayMetrics.heightPixels.toFloat()
    }
    // 打开瞬间锁定顶部安全留白，动画期间不随 insets/内容重算。
    val statusBars = WindowInsets.statusBars
    val statusBarTopPx = remember(statusBars, density) { statusBars.getTop(density) }
    val topBreathingPx = with(density) { FileDrawerTopBreathing.toPx() }
    val topInsetPx = statusBarTopPx + topBreathingPx
    val topInsetDp = with(density) { topInsetPx.toDp() }
    val drawerShape = RoundedCornerShape(
        topStart = FileDrawerCornerRadius,
        topEnd = FileDrawerCornerRadius,
        bottomStart = 0.dp,
        bottomEnd = 0.dp,
    )

    LaunchedEffect(Unit) {
        progress.snapTo(0f)
        progress.animateTo(1f, FileDrawerOpenSpring)
    }

    fun requestClose() {
        if (closing) return
        closing = true
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            progress.animateTo(0f, FileDrawerCloseSpring)
            progress.snapTo(0f)
            withFrameNanos { }
            latestExit()
        }
    }

    fun settleAfterDrag() {
        if (closing) return
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            progress.animateTo(1f, FileDrawerOpenSpring)
        }
    }

    Box(
        Modifier
            .fillMaxSize()
            .onSizeChanged { rootSize = it }
            .pointerInput(Unit) {
                awaitPointerEventScope {
                    while (true) {
                        awaitPointerEvent()
                    }
                }
            },
    ) {
        // 极淡浅色遮罩：必须先 graphicsLayer 再 background，alpha 才能作用到黑色底；
        // 最大仅 8%，任何时刻都清晰透出后方浅色主页。
        Box(
            Modifier
                .fillMaxSize()
                .graphicsLayer {
                    val p = progress.value.coerceIn(0f, 1f)
                    alpha = if (p > 0f) FileDrawerScrimMaxAlpha * p else 0f
                }
                .background(Color.Black),
        )
        Box(
            Modifier
                .fillMaxSize()
                .padding(top = topInsetDp)
                .graphicsLayer {
                    val p = progress.value.coerceIn(0f, 1f)
                    // 逐帧只动 GPU 平移，不触发布局重排；终点严格为 0，无过冲与吸附。
                    translationY = (1f - p) * screenHeightPx
                    shape = drawerShape
                    clip = true
                    shadowElevation = (20.dp * p).toPx()
                    ambientShadowColor = Color(0x220F172A)
                    spotShadowColor = Color(0x2C0F172A)
                }
                .background(FileManagerCanvas, drawerShape),
        ) {
            Column(Modifier.fillMaxSize()) {
                // 顶部拖拽指示条：可下拉关闭抽屉。
                Box(
                    Modifier
                        .fillMaxWidth()
                        .height(22.dp)
                        .pointerInput(closing, rootSize) {
                            if (closing) return@pointerInput
                            awaitEachGesture {
                                val down = awaitFirstDown(requireUnconsumed = false)
                                val tracker = VelocityTracker()
                                tracker.addPosition(down.uptimeMillis, down.position)
                                var totalDy = 0f
                                var dragging = false
                                var released = false
                                while (!released) {
                                    val event = awaitPointerEvent()
                                    val change = event.changes.firstOrNull { it.id == down.id } ?: break
                                    tracker.addPosition(change.uptimeMillis, change.position)
                                    if (!change.pressed) {
                                        change.consume()
                                        released = true
                                        break
                                    }
                                    val dy = change.positionChange().y
                                    totalDy += dy
                                    if (!dragging && totalDy > viewConfiguration.touchSlop) dragging = true
                                    if (dragging) {
                                        change.consume()
                                        val travel = (rootSize.height - topInsetPx)
                                            .coerceAtLeast(1f)
                                        val next = (1f - totalDy / travel).coerceIn(0f, 1f)
                                        scope.launch(start = CoroutineStart.UNDISPATCHED) {
                                            progress.snapTo(next)
                                        }
                                    }
                                }
                                if (dragging && !closing) {
                                    val velocityY = runCatching {
                                        tracker.calculateVelocity().y
                                    }.getOrDefault(0f)
                                    val travel = (rootSize.height - topInsetPx)
                                        .coerceAtLeast(1f)
                                    val shouldClose = progress.value < 0.88f ||
                                        totalDy > travel * 0.12f ||
                                        velocityY > 1_100f
                                    if (shouldClose) requestClose() else settleAfterDrag()
                                }
                            }
                        },
                    contentAlignment = Alignment.Center,
                ) {
                    Box(
                        Modifier
                            .width(38.dp)
                            .height(4.dp)
                            .clip(PillShape)
                            .background(Color(0xFFD2D8E2)),
                    )
                }
                FileManagerPage(
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                    channel = channel,
                    online = online,
                    paired = paired,
                    reconnecting = reconnecting,
                    onReconnect = onReconnect,
                    onPair = onPair,
                    onToast = onToast,
                    onPickUpload = onPickUpload,
                    confirmLarge = confirmLarge,
                    onZeroTrafficDownload = onZeroTrafficDownload,
                    onRequestClose = { requestClose() },
                )
            }
        }
        if (closing) {
            Box(
                Modifier
                    .fillMaxSize()
                    .pointerInput(Unit) {
                        awaitPointerEventScope {
                            while (true) {
                                awaitPointerEvent(PointerEventPass.Initial)
                                    .changes.forEach { it.consume() }
                            }
                        }
                    },
            )
        }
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
    zeroTrafficTitle: String = "零流量直连",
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

    AirLoomDialog(
        onDismissRequest = onDismiss,
        title = title,
        confirmText = null,
        dismissText = "取消",
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(
                "${fileName}（${humanSize(sizeBytes)}）",
                color = AirSub,
                fontSize = 12.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(bottom = 2.dp),
            )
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
                            zeroTrafficTitle,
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
                                SystemSettingsNavigator.openWifiSettings(context)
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
    }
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

// -- File manager visual styles ------------------------------------------------------

private val FileManagerCanvas = Color(0xFFF5F6F8)
private val FileDividerColor = Color(0xFFF1F5F9)
private val FileInstallExtensions = setOf("apk", "xapk", "apks", "aab")
private val FileDocumentExtensions = setOf(
    "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pdf", "txt", "md",
    "csv", "rtf", "wps", "json", "xml", "log",
)

private data class FileVisualStyle(
    val icon: ImageVector,
    val background: Color,
    val tint: Color,
)

private fun fileEntryStyle(entry: FfiEntry): FileVisualStyle {
    val extension = entry.name.substringAfterLast('.', "").lowercase(Locale.getDefault())
    return when {
        entry.isDir -> FileVisualStyle(Icons.Filled.Folder, AirBlueBadge, AirBlue)
        entry.isImage || extension in ImageExtensions ->
            FileVisualStyle(Icons.Filled.Image, Color(0xFFF3E8FF), Color(0xFF7C3AED))
        extension in FileInstallExtensions ->
            FileVisualStyle(Icons.Filled.Android, Color(0xFFFFE4E6), Color(0xFFE11D48))
        extension in FileDocumentExtensions ->
            FileVisualStyle(Icons.Filled.Description, Color(0xFFFFF3E0), Color(0xFFEA580C))
        else -> FileVisualStyle(Icons.Filled.InsertDriveFile, Color(0xFFF1F5F9), AirSub)
    }
}

private fun fileShortcutStyle(rootId: String): FileVisualStyle {
    val id = rootId.lowercase()
    return when {
        id == "desktop" -> FileVisualStyle(Icons.Filled.DesktopWindows, Color(0xFFEFF6FF), AirBlue)
        id.startsWith("download") ->
            FileVisualStyle(Icons.Filled.Download, Color(0xFFECFDF5), Color(0xFF16A34A))
        id == "documents" ->
            FileVisualStyle(Icons.Filled.Description, Color(0xFFFFF3E0), Color(0xFFEA580C))
        else -> FileVisualStyle(Icons.Filled.Folder, AirBlueBadge, AirBlue)
    }
}

private fun formatFileModifiedTime(ms: Long): String {
    if (ms <= 0L) return ""
    val date = Date(ms)
    val now = Calendar.getInstance()
    val target = Calendar.getInstance().apply { time = date }
    val sameYear = now.get(Calendar.YEAR) == target.get(Calendar.YEAR)
    val pattern = if (sameYear) "MM-dd HH:mm" else "yyyy-MM-dd HH:mm"
    return SimpleDateFormat(pattern, Locale.getDefault()).format(date)
}

private fun fileEntrySubtitle(entry: FfiEntry): String {
    val modified = formatFileModifiedTime(entry.modifiedMs.toLong())
    return if (entry.isDir) {
        modified.ifBlank { "文件夹" }
    } else {
        listOf(humanSize(entry.size.toLong()), modified)
            .filter { it.isNotBlank() }
            .joinToString(" · ")
    }
}

private val WindowsHiddenSystemEntries = setOf(
    "\$recycle.bin",
    "system volume information",
    "pagefile.sys",
    "hiberfil.sys",
    "swapfile.sys",
    "desktop.ini",
    "thumbs.db",
)

private fun isHiddenEntry(name: String): Boolean {
    val trimmed = name.trim()
    if (trimmed.isEmpty()) return false
    if (trimmed.startsWith(".")) return true
    return trimmed.lowercase(Locale.getDefault()) in WindowsHiddenSystemEntries
}

@Composable
private fun BreadcrumbSegment(
    text: String,
    current: Boolean,
    onClick: () -> Unit,
) {
    Text(
        text = text,
        color = if (current) AirInk else AirSub,
        fontSize = 12.sp,
        fontWeight = if (current) FontWeight.Bold else FontWeight.Medium,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier
            .clip(RoundedCornerShape(7.dp))
            .clickable(enabled = !current, onClick = onClick)
            .padding(horizontal = 5.dp, vertical = 4.dp),
    )
}

@Composable
private fun BreadcrumbSeparator() {
    Text(
        text = ">",
        color = AirFaint,
        fontSize = 11.sp,
        modifier = Modifier.padding(horizontal = 1.dp),
    )
}

@Composable
private fun FileToolbarButton(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    description: String,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    Box(
        Modifier
            .size(36.dp)
            .clip(CircleShape)
            .background(if (enabled) AirCard else Color(0x80FFFFFF))
            .border(1.dp, AirHairline, CircleShape)
            .airPressScale(interaction, 0.92f)
            .clickable(
                interactionSource = interaction,
                indication = null,
                enabled = enabled,
                onClick = onClick,
            ),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            icon,
            contentDescription = description,
            tint = if (enabled) AirSub else AirFaint,
            modifier = Modifier.size(17.dp),
        )
    }
}

/** 顶栏底部极细线性加载条：柔和灰阶流光，无蓝点，不遮挡内容。 */
@Composable
private fun FileTopLinearProgress() {
    val transition = rememberInfiniteTransition(label = "file-top-linear")
    val phase by transition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 900, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "file-top-linear-phase",
    )
    Canvas(Modifier.fillMaxSize()) {
        val barWidth = size.width * 0.34f
        val startX = -barWidth + (size.width + barWidth) * phase
        val brush = Brush.horizontalGradient(
            colors = listOf(Color(0x00A6AFBD), Color(0xFFA6AFBD), Color(0x00A6AFBD)),
            startX = startX,
            endX = startX + barWidth,
        )
        drawRect(
            brush = brush,
            topLeft = Offset(startX, 0f),
            size = Size(barWidth, size.height),
        )
    }
}

private data class FileLocation(val rootId: String?, val path: List<String>) {
    val depth: Int get() = if (rootId == null) 0 else 1 + path.size
}

private class FileNavJobHolder {
    var job: Job? = null
}

private sealed interface FileLocationLoad {
    data class Success(
        val roots: List<FfiRemoteRoot>?,
        val entries: List<FfiEntry>?,
    ) : FileLocationLoad

    data class Failure(val failure: Throwable) : FileLocationLoad
}

private suspend fun fetchRemoteRootsFiltered(): Result<List<FfiRemoteRoot>> =
    retryFileChannelCall { CoreHolder.remoteRoots() }
        .map { loaded ->
            withContext(Dispatchers.Default) {
                loaded.filterNot { it.id == "outbox" || it.id == "share" }
            }
        }

private suspend fun fetchDirectoryEntriesSorted(
    root: String,
    path: List<String>,
): Result<List<FfiEntry>> {
    val rel = path.joinToString("/")
    val first = retryFileChannelCall { CoreHolder.listDir(root, rel) }
    val firstFailure = first.exceptionOrNull()
    val result = if (firstFailure != null && isTransientFileChannelError(firstFailure)) {
        // 刚结束 Wi-Fi Direct/通道切换时给核心一次静默重试，避免瞬时失败直接落到错误页。
        delay(500)
        retryFileChannelCall { CoreHolder.listDir(root, rel) }
    } else {
        first
    }
    return result.map { list ->
        // 排序在后台线程完成，避免大数据目录阻塞主线程掉帧。
        withContext(Dispatchers.Default) {
            list.sortedWith(
                compareByDescending<FfiEntry> { it.isDir }
                    .thenBy { it.name.lowercase(Locale.getDefault()) },
            )
        }
    }
}

private suspend fun fetchLocationOutcome(
    rootId: String?,
    path: List<String>,
): FileLocationLoad {
    return if (rootId == null) {
        fetchRemoteRootsFiltered().fold(
            onSuccess = { loaded ->
                FileLocationLoad.Success(roots = loaded, entries = null)
            },
            onFailure = { FileLocationLoad.Failure(it) },
        )
    } else {
        fetchDirectoryEntriesSorted(rootId, path).fold(
            onSuccess = { list ->
                FileLocationLoad.Success(roots = null, entries = list)
            },
            onFailure = { FileLocationLoad.Failure(it) },
        )
    }
}

/** 目录行视图模型：显示名、副标题、样式与完整路径 key 均在后台线程预计算。 */
private data class FileRowModel(
    val entry: FfiEntry,
    val key: String,
    val rel: String,
    val displayName: String,
    val subtitle: String,
    val gridSubtitle: String,
    val contentType: String,
    val style: FileVisualStyle,
)

private data class FileRowSpec(
    val showHiddenItems: Boolean,
    val showExtensions: Boolean,
    val searchQuery: String,
)

private fun buildFileRows(
    rootId: String?,
    path: List<String>,
    entries: List<FfiEntry>,
    spec: FileRowSpec,
): List<FileRowModel> {
    if (rootId == null) return emptyList()
    val hiddenFiltered = if (spec.showHiddenItems) entries else entries.filterNot { isHiddenEntry(it.name) }
    val filtered = if (spec.searchQuery.isBlank()) {
        hiddenFiltered
    } else {
        hiddenFiltered.filter { matchesFuzzyQuery(it.name, spec.searchQuery) }
    }
    val dirPrefix = path.joinToString("/")
    return filtered.map { entry ->
        val rel = if (dirPrefix.isEmpty()) entry.name else "$dirPrefix/${entry.name}"
        val extension = entry.name.substringAfterLast('.', "").lowercase(Locale.getDefault())
        val contentType = when {
            entry.isDir -> "dir"
            entry.isImage || extension in ImageExtensions -> "image"
            extension in FileInstallExtensions -> "install"
            extension in FileDocumentExtensions -> "document"
            else -> "file"
        }
        FileRowModel(
            entry = entry,
            key = "$rootId/$rel",
            rel = rel,
            displayName = displayEntryName(entry.name, entry.isDir, spec.showExtensions),
            subtitle = fileEntrySubtitle(entry),
            gridSubtitle = if (entry.isDir) "文件夹" else humanSize(entry.size.toLong()),
            contentType = contentType,
            style = fileEntryStyle(entry),
        )
    }
}

private suspend fun buildFileRowsAsync(
    rootId: String?,
    path: List<String>,
    entries: List<FfiEntry>,
    spec: FileRowSpec,
): List<FileRowModel> = withContext(Dispatchers.Default) {
    buildFileRows(rootId, path, entries, spec)
}

/** 目录页唯一原子快照：标题、面包屑、列表与空态全部由同一对象派生，切换时一次性整体替换。 */
private data class FileDirSnapshot(
    val rootId: String? = null,
    val path: List<String> = emptyList(),
    val roots: List<FfiRemoteRoot> = emptyList(),
    val entries: List<FfiEntry> = emptyList(),
    val rows: List<FileRowModel> = emptyList(),
    val rowSpec: FileRowSpec = FileRowSpec(
        showHiddenItems = false,
        showExtensions = true,
        searchQuery = "",
    ),
    val contentLoaded: Boolean = false,
    val error: String? = null,
) {
    val location: FileLocation get() = FileLocation(rootId, path)
    val locationKey: String
        get() = buildString {
            append(rootId.orEmpty())
            path.forEach { append('/').append(it) }
        }
}

/** 文件页当前渲染快照（由原子快照与界面开关派生）。 */
private data class FileDirViewState(
    val locationKey: String,
    val rootId: String?,
    val path: List<String>,
    val roots: List<FfiRemoteRoot>,
    val rows: List<FileRowModel>,
    val entriesEmpty: Boolean,
    val grid: Boolean,
    val online: Boolean,
    val contentLoaded: Boolean,
    val loading: Boolean,
    val error: String?,
    val searchQuery: String,
    val paired: Boolean,
    val reconnecting: Boolean,
)

@OptIn(ExperimentalComposeUiApi::class, ExperimentalFoundationApi::class)
@Composable
private fun FileManagerPage(
    modifier: Modifier = Modifier,
    channel: String? = null,
    online: Boolean = true,
    paired: Boolean = false,
    reconnecting: Boolean = false,
    onReconnect: () -> Unit = {},
    onPair: () -> Unit = {},
    onToast: (String) -> Unit,
    onPickUpload: () -> Unit,
    confirmLarge: ((() -> Unit)?) -> Unit,
    onZeroTrafficDownload: (root: String, rel: String, name: String, reason: String, diagnostic: String, destRel: String) -> Unit,
    onRequestClose: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val settings = remember { AppSettings.get(context) }
    val focusManager = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    val searchFocusRequester = remember { FocusRequester() }
    var snapshot by remember { mutableStateOf(FileDirSnapshot()) }
    var loading by remember { mutableStateOf(false) }
    var pendingLocation by remember { mutableStateOf<FileLocation?>(null) }
    var grid by remember { mutableStateOf(false) }
    var pendingDelete by remember { mutableStateOf<FfiEntry?>(null) }
    var pendingRename by remember { mutableStateOf<FfiEntry?>(null) }
    var pendingDownloadChoice by remember { mutableStateOf<PendingDownloadRequest?>(null) }
    var prevOnline by remember { mutableStateOf(online) }
    var prevChannel by remember { mutableStateOf(channel) }
    var searchOpen by remember { mutableStateOf(false) }
    var searchQuery by remember { mutableStateOf("") }
    var optionsOpen by remember { mutableStateOf(false) }
    var showExtensions by remember { mutableStateOf(settings.showFileExtensions) }
    var showHiddenItems by remember { mutableStateOf(settings.showHiddenItems) }
    var navSequence by remember { mutableIntStateOf(0) }
    val navJobHolder = remember { FileNavJobHolder() }

    fun currentRowSpec(): FileRowSpec = FileRowSpec(
        showHiddenItems = showHiddenItems,
        showExtensions = showExtensions,
        searchQuery = searchQuery,
    )

    /** 取消在途目录请求：旧结果一律丢弃，界面保持当前有效快照不动。 */
    fun cancelInFlightNavigation() {
        navJobHolder.job?.cancel()
        navJobHolder.job = null
        navSequence++
        pendingLocation = null
        loading = false
    }

    /**
     * 原子目录切换：数据返回前不改标题/面包屑/列表；返回后在同一帧一次性替换整个快照。
     * 多个快速点击会取消旧请求，只应用最新一次操作的结果。
     */
    fun startNavigation(target: FileLocation) {
        navJobHolder.job?.cancel()
        val token = ++navSequence
        pendingLocation = target
        loading = true
        navJobHolder.job = scope.launch {
            try {
                val outcome = fetchLocationOutcome(target.rootId, target.path)
                if (navSequence != token) return@launch
                when (outcome) {
                    is FileLocationLoad.Success -> {
                        val rootsNext = outcome.roots ?: snapshot.roots
                        val entriesNext = outcome.entries ?: emptyList()
                        val spec = FileRowSpec(
                            showHiddenItems = showHiddenItems,
                            showExtensions = showExtensions,
                            searchQuery = "",
                        )
                        val rowsNext = if (target.rootId != null) {
                            buildFileRowsAsync(target.rootId, target.path, entriesNext, spec)
                        } else {
                            emptyList()
                        }
                        if (navSequence != token) return@launch
                        // 同一帧内整体替换：标题、面包屑、列表与空态一起切到新目录。
                        snapshot = FileDirSnapshot(
                            rootId = target.rootId,
                            path = target.path,
                            roots = rootsNext,
                            entries = entriesNext,
                            rows = rowsNext,
                            rowSpec = spec,
                            contentLoaded = true,
                            error = null,
                        )
                        pendingLocation = null
                        searchOpen = false
                        searchQuery = ""
                        focusManager.clearFocus()
                        keyboard?.hide()
                    }
                    is FileLocationLoad.Failure -> {
                        val message = fileChannelErrorMessage(outcome.failure)
                        pendingLocation = null
                        if (snapshot.contentLoaded) {
                            // 保留当前有效目录与列表，仅提示失败，绝不清空成白屏。
                            onToast(message)
                        } else {
                            snapshot = snapshot.copy(error = message)
                        }
                    }
                }
            } finally {
                if (navSequence == token) loading = false
            }
        }
    }

    /** 实时刷新当前目录：保留已展示内容直到新数据返回；仅在内容确实变化时更新快照。 */
    fun revalidateCurrentSilently(showErrorToast: Boolean = false) {
        navJobHolder.job?.cancel()
        val token = ++navSequence
        val base = snapshot
        loading = true
        navJobHolder.job = scope.launch {
            try {
                val outcome = fetchLocationOutcome(base.rootId, base.path)
                if (navSequence != token) return@launch
                val current = snapshot
                if (current.locationKey != base.locationKey) return@launch
                when (outcome) {
                    is FileLocationLoad.Success -> {
                        val entriesNext = outcome.entries ?: current.entries
                        val spec = currentRowSpec()
                        val rowsNext = if (outcome.entries != null && base.rootId != null) {
                            buildFileRowsAsync(base.rootId, base.path, entriesNext, spec)
                        } else {
                            current.rows
                        }
                        if (navSequence != token) return@launch
                        snapshot = snapshot.copy(
                            roots = outcome.roots ?: current.roots,
                            entries = entriesNext,
                            rows = rowsNext,
                            rowSpec = spec,
                            contentLoaded = true,
                            error = null,
                        )
                    }
                    is FileLocationLoad.Failure -> {
                        val message = fileChannelErrorMessage(outcome.failure)
                        if (!current.contentLoaded) {
                            snapshot = current.copy(error = message)
                        } else if (showErrorToast) {
                            onToast(message)
                        }
                    }
                }
            } finally {
                if (navSequence == token) loading = false
            }
        }
    }

    fun goToDirectory(nextRoot: String?, nextPath: List<String>) {
        val target = FileLocation(nextRoot, nextPath)
        if (target == snapshot.location) return
        if (target == pendingLocation && loading) return
        startNavigation(target)
    }

    fun navigateBack() {
        if (pendingLocation != null && loading) {
            // 目录请求尚在途中：返回只取消过期请求，界面停留在当前有效目录。
            cancelInFlightNavigation()
            return
        }
        val current = snapshot
        when {
            current.path.isNotEmpty() -> goToDirectory(current.rootId, current.path.dropLast(1))
            current.rootId != null -> goToDirectory(null, emptyList())
            else -> onRequestClose()
        }
    }

    fun retryCurrentLocation() {
        if (!snapshot.contentLoaded) {
            snapshot = snapshot.copy(error = null)
        }
        revalidateCurrentSilently(showErrorToast = true)
    }

    fun refreshCurrentLocation() {
        if (!snapshot.contentLoaded) {
            retryCurrentLocation()
        } else {
            revalidateCurrentSilently(showErrorToast = true)
        }
    }

    LaunchedEffect(Unit) {
        if (online && channel != "wifi_direct" && !isDirectLanChannel(channel) && channel != "bluetooth") {
            CoreHolder.wakeFileChannel()
        }
        if (!online) return@LaunchedEffect
        revalidateCurrentSilently()
    }

    LaunchedEffect(online, channel) {
        val recovered = (online && !prevOnline) || (online && channel != prevChannel && channel != "standby")
        prevOnline = online
        prevChannel = channel
        if (!online) {
            cancelInFlightNavigation()
            return@LaunchedEffect
        }
        if (recovered) {
            if (!snapshot.contentLoaded && snapshot.error != null) {
                snapshot = snapshot.copy(error = null)
            }
            revalidateCurrentSilently()
        }
    }

    LaunchedEffect(searchOpen) {
        if (searchOpen) {
            delay(80)
            runCatching { searchFocusRequester.requestFocus() }
            keyboard?.show()
        } else {
            focusManager.clearFocus()
            keyboard?.hide()
        }
    }

    LaunchedEffect(snapshot.locationKey) {
        if (searchOpen) {
            searchOpen = false
            searchQuery = ""
        }
    }

    // 搜索/隐藏项/扩展名开关变化时在后台线程重建行视图模型，不阻塞主线程。
    val rowSpec = currentRowSpec()
    LaunchedEffect(snapshot.locationKey, snapshot.entries, rowSpec) {
        val base = snapshot
        if (!base.contentLoaded || base.rootId == null) return@LaunchedEffect
        if (base.rowSpec == rowSpec) return@LaunchedEffect
        val rows = buildFileRowsAsync(base.rootId, base.path, base.entries, rowSpec)
        val latest = snapshot
        if (latest.locationKey == base.locationKey &&
            latest.entries === base.entries &&
            latest.rowSpec != rowSpec
        ) {
            snapshot = latest.copy(rows = rows, rowSpec = rowSpec)
        }
    }

    fun rename(entry: FfiEntry, newName: String) {
        val base = snapshot
        val currentRoot = base.rootId ?: return
        val currentPath = base.path
        val rel = (currentPath + entry.name).joinToString("/")
        scope.launch {
            runCatchingCancellable {
                val updated = CoreHolder.renameEntry(currentRoot, rel, newName)
                val next = base.entries.map { if (it.name == entry.name) updated else it }
                val latest = snapshot
                if (latest.locationKey == base.locationKey && latest.entries === base.entries) {
                    val rows = buildFileRowsAsync(currentRoot, currentPath, next, latest.rowSpec)
                    if (snapshot.entries === base.entries && snapshot.locationKey == base.locationKey) {
                        snapshot = snapshot.copy(entries = next, rows = rows)
                    }
                }
                onToast("已重命名为 ${updated.name}")
            }.onFailure { failure ->
                if (!CoreHolder.isCancellation(failure)) {
                    onToast(CoreHolder.exceptionMessage(failure))
                }
            }
        }
    }

    fun startDownload(entry: FfiEntry, forceRelay: Boolean, openAfter: Boolean = false) {
        val currentRoot = snapshot.rootId ?: return
        val rel = (snapshot.path + entry.name).joinToString("/")
        val execute = {
            CoreHolder.clearTerminalTransfersFor(entry.name)
            scope.launch {
                runCatchingCancellable {
                    val saved = if (forceRelay) {
                        CoreHolder.downloadOverRelay(currentRoot, rel, entry.name)
                    } else {
                        CoreHolder.download(currentRoot, rel, entry.name)
                    }
                    if (openAfter) {
                        val message = CoreHolder.openLocalFile(context, File(saved))
                        if (message != null) onToast(message)
                    }
                }.onFailure { failure ->
                    if (!forceRelay && CoreHolder.isZeroTrafficBlock(failure)) {
                        onZeroTrafficDownload(
                            currentRoot,
                            rel,
                            entry.name,
                            CoreHolder.zeroTrafficReason(failure),
                            CoreHolder.zeroTrafficDiagnostic(failure),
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

    fun download(entry: FfiEntry, openAfter: Boolean = false) {
        CoreHolder.refreshStatus()
        val liveStatus = CoreHolder.status.value
        val liveChannel = liveStatus?.channel ?: channel
        // 与首页「发文件」保持同一套通道决策：局域网直下；蓝牙在线且不超上限直下；
        // 其余情况先让用户选择 Wi-Fi Direct 或远程直连。
        val lanDirect = liveStatus?.localLanOnline == true ||
            isDirectLanChannel(liveChannel) ||
            liveChannel == "wifi_direct"
        val bluetoothConnected = liveStatus?.bleConnected == true || liveChannel == "bluetooth"
        val limitBytes = CoreHolder.bluetoothLimitBytes()
        val fitsBluetooth = entry.size <= limitBytes.toULong()
        if (lanDirect || (bluetoothConnected && fitsBluetooth)) {
            startDownload(entry, forceRelay = false, openAfter = openAfter)
        } else {
            pendingDownloadChoice = PendingDownloadRequest(entry, openAfter)
        }
    }

    fun copyImage(entry: FfiEntry, onResult: ((Boolean) -> Unit)? = null) {
        val currentRoot = snapshot.rootId ?: run {
            onResult?.invoke(false)
            return
        }
        CoreHolder.clearTerminalTransfersFor(entry.name)
        val currentPath = snapshot.path
        scope.launch {
            var failureMessage: String? = null
            val ok = runCatchingCancellable {
                withContext(Dispatchers.IO) {
                    val saved = CoreHolder.download(
                        currentRoot,
                        (currentPath + entry.name).joinToString("/"),
                        entry.name,
                    )
                    val bytes = File(saved).readBytes()
                    val format = ClipboardBridge.normalizeImageFormat(
                        format = entry.name.substringAfterLast('.', ""),
                        fileName = entry.name,
                        bytes = bytes,
                    )
                    ClipboardBridge.writeRemoteImage(context, bytes, format) != null
                }
            }.getOrElse { failure ->
                if (!CoreHolder.isCancellation(failure)) {
                    failureMessage = CoreHolder.exceptionMessage(failure)
                }
                false
            }
            if (ok) onToast("原图已复制到剪贴板")
            failureMessage?.let { onToast(it) }
            onResult?.invoke(ok)
        }
    }

    fun openEntry(entry: FfiEntry) {
        if (entry.isDir) {
            goToDirectory(snapshot.rootId, snapshot.path + entry.name)
            return
        }
        val currentRoot = snapshot.rootId ?: return
        val rootLabel = snapshot.roots.firstOrNull { it.id == currentRoot }
            ?.let { friendlyRemoteRootLabel(it) }
            ?: currentRoot
        val location = (listOf(rootLabel) + snapshot.path + entry.name).joinToString(" / ")
        val target = RemotePreviewTarget(
            rootId = currentRoot,
            rel = (snapshot.path + entry.name).joinToString("/"),
            pathLabel = location,
            entry = entry,
        )
        // 预览页统一挂载到 MainActivity 根部最顶层覆盖层，下载沿用现有通道决策逻辑。
        FullscreenPreviewController.show(
            FullscreenPreview.RemoteFile(
                target = target,
                onDownload = { openAfter ->
                    FullscreenPreviewController.dismiss()
                    download(target.entry, openAfter)
                },
                onCopyImage = { onResult -> copyImage(target.entry, onResult) },
            ),
        )
    }

    fun delete(entry: FfiEntry) {
        val base = snapshot
        val currentRoot = base.rootId ?: return
        val currentPath = base.path
        val rel = (currentPath + entry.name).joinToString("/")
        scope.launch {
            runCatchingCancellable {
                CoreHolder.deleteEntry(currentRoot, rel)
                val next = base.entries.filterNot { it.name == entry.name }
                val latest = snapshot
                if (latest.locationKey == base.locationKey && latest.entries === base.entries) {
                    val rows = buildFileRowsAsync(currentRoot, currentPath, next, latest.rowSpec)
                    if (snapshot.entries === base.entries && snapshot.locationKey == base.locationKey) {
                        snapshot = snapshot.copy(entries = next, rows = rows)
                    }
                }
                onToast("已移入电脑回收站")
            }.onFailure { failure ->
                if (!CoreHolder.isCancellation(failure)) {
                    onToast(CoreHolder.exceptionMessage(failure))
                }
            }
        }
    }

    // 标题、面包屑、列表与空态全部来自同一个原子快照，切换时同一帧整体生效。
    val activeRoot = snapshot.roots.firstOrNull { it.id == snapshot.rootId }
    val breadcrumbScroll = rememberScrollState()
    val currentDirTitle = when {
        snapshot.rootId == null -> "全部目录"
        snapshot.path.isNotEmpty() -> snapshot.path.last()
        activeRoot != null -> friendlyRemoteRootLabel(activeRoot)
        else -> "电脑文件"
    }
    val breadcrumbKey = snapshot.locationKey
    // 进入或返回目录后平滑滚到路径条最右侧，确保当前目录始终在焦点内。
    LaunchedEffect(breadcrumbKey, breadcrumbScroll.maxValue) {
        withFrameNanos { }
        breadcrumbScroll.animateScrollTo(breadcrumbScroll.maxValue)
    }
    val showTopProgress = loading

    val dirState = FileDirViewState(
        locationKey = "loc:${snapshot.locationKey}",
        rootId = snapshot.rootId,
        path = snapshot.path,
        roots = snapshot.roots,
        rows = snapshot.rows,
        entriesEmpty = snapshot.entries.isEmpty(),
        grid = grid,
        online = online,
        contentLoaded = snapshot.contentLoaded,
        loading = loading,
        error = snapshot.error,
        searchQuery = searchQuery,
        paired = paired,
        reconnecting = reconnecting,
    )

    fun cancelSearch() {
        searchOpen = false
        searchQuery = ""
        focusManager.clearFocus()
        keyboard?.hide()
    }

    BackHandler(enabled = true) {
        if (searchOpen) cancelSearch() else navigateBack()
    }

    Column(
        modifier = modifier
            .fillMaxSize()
            .background(FileManagerCanvas)
            .navigationBarsPadding(),
    ) {
        Column(Modifier.fillMaxWidth()) {
            Row(
                Modifier
                    .fillMaxWidth()
                    .height(50.dp)
                    .padding(start = 8.dp, end = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                AnimatedContent(
                    targetState = searchOpen,
                    transitionSpec = {
                        (fadeIn(tween(180)) + expandHorizontally(tween(220), expandFrom = Alignment.End)) togetherWith
                            (fadeOut(tween(120)) + shrinkHorizontally(tween(180), shrinkTowards = Alignment.End))
                    },
                    modifier = Modifier.weight(1f),
                    label = "file-topbar",
                ) { searching ->
                    if (searching) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Row(
                                modifier = Modifier
                                    .weight(1f)
                                    .height(38.dp)
                                    .clip(RoundedCornerShape(13.dp))
                                    .background(Color(0xFFF1F4F8))
                                    .border(1.dp, AirHairline, RoundedCornerShape(13.dp))
                                    .padding(start = 10.dp, end = 4.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Icon(
                                    Icons.Filled.Search,
                                    contentDescription = null,
                                    tint = AirFaint,
                                    modifier = Modifier.size(16.dp),
                                )
                                Spacer(Modifier.width(6.dp))
                                BasicTextField(
                                    value = searchQuery,
                                    onValueChange = { searchQuery = it },
                                    singleLine = true,
                                    textStyle = TextStyle(color = AirInk, fontSize = 13.5.sp),
                                    cursorBrush = androidx.compose.ui.graphics.SolidColor(AirBlue),
                                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                                    keyboardActions = KeyboardActions(onSearch = { keyboard?.hide() }),
                                    modifier = Modifier
                                        .weight(1f)
                                        .focusRequester(searchFocusRequester),
                                    decorationBox = { inner ->
                                        Box(
                                            Modifier.fillMaxWidth(),
                                            contentAlignment = Alignment.CenterStart,
                                        ) {
                                            if (searchQuery.isEmpty()) {
                                                Text(
                                                    "搜索当前目录",
                                                    color = AirFaint,
                                                    fontSize = 13.sp,
                                                )
                                            }
                                            inner()
                                        }
                                    },
                                )
                                if (searchQuery.isNotEmpty()) {
                                    Box(
                                        Modifier
                                            .size(28.dp)
                                            .clip(CircleShape)
                                            .clickable { searchQuery = "" },
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        Icon(
                                            Icons.Filled.Close,
                                            contentDescription = "清空搜索",
                                            tint = AirSub,
                                            modifier = Modifier.size(14.dp),
                                        )
                                    }
                                }
                            }
                            Spacer(Modifier.width(4.dp))
                            Box(
                                Modifier
                                    .height(36.dp)
                                    .clip(PillShape)
                                    .clickable { cancelSearch() }
                                    .padding(horizontal = 10.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    "取消",
                                    color = AirBlue,
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }
                        }
                    } else {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            FileToolbarButton(
                                icon = Icons.Filled.ArrowBack,
                                description = "返回",
                                onClick = { navigateBack() },
                            )
                            Spacer(Modifier.width(6.dp))
                            Text(
                                text = currentDirTitle,
                                color = AirInk,
                                fontSize = 15.sp,
                                fontWeight = FontWeight.Bold,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier
                                    .weight(1f)
                                    .padding(horizontal = 2.dp),
                            )
                            Spacer(Modifier.width(4.dp))
                            FileToolbarButton(
                                icon = Icons.Filled.Search,
                                description = "搜索",
                                enabled = snapshot.rootId != null && snapshot.contentLoaded,
                                onClick = { searchOpen = true },
                            )
                            Spacer(Modifier.width(4.dp))
                            FileToolbarButton(
                                icon = if (grid) Icons.Filled.List else Icons.Filled.GridView,
                                description = if (grid) "切换为列表" else "切换为网格",
                                onClick = { grid = !grid },
                            )
                            Spacer(Modifier.width(4.dp))
                            FileToolbarButton(
                                icon = Icons.Filled.Upload,
                                description = "上传",
                                onClick = onPickUpload,
                            )
                            Spacer(Modifier.width(4.dp))
                            FileToolbarButton(
                                icon = Icons.Filled.Refresh,
                                description = "刷新",
                                enabled = !loading,
                                onClick = { refreshCurrentLocation() },
                            )
                            Spacer(Modifier.width(4.dp))
                            Box {
                                FileToolbarButton(
                                    icon = Icons.Filled.MoreHoriz,
                                    description = "查看选项",
                                    onClick = { optionsOpen = true },
                                )
                                DropdownMenu(
                                    expanded = optionsOpen,
                                    onDismissRequest = { optionsOpen = false },
                                    shape = RoundedCornerShape(14.dp),
                                    containerColor = AirCard,
                                ) {
                                    DropdownMenuItem(
                                        text = { Text("文件扩展名", fontSize = 13.sp, color = AirInk) },
                                        trailingIcon = {
                                            if (showExtensions) {
                                                Icon(
                                                    Icons.Filled.Check,
                                                    contentDescription = null,
                                                    tint = AirBlue,
                                                    modifier = Modifier.size(16.dp),
                                                )
                                            }
                                        },
                                        onClick = {
                                            val next = !showExtensions
                                            showExtensions = next
                                            settings.showFileExtensions = next
                                        },
                                    )
                                    DropdownMenuItem(
                                        text = { Text("隐藏的项目", fontSize = 13.sp, color = AirInk) },
                                        trailingIcon = {
                                            if (showHiddenItems) {
                                                Icon(
                                                    Icons.Filled.Check,
                                                    contentDescription = null,
                                                    tint = AirBlue,
                                                    modifier = Modifier.size(16.dp),
                                                )
                                            }
                                        },
                                        onClick = {
                                            val next = !showHiddenItems
                                            showHiddenItems = next
                                            settings.showHiddenItems = next
                                        },
                                    )
                                }
                            }
                        }
                    }
                }
            }
            // 第二行：轻量横向可滚动完整路径条，当前目录加深突出；根目录时平滑收起。
            AnimatedVisibility(
                visible = snapshot.rootId != null,
                enter = expandVertically(tween(180)) + fadeIn(tween(180)),
                exit = shrinkVertically(tween(160)) + fadeOut(tween(120)),
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(30.dp)
                        .horizontalScroll(breadcrumbScroll)
                        .padding(start = 12.dp, end = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(1.dp),
                ) {
                    BreadcrumbSegment(
                        text = "全部目录",
                        current = snapshot.rootId == null,
                    ) {
                        goToDirectory(null, emptyList())
                    }
                    if (activeRoot != null) {
                        BreadcrumbSeparator()
                        BreadcrumbSegment(
                            text = friendlyRemoteRootLabel(activeRoot),
                            current = snapshot.path.isEmpty(),
                        ) { goToDirectory(snapshot.rootId, emptyList()) }
                        snapshot.path.forEachIndexed { idx, segment ->
                            BreadcrumbSeparator()
                            BreadcrumbSegment(
                                text = segment,
                                current = idx == snapshot.path.lastIndex,
                            ) { goToDirectory(snapshot.rootId, snapshot.path.take(idx + 1)) }
                        }
                    }
                    Spacer(Modifier.width(6.dp))
                }
            }
            // 顶栏底部极细线性加载条：仅表示目录请求进行中，无蓝点、不打断当前内容。
            Box(
                Modifier
                    .fillMaxWidth()
                    .height(2.dp),
            ) {
                androidx.compose.animation.AnimatedVisibility(
                    visible = showTopProgress,
                    enter = fadeIn(tween(120)),
                    exit = fadeOut(tween(120)),
                    modifier = Modifier.fillMaxSize(),
                ) {
                    FileTopLinearProgress()
                }
            }
        }
        Box(
            Modifier
                .fillMaxWidth()
                .height(1.dp)
                .background(AirHairline),
        )

        Box(
            Modifier
                .fillMaxWidth()
                .weight(1f)
                .clipToBounds(),
        ) {
            // 原地极轻淡入（110ms + 4.dp 向上落位）；原子快照切换后同一帧替换内容，不露空灰底、不横向飞入。
            androidx.compose.runtime.key(dirState.locationKey) {
                val currentDir = dirState
                val contentReady = !currentDir.online || currentDir.error != null || currentDir.contentLoaded
                val reveal = remember { Animatable(0.6f) }
                LaunchedEffect(contentReady) {
                    if (contentReady) {
                        reveal.snapTo(0.6f)
                        reveal.animateTo(
                            targetValue = 1f,
                            animationSpec = tween(durationMillis = 110, easing = FastOutSlowInEasing),
                        )
                    }
                }
                val settlePx = with(LocalDensity.current) { 4.dp.toPx() } / 0.4f
                Box(
                    Modifier
                        .fillMaxSize()
                        .background(FileManagerCanvas)
                        .graphicsLayer {
                            alpha = reveal.value
                            translationY = (1f - reveal.value) * settlePx
                        },
                ) {
        when {
            !currentDir.online -> Box(
                Modifier
                    .fillMaxSize()
                    .padding(horizontal = 16.dp, vertical = 10.dp),
                contentAlignment = Alignment.TopCenter,
            ) {
                Box(
                    Modifier
                        .fillMaxWidth()
                        .airCard(
                            shape = CardShape,
                            elevation = 2.dp,
                            color = AirCard,
                            outline = AirHairline,
                        ),
                ) {
                    FileOfflineNotice(
                        paired = currentDir.paired,
                        reconnecting = currentDir.reconnecting,
                        onReconnect = onReconnect,
                        onPair = onPair,
                    )
                }
            }

            currentDir.error != null -> {
                val rawErr = currentDir.error ?: ""
                val retryLabel = if (rawErr.isBlank() || rawErr == "操作失败，请重试") {
                    "操作失败，点击重试"
                } else {
                    "$rawErr，点击重试"
                }
                Box(
                    Modifier
                        .fillMaxSize()
                        .clickable(enabled = !currentDir.loading) {
                            if (channel != "bluetooth" && channel != "wifi_direct" && !isDirectLanChannel(channel)) {
                                CoreHolder.wakeFileChannel()
                            }
                            retryCurrentLocation()
                        },
                    contentAlignment = Alignment.Center,
                ) {
                    Row(
                        modifier = Modifier
                            .clip(PillShape)
                            .background(Color(0xFFF4F7FB))
                            .border(1.dp, AirHairline, PillShape)
                            .padding(horizontal = 14.dp, vertical = 8.dp),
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

            !currentDir.contentLoaded -> Box(Modifier.fillMaxSize())

            currentDir.rootId == null -> {
                val quickOrder = remember { listOf("desktop", "downloads", "download", "documents") }
                val roots = currentDir.roots
                val shortcuts = remember(roots) {
                    listOfNotNull(
                        roots.firstOrNull { it.id.equals("desktop", ignoreCase = true) },
                        roots.firstOrNull {
                            it.id.equals("downloads", ignoreCase = true) ||
                                it.id.equals("download", ignoreCase = true)
                        },
                        roots.firstOrNull { it.id.equals("documents", ignoreCase = true) },
                    )
                }
                val drivesAndDirs = remember(roots) {
                    val drives = roots.filter { it.id.startsWith("drive-", ignoreCase = true) }
                    if (drives.isNotEmpty()) drives
                    else roots.filterNot { r -> quickOrder.any { it.equals(r.id, ignoreCase = true) } }.ifEmpty { roots }
                }
                LazyColumn(
                    Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(top = 10.dp, bottom = 18.dp),
                ) {
                    if (shortcuts.isNotEmpty()) {
                        item(key = "shortcuts") {
                            Row(
                                Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 16.dp),
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                shortcuts.forEach { shortcut ->
                                    val style = fileShortcutStyle(shortcut.id)
                                    val interaction = remember(shortcut.id) { MutableInteractionSource() }
                                    Column(
                                        modifier = Modifier
                                            .weight(1f)
                                            .airPressScale(interaction, 0.97f)
                                            .airCard(
                                                shape = RoundedCornerShape(16.dp),
                                                elevation = 2.dp,
                                                color = AirCard,
                                                outline = AirHairline,
                                            )
                                            .clickable(
                                                interactionSource = interaction,
                                                indication = null,
                                            ) {
                                                goToDirectory(shortcut.id, emptyList())
                                            }
                                            .padding(horizontal = 6.dp, vertical = 14.dp),
                                        horizontalAlignment = Alignment.CenterHorizontally,
                                    ) {
                                        Box(
                                            Modifier
                                                .size(38.dp)
                                                .clip(RoundedCornerShape(12.dp))
                                                .background(style.background),
                                            contentAlignment = Alignment.Center,
                                        ) {
                                            Icon(
                                                style.icon,
                                                contentDescription = null,
                                                tint = style.tint,
                                                modifier = Modifier.size(20.dp),
                                            )
                                        }
                                        Spacer(Modifier.height(8.dp))
                                        Text(
                                            friendlyRemoteRootLabel(shortcut),
                                            color = AirInk,
                                            fontSize = 12.5.sp,
                                            fontWeight = FontWeight.SemiBold,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                }
                                repeat((3 - shortcuts.size).coerceAtLeast(0)) {
                                    Spacer(Modifier.weight(1f))
                                }
                            }
                        }
                    }
                    item(key = "drive-header") {
                        Text(
                            "本地磁盘",
                            color = AirSub,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                            modifier = Modifier.padding(start = 20.dp, top = 18.dp, bottom = 8.dp),
                        )
                    }
                    if (drivesAndDirs.isEmpty()) {
                        item(key = "drive-empty") {
                            Box(
                                Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 16.dp)
                                    .airCard(
                                        shape = CardShape,
                                        elevation = 2.dp,
                                        color = AirCard,
                                        outline = AirHairline,
                                    )
                                    .padding(vertical = 30.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text("没有可用目录", color = AirFaint, fontSize = 12.sp)
                            }
                        }
                    } else {
                        item(key = "drive-list") {
                            Column(
                                Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 16.dp)
                                    .airCard(
                                        shape = CardShape,
                                        elevation = 2.dp,
                                        color = AirCard,
                                        outline = AirHairline,
                                    ),
                            ) {
                                drivesAndDirs.forEachIndexed { index, item ->
                                    RootEntryRow(item) {
                                        goToDirectory(item.id, emptyList())
                                    }
                                    if (index != drivesAndDirs.lastIndex) {
                                        Box(
                                            Modifier
                                                .padding(start = 58.dp, end = 16.dp)
                                                .fillMaxWidth()
                                                .height(0.75.dp)
                                                .background(FileDividerColor),
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }

            currentDir.rows.isEmpty() -> Box(
                Modifier
                    .fillMaxSize()
                    .padding(horizontal = 16.dp, vertical = 10.dp),
                contentAlignment = Alignment.TopCenter,
            ) {
                Box(
                    Modifier
                        .fillMaxWidth()
                        .airCard(
                            shape = CardShape,
                            elevation = 2.dp,
                            color = AirCard,
                            outline = AirHairline,
                        )
                        .padding(vertical = 34.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        when {
                            currentDir.searchQuery.isNotBlank() -> "没有匹配的文件"
                            currentDir.entriesEmpty -> "空目录"
                            else -> "当前视图已隐藏部分项目"
                        },
                        color = AirFaint,
                        fontSize = 12.sp,
                    )
                }
            }

            currentDir.grid -> LazyVerticalGrid(
                columns = GridCells.Fixed(3),
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(start = 14.dp, end = 14.dp, top = 10.dp, bottom = 16.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(
                    items = currentDir.rows,
                    key = { it.key },
                    contentType = { it.contentType },
                ) { row ->
                    val entry = row.entry
                    GridEntry(
                        model = row,
                        rootId = currentDir.rootId!!,
                        modifier = Modifier.animateItem(),
                        onClick = { openEntry(entry) },
                        onDownload = { download(entry) },
                        onCopy = { copyImage(entry) },
                        onRename = { pendingRename = entry },
                        onDelete = { pendingDelete = entry },
                    )
                }
            }

            else -> BoxWithConstraints(
                Modifier
                    .fillMaxSize()
                    .padding(start = 16.dp, end = 16.dp, top = 10.dp, bottom = 14.dp),
            ) {
                val desiredHeight = 48.dp * currentDir.rows.size + 8.dp
                val cardHeight = if (maxHeight < desiredHeight) maxHeight else desiredHeight
                LazyColumn(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(cardHeight)
                        .airCard(
                            shape = RoundedCornerShape(18.dp),
                            elevation = 2.dp,
                            color = AirCard,
                            outline = AirHairline,
                        ),
                    contentPadding = PaddingValues(vertical = 4.dp),
                ) {
                    itemsIndexed(
                        items = currentDir.rows,
                        key = { _, row -> row.key },
                        contentType = { _, row -> row.contentType },
                    ) { index, row ->
                        val entry = row.entry
                        ListEntry(
                            model = row,
                            rootId = currentDir.rootId!!,
                            modifier = Modifier.animateItem(),
                            onClick = { openEntry(entry) },
                            onDownload = { download(entry) },
                            onCopy = { copyImage(entry) },
                            onRename = { pendingRename = entry },
                            onDelete = { pendingDelete = entry },
                        )
                        if (index != currentDir.rows.lastIndex) {
                            Box(
                                Modifier
                                    .padding(start = 58.dp, end = 14.dp)
                                    .fillMaxWidth()
                                    .height(0.75.dp)
                                    .background(FileDividerColor),
                            )
                        }
                    }
                }
            }
        }
                }
            }
        }
    }

    pendingDownloadChoice?.let { request ->
        val entry = request.entry
        TransferModeDialog(
            title = "选择下载方式",
            fileName = entry.name,
            sizeBytes = entry.size.toLong(),
            zeroTrafficTitle = "Wi-Fi Direct（零流量近场直连）",
            zeroTrafficDesc = "通过电脑临时热点高速下载，不消耗移动数据",
            relayTitle = "远程直连（走当前网络 / Iroh P2P）",
            relayDesc = "不启动热点，直接通过当前 Iroh 网络下载（可能消耗流量）",
            onDismiss = { pendingDownloadChoice = null },
            onSelectZeroTraffic = {
                pendingDownloadChoice = null
                startDownload(entry, forceRelay = false, openAfter = request.openAfter)
            },
            onSelectRelay = {
                pendingDownloadChoice = null
                startDownload(entry, forceRelay = true, openAfter = request.openAfter)
            },
        )
    }

    pendingRename?.let { entry ->
        RenameEntryDialog(
            entry = entry,
            showExtensions = showExtensions,
            onDismiss = { pendingRename = null },
            onConfirm = { finalName ->
                pendingRename = null
                rename(entry, finalName)
            },
        )
    }

    pendingDelete?.let { entry ->
        AirLoomDialog(
            onDismissRequest = { pendingDelete = null },
            title = if (entry.isDir) "确认删除文件夹？" else "确认删除文件？",
            confirmText = "删除",
            onConfirm = {
                pendingDelete = null
                delete(entry)
            },
            dismissText = "取消",
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    "「${entry.name}」",
                    color = AirInk,
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    if (entry.isDir) {
                        "该文件夹及其包含的全部子内容将一并移入电脑回收站，之后可从回收站恢复。"
                    } else {
                        "该文件将移入电脑回收站，之后可从回收站恢复。"
                    },
                    color = AirSub,
                    fontSize = 13.sp,
                    lineHeight = 20.sp,
                )
                Text(
                    "将移入电脑回收站",
                    color = AirSub.copy(alpha = 0.8f),
                    fontSize = 11.5.sp,
                )
            }
        }
    }
}

@Composable
private fun RootEntryRow(
    root: FfiRemoteRoot,
    onClick: () -> Unit,
) {
    val isDrive = root.id.startsWith("drive-", ignoreCase = true)
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .height(54.dp)
            .clickable(onClick = onClick)
            .padding(horizontal = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .size(34.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(if (isDrive) AirBlueBadge else Color(0xFFF1F5F9)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                if (isDrive) Icons.Filled.Storage else Icons.Filled.Folder,
                contentDescription = null,
                tint = if (isDrive) AirBlue else AirSub,
                modifier = Modifier.size(18.dp),
            )
        }
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f)) {
            Text(
                friendlyRemoteRootLabel(root),
                color = AirInk,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                if (isDrive) "本地磁盘" else "文件夹",
                color = AirFaint,
                fontSize = 10.5.sp,
                modifier = Modifier.padding(top = 1.dp),
            )
        }
        Icon(
            Icons.Filled.ChevronRight,
            contentDescription = null,
            tint = AirFaint,
            modifier = Modifier.size(18.dp),
        )
    }
}

private val WindowsIllegalNameChars = setOf('\\', '/', ':', '*', '?', '"', '<', '>', '|')

private fun isReservedWindowsName(name: String): Boolean {
    val stem = name.substringBefore('.').trimEnd().uppercase(Locale.getDefault())
    return stem == "CON" || stem == "PRN" || stem == "AUX" || stem == "NUL" ||
        Regex("^(COM|LPT)[1-9]$").matches(stem)
}

private fun splitFileExtension(name: String): Pair<String, String> {
    val dot = name.lastIndexOf('.')
    return if (dot > 0) name.substring(0, dot) to name.substring(dot) else name to ""
}

private fun displayEntryName(name: String, isDir: Boolean, showExtensions: Boolean): String {
    if (isDir || showExtensions) return name
    val dot = name.lastIndexOf('.')
    return if (dot > 0) name.substring(0, dot) else name
}

private fun matchesFuzzyQuery(name: String, query: String): Boolean {
    val haystack = name.lowercase(Locale.getDefault())
    val tokens = query.trim().lowercase(Locale.getDefault())
        .split(Regex("\\s+"))
        .filter { it.isNotEmpty() }
    if (tokens.isEmpty()) return true
    return tokens.all { token ->
        var index = 0
        for (ch in haystack) {
            if (index < token.length && token[index] == ch) index++
        }
        index == token.length
    }
}

@Composable
private fun RenameEntryDialog(
    entry: FfiEntry,
    showExtensions: Boolean,
    onDismiss: () -> Unit,
    onConfirm: (String) -> Unit,
) {
    val keyboard = LocalSoftwareKeyboardController.current
    val focusRequester = remember { FocusRequester() }
    val isDir = entry.isDir
    val (mainName, extension) = remember(entry.name, isDir) {
        if (isDir) entry.name to "" else splitFileExtension(entry.name)
    }
    val editsMainOnly = !isDir && !showExtensions
    val initialText = if (editsMainOnly) mainName else entry.name
    val initialSelectionEnd = if (isDir) entry.name.length
    else if (editsMainOnly) mainName.length
    else mainName.length
    var value by remember(entry.name, showExtensions) {
        mutableStateOf(TextFieldValue(initialText, selection = TextRange(0, initialSelectionEnd)))
    }
    val trimmed = value.text.trim()
    val finalName = if (editsMainOnly) trimmed + extension else trimmed
    val validationError = when {
        value.text.isEmpty() || trimmed.isEmpty() -> "名称不能为空"
        value.text != trimmed -> "名称首尾不能包含空格"
        trimmed == "." || trimmed == ".." -> "名称不能为 . 或 .."
        trimmed.length > 255 -> "名称过长"
        trimmed.any { it in WindowsIllegalNameChars || it.code < 0x20 } ->
            "名称不能包含 \\ / : * ? \" < > | 等字符"
        trimmed.endsWith('.') -> "名称不能以句点结尾"
        isReservedWindowsName(trimmed) -> "名称是 Windows 保留名称"
        finalName == entry.name -> "名称未修改"
        else -> null
    }

    LaunchedEffect(Unit) {
        delay(90)
        runCatching { focusRequester.requestFocus() }
        keyboard?.show()
    }

    AirLoomDialog(
        onDismissRequest = {
            keyboard?.hide()
            onDismiss()
        },
        title = "重命名",
        confirmText = "保存",
        dismissText = "取消",
        confirmEnabled = validationError == null,
        onConfirm = {
            if (validationError == null) {
                keyboard?.hide()
                onConfirm(finalName)
            }
        },
    ) {
        Column(Modifier.fillMaxWidth()) {
            val shape = RoundedCornerShape(12.dp)
            BasicTextField(
                value = value,
                onValueChange = { next -> value = next },
                singleLine = true,
                textStyle = TextStyle(color = AirInk, fontSize = 15.sp),
                cursorBrush = androidx.compose.ui.graphics.SolidColor(AirBlue),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { keyboard?.hide() }),
                modifier = Modifier
                    .fillMaxWidth()
                    .focusRequester(focusRequester),
                decorationBox = { inner ->
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .background(Color(0xFFF1F4F8), shape)
                            .border(
                                1.dp,
                                if (validationError != null) AirDanger.copy(alpha = 0.45f) else AirHairline,
                                shape,
                            )
                            .padding(horizontal = 14.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(Modifier.weight(1f)) {
                            if (value.text.isEmpty()) {
                                Text("请输入新名称", color = Color(0xFFA0AAB8), fontSize = 15.sp)
                            }
                            inner()
                        }
                        if (editsMainOnly && extension.isNotEmpty()) {
                            Text(
                                extension,
                                color = AirSub,
                                fontSize = 15.sp,
                                maxLines = 1,
                            )
                        }
                    }
                },
            )
            if (validationError != null) {
                Text(
                    validationError,
                    color = AirDanger,
                    fontSize = 11.5.sp,
                    modifier = Modifier.padding(top = 6.dp, start = 2.dp),
                )
            } else if (editsMainOnly && extension.isNotEmpty()) {
                Text(
                    "扩展名 $extension 将保留",
                    color = AirFaint,
                    fontSize = 11.sp,
                    modifier = Modifier.padding(top = 6.dp, start = 2.dp),
                )
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun ListEntry(
    model: FileRowModel,
    rootId: String,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
    onDownload: () -> Unit,
    onCopy: () -> Unit,
    onRename: () -> Unit,
    onDelete: () -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    val entry = model.entry
    val style = model.style
    Row(
        modifier = modifier
            .fillMaxWidth()
            .height(48.dp)
            .combinedClickable(onClick = onClick, onLongClick = { menu = true })
            .padding(horizontal = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (entry.isImage) {
            Thumbnail(rootId, model.rel, Modifier.size(32.dp))
        } else {
            Box(
                Modifier
                    .size(32.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(style.background),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    style.icon,
                    contentDescription = null,
                    tint = style.tint,
                    modifier = Modifier.size(17.dp),
                )
            }
        }
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f)) {
            Text(
                model.displayName,
                color = AirInk,
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                model.subtitle,
                color = AirFaint,
                fontSize = 10.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(top = 1.dp),
            )
        }
        Spacer(Modifier.width(6.dp))
        if (entry.isImage) {
            Box(
                Modifier
                    .size(30.dp)
                    .clip(CircleShape)
                    .clickable(onClick = onCopy),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.ContentCopy,
                    contentDescription = "复制原图",
                    tint = AirSub,
                    modifier = Modifier.size(14.dp),
                )
            }
        }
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
                    text = { Text(if (entry.isDir) "打开" else "下载到手机", fontSize = 13.sp, color = AirInk) },
                    onClick = { menu = false; if (entry.isDir) onClick() else onDownload() },
                )
                if (entry.isImage) {
                    DropdownMenuItem(
                        text = { Text("复制原图", fontSize = 13.sp, color = AirInk) },
                        onClick = { menu = false; onCopy() },
                    )
                }
                DropdownMenuItem(
                    text = { Text("重命名", fontSize = 13.sp, color = AirInk) },
                    onClick = { menu = false; onRename() },
                )
                DropdownMenuItem(
                    text = { Text("删除", fontSize = 13.sp, color = AirDanger) },
                    onClick = { menu = false; onDelete() },
                )
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun GridEntry(
    model: FileRowModel,
    rootId: String,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
    onDownload: () -> Unit,
    onCopy: () -> Unit,
    onRename: () -> Unit,
    onDelete: () -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    val entry = model.entry
    val style = model.style
    Column(
        modifier = modifier
            .clip(RoundedCornerShape(14.dp))
            .background(AirCard)
            .border(1.dp, AirHairline, RoundedCornerShape(14.dp))
            .combinedClickable(onClick = onClick, onLongClick = { menu = true })
            .padding(4.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            Modifier
                .fillMaxWidth()
                .height(68.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(style.background),
            contentAlignment = Alignment.Center,
        ) {
            when {
                entry.isImage -> Thumbnail(rootId, model.rel, Modifier.fillMaxSize())
                else -> Icon(
                    style.icon,
                    contentDescription = null,
                    tint = style.tint,
                    modifier = Modifier.size(22.dp),
                )
            }
        }
        Text(
            model.displayName,
            color = AirInk,
            fontSize = 10.5.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(top = 4.dp),
        )
        Text(
            model.gridSubtitle,
            color = AirFaint,
            fontSize = 9.5.sp,
            maxLines = 1,
            modifier = Modifier.padding(top = 1.dp),
        )
        Box {
            Box(
                Modifier
                    .size(26.dp)
                    .clip(CircleShape)
                    .clickable { menu = true },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.MoreVert,
                    contentDescription = "更多",
                    tint = AirFaint,
                    modifier = Modifier.size(13.dp),
                )
            }
            DropdownMenu(
                expanded = menu,
                onDismissRequest = { menu = false },
                shape = RoundedCornerShape(14.dp),
                containerColor = AirCard,
            ) {
                DropdownMenuItem(
                    text = { Text(if (entry.isDir) "打开" else "下载到手机", fontSize = 13.sp, color = AirInk) },
                    onClick = { menu = false; if (entry.isDir) onClick() else onDownload() },
                )
                if (entry.isImage) {
                    DropdownMenuItem(
                        text = { Text("复制原图", fontSize = 13.sp, color = AirInk) },
                        onClick = { menu = false; onCopy() },
                    )
                }
                DropdownMenuItem(
                    text = { Text("重命名", fontSize = 13.sp, color = AirInk) },
                    onClick = { menu = false; onRename() },
                )
                DropdownMenuItem(
                    text = { Text("删除", fontSize = 13.sp, color = AirDanger) },
                    onClick = { menu = false; onDelete() },
                )
            }
        }
    }
}

@Composable
private fun Thumbnail(rootId: String, rel: String, modifier: Modifier = Modifier.size(30.dp)) {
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
            modifier = modifier.clip(RoundedCornerShape(8.dp)),
        )
    } else {
        Box(
            modifier
                .clip(RoundedCornerShape(8.dp))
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

private enum class TransferBannerKind { ACTIVE, COMPLETED, FAILED, CANCELLED }

private data class TransferBannerModel(
    val kind: TransferBannerKind,
    val transfer: FfiTransfer,
    val extraCount: Int = 0,
)

private fun transferBannerModel(transfers: List<FfiTransfer>): TransferBannerModel? {
    val active = transfers.filter {
        it.state.equals("active", ignoreCase = true) || it.state.equals("paused", ignoreCase = true)
    }
    if (active.isNotEmpty()) {
        return TransferBannerModel(
            kind = TransferBannerKind.ACTIVE,
            transfer = active.last(),
            extraCount = (active.size - 1).coerceAtLeast(0),
        )
    }
    val completed = transfers.filter { it.state.equals("completed", ignoreCase = true) }
    if (completed.isNotEmpty()) {
        return TransferBannerModel(
            kind = TransferBannerKind.COMPLETED,
            transfer = completed.last(),
            extraCount = (completed.size - 1).coerceAtLeast(0),
        )
    }
    val failed = transfers.filter { it.state.equals("failed", ignoreCase = true) }
    if (failed.isNotEmpty()) {
        return TransferBannerModel(TransferBannerKind.FAILED, failed.last())
    }
    val cancelled = transfers.filter { it.state.equals("cancelled", ignoreCase = true) }
    if (cancelled.isNotEmpty()) {
        return TransferBannerModel(TransferBannerKind.CANCELLED, cancelled.last())
    }
    return null
}

@Composable
private fun rememberTransferSpeed(transfer: FfiTransfer): Long? {
    val latestBytes by rememberUpdatedState(transfer.transferred.toLong())
    val latestState by rememberUpdatedState(transfer.state)
    var speed by remember(transfer.transferId) { mutableStateOf(0L) }
    LaunchedEffect(transfer.transferId) {
        var lastBytes = latestBytes
        var lastAt = SystemClock.uptimeMillis()
        while (true) {
            delay(500L)
            val now = SystemClock.uptimeMillis()
            val bytes = latestBytes
            val state = latestState
            if (!state.equals("active", ignoreCase = true)) {
                speed = 0L
            } else {
                val dt = (now - lastAt).coerceAtLeast(1L)
                val delta = bytes - lastBytes
                if (delta > 0L) {
                    val instant = (delta * 1000L) / dt
                    speed = if (speed <= 0L) instant else (speed * 0.55f + instant * 0.45f).toLong()
                }
            }
            lastBytes = bytes
            lastAt = now
        }
    }
    return speed.takeIf { it > 0L && transfer.state.equals("active", ignoreCase = true) }
}

@Composable
private fun AirProgressBar(
    progress: Float?,
    color: Color,
    trackColor: Color,
    modifier: Modifier = Modifier,
) {
    val transition = rememberInfiniteTransition(label = "air-progress")
    val phase by transition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 1150, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "phase",
    )
    Canvas(modifier = modifier.height(4.dp).fillMaxWidth()) {
        val radius = CornerRadius(size.height / 2f, size.height / 2f)
        // 自绘纯圆角轨道与填充，不依赖 M3 LinearProgressIndicator，避免末端蓝点与 gap 断口。
        drawRoundRect(color = trackColor, cornerRadius = radius)
        if (progress == null) {
            val segment = size.width * 0.34f
            val left = ((size.width - segment) * phase).coerceIn(0f, (size.width - segment).coerceAtLeast(0f))
            drawRoundRect(
                color = color,
                topLeft = Offset(left, 0f),
                size = Size(segment, size.height),
                cornerRadius = radius,
            )
        } else {
            val fraction = progress.coerceIn(0f, 1f)
            if (fraction > 0f) {
                val width = (size.width * fraction).coerceIn(size.height, size.width)
                drawRoundRect(
                    color = color,
                    size = Size(width, size.height),
                    cornerRadius = radius,
                )
            }
        }
    }
}

@Composable
private fun TransferDetailRow(label: String, value: String) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 3.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, color = AirFaint, fontSize = 12.sp, modifier = Modifier.width(78.dp))
        Text(
            value,
            color = AirInk,
            fontSize = 12.5.sp,
            fontWeight = FontWeight.Medium,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
internal fun TransferDetailDialog(
    transfer: FfiTransfer,
    link: LinkPresentation,
    onDismiss: () -> Unit,
    onRequestCancel: (FfiTransfer) -> Unit,
) {
    val t = transfer
    val total = t.total.toLong()
    val transferred = t.transferred.toLong()
    val progress = if (total > 0L) {
        (transferred.toFloat() / total.toFloat()).coerceIn(0f, 1f)
    } else {
        0f
    }
    val paused = t.state.equals("paused", ignoreCase = true)
    val active = t.state.equals("active", ignoreCase = true)
    val running = active || paused
    val hashing = !paused && t.phase.equals("hash", ignoreCase = true)
    val preparing = !paused && !hashing && transferred == 0L &&
        (t.phase.isNullOrBlank() || t.phase.equals("start", true) || t.phase.equals("ack", true))
    val channelLabel = t.channel?.takeIf { it.isNotBlank() }?.let(::normalizeChannelLabel) ?: link.channelLabel
    val speed = rememberTransferSpeed(t)
    val percent = "${(progress * 100f).toInt()}%"
    val statusLabel = when {
        paused -> "已暂停"
        hashing -> "正在校验文件"
        preparing -> "正在准备文件"
        active -> if (t.direction.equals("send", ignoreCase = true)) "发送中" else "接收中"
        t.state.equals("completed", ignoreCase = true) -> "已完成"
        t.state.equals("failed", ignoreCase = true) -> "失败"
        t.state.equals("cancelled", ignoreCase = true) -> "已取消"
        else -> t.state
    }
    val speedLabel = when {
        speed != null -> "${humanSize(speed)}/s"
        active && (hashing || preparing) -> "准备中…"
        active -> "计算中…"
        else -> "--"
    }
    AirLoomDialog(
        onDismissRequest = onDismiss,
        title = if (t.direction.equals("send", ignoreCase = true)) "发送详情" else "接收详情",
        confirmText = if (running) "取消传输" else "关闭",
        onConfirm = {
            if (running) onRequestCancel(t) else onDismiss()
        },
        dismissText = if (running) "关闭" else null,
    ) {
        Column(Modifier.fillMaxWidth()) {
            Text(
                t.name,
                color = AirInk,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.Medium,
                lineHeight = 19.sp,
            )
            Spacer(Modifier.height(12.dp))
            AirProgressBar(
                progress = if (preparing || hashing) null else progress,
                color = if (running && !paused) AirBlue else AirFaint,
                trackColor = AirTrack,
                modifier = Modifier.fillMaxWidth(),
            )
            Spacer(Modifier.height(6.dp))
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(percent, color = AirSub, fontSize = 11.sp, fontWeight = FontWeight.Medium)
                Spacer(Modifier.weight(1f))
                Text(
                    "${humanSize(transferred)} / ${humanSize(total)}",
                    color = AirSub,
                    fontSize = 11.sp,
                )
            }
            Spacer(Modifier.height(10.dp))
            TransferDetailRow("状态", statusLabel)
            TransferDetailRow("当前通道", channelLabel)
            TransferDetailRow("实时速度", speedLabel)
            TransferDetailRow("已传 / 总大小", "${humanSize(transferred)} / ${humanSize(total)}")
            if (t.state.equals("failed", ignoreCase = true)) {
                val errorText = CoreHolder.transferErrorMessage(t)
                if (errorText.isNotBlank()) {
                    Spacer(Modifier.height(6.dp))
                    Text(errorText, color = AirDanger, fontSize = 11.5.sp, lineHeight = 17.sp)
                }
            }
        }
    }
}

@Composable
internal fun TransferPill(
    transfers: List<FfiTransfer>,
    link: LinkPresentation,
    modifier: Modifier = Modifier,
    onAction: (String, FfiTransferAction) -> Unit,
    onRequestCancel: (FfiTransfer) -> Unit,
    onDismiss: (String) -> Unit,
    onOpenHistory: (String) -> Unit = {},
    onOpenDetail: (FfiTransfer) -> Unit = {},
) {
    val model = remember(transfers) { transferBannerModel(transfers) }
    // 外层统一拦截触摸事件，避免悬浮条区域的点击穿透到底层通知卡片。
    Box(
        modifier = modifier
            .fillMaxWidth()
            .pointerInput(Unit) {
                awaitPointerEventScope {
                    while (true) {
                        val event = awaitPointerEvent(PointerEventPass.Final)
                        event.changes.forEach { change -> change.consume() }
                    }
                }
            },
    ) {
        if (model != null) {
            when (model.kind) {
                TransferBannerKind.ACTIVE -> ActiveTransferBar(
                    model = model,
                    link = link,
                    onAction = onAction,
                    onRequestCancel = onRequestCancel,
                    onOpenDetail = onOpenDetail,
                )
                TransferBannerKind.COMPLETED -> CompletedTransferBanner(
                    model = model,
                    link = link,
                    onOpenHistory = onOpenHistory,
                )
                TransferBannerKind.FAILED, TransferBannerKind.CANCELLED -> TerminalTransferBanner(
                    model = model,
                    onDismiss = onDismiss,
                )
            }
        }
    }
}

@Composable
private fun ActiveTransferBar(
    model: TransferBannerModel,
    link: LinkPresentation,
    onAction: (String, FfiTransferAction) -> Unit,
    onRequestCancel: (FfiTransfer) -> Unit,
    onOpenDetail: (FfiTransfer) -> Unit,
) {
    val t = model.transfer
    val total = t.total.toLong()
    val transferred = t.transferred.toLong()
    val progress = if (total > 0L) {
        (transferred.toFloat() / total.toFloat()).coerceIn(0f, 1f)
    } else {
        0f
    }
    val paused = t.state.equals("paused", ignoreCase = true)
    val hashing = !paused && t.phase.equals("hash", ignoreCase = true)
    val preparing = !paused && !hashing && transferred == 0L &&
        (t.phase.isNullOrBlank() || t.phase.equals("start", true) || t.phase.equals("ack", true))
    val channelLabel = t.channel?.takeIf { it.isNotBlank() }?.let(::normalizeChannelLabel) ?: link.channelLabel
    val speed = rememberTransferSpeed(t)
    val percent = "${(progress * 100f).toInt()}%"
    val statusText = when {
        paused -> "已暂停 · $percent · ${humanSize(transferred)} / ${humanSize(total)}"
        hashing -> "正在校验文件…"
        preparing -> "正在准备文件…"
        else -> buildString {
            append(if (t.direction.equals("send", ignoreCase = true)) "发送中" else "接收中")
            append(" · ")
            if (speed != null) append("${humanSize(speed)}/s · ")
            append(percent)
            if (total > 0L) append(" · ${humanSize(transferred)} / ${humanSize(total)}")
        }
    }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .airCard(
                shape = RoundedCornerShape(20.dp),
                elevation = 12.dp,
                color = AirCard,
                outline = AirHairline,
            )
            .clickable { onOpenDetail(t) }
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .size(34.dp)
                .clip(CircleShape)
                .background(AirBlueSoft),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                if (t.direction.equals("send", ignoreCase = true)) Icons.Filled.Upload else Icons.Filled.Download,
                contentDescription = null,
                tint = AirBlue,
                modifier = Modifier.size(16.dp),
            )
        }
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    if (model.extraCount > 0) "${t.name} 等 ${model.extraCount + 1} 个" else t.name,
                    color = AirInk,
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Spacer(Modifier.width(6.dp))
                Text(
                    channelLabel,
                    color = AirSub,
                    fontSize = 9.5.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    modifier = Modifier
                        .clip(PillShape)
                        .background(Color(0xFFF1F5F9))
                        .padding(horizontal = 6.dp, vertical = 2.dp),
                )
            }
            Spacer(Modifier.height(5.dp))
            if (preparing || hashing) {
                AirProgressBar(
                    progress = null,
                    color = AirBlue,
                    trackColor = AirTrack,
                    modifier = Modifier.fillMaxWidth(),
                )
            } else {
                AirProgressBar(
                    progress = progress,
                    color = if (paused) AirFaint else AirBlue,
                    trackColor = AirTrack,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            Spacer(Modifier.height(5.dp))
            Text(
                statusText,
                color = AirFaint,
                fontSize = 10.5.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (link.relayFallback && !paused) {
                Text(
                    "中继通道速度较慢，建议两台设备连接同一 Wi-Fi",
                    color = AirSub,
                    fontSize = 9.5.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
        }
        Spacer(Modifier.width(8.dp))
        Box(
            Modifier
                .size(32.dp)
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
                .size(32.dp)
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

@Composable
private fun CompletedTransferBanner(
    model: TransferBannerModel,
    link: LinkPresentation,
    onOpenHistory: (String) -> Unit,
) {
    val t = model.transfer
    val channelLabel = t.channel?.takeIf { it.isNotBlank() }?.let(::normalizeChannelLabel) ?: link.channelLabel
    val title = if (t.direction.equals("send", ignoreCase = true)) "已发送" else "已接收"
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .airCard(
                shape = RoundedCornerShape(18.dp),
                elevation = 12.dp,
                color = Color(0xFFECFDF5),
                outline = Color(0xFFBBF7D0),
            )
            .clickable { onOpenHistory(t.direction) }
            .padding(horizontal = 12.dp, vertical = 11.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .size(32.dp)
                .clip(CircleShape)
                .background(Color(0xFFD1FAE5)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                Icons.Filled.Check,
                contentDescription = null,
                tint = Color(0xFF15803D),
                modifier = Modifier.size(17.dp),
            )
        }
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f)) {
            Text(
                "传输完成",
                color = Color(0xFF166534),
                fontSize = 11.5.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                if (model.extraCount > 0) "${t.name} 等 ${model.extraCount + 1} 个文件" else t.name,
                color = Color(0xFF14532D),
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(top = 1.dp),
            )
            Text(
                "$title · $channelLabel · ${humanSize(t.total.toLong())} · 点击查看传输记录",
                color = Color(0xFF15803D),
                fontSize = 10.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(top = 1.dp),
            )
        }
        Spacer(Modifier.width(6.dp))
        Icon(
            Icons.Filled.ChevronRight,
            contentDescription = null,
            tint = Color(0xFF15803D),
            modifier = Modifier.size(18.dp),
        )
    }
}

@Composable
private fun TerminalTransferBanner(
    model: TransferBannerModel,
    onDismiss: (String) -> Unit,
) {
    val t = model.transfer
    val failed = model.kind == TransferBannerKind.FAILED
    val tint = if (failed) AirDanger else AirSub
    val detail = if (failed) CoreHolder.transferErrorMessage(t) else "已取消"
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .airCard(
                shape = RoundedCornerShape(18.dp),
                elevation = 12.dp,
                color = if (failed) Color(0xFFFEF2F2) else AirCard,
                outline = if (failed) Color(0xFFFECACA) else AirHairline,
            )
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .size(32.dp)
                .clip(CircleShape)
                .background(if (failed) Color(0xFFFEE2E2) else Color(0xFFF1F5F9)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                Icons.Filled.Close,
                contentDescription = null,
                tint = tint,
                modifier = Modifier.size(16.dp),
            )
        }
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f)) {
            Text(
                if (failed) "传输失败" else "已取消",
                color = tint,
                fontSize = 11.5.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                t.name,
                color = AirInk,
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                detail,
                color = if (failed) AirDanger else AirFaint,
                fontSize = 10.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Spacer(Modifier.width(6.dp))
        Box(
            Modifier
                .size(32.dp)
                .clip(CircleShape)
                .background(Color(0xFFF4F7FB))
                .clickable { onDismiss(t.transferId) },
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                Icons.Filled.Close,
                contentDescription = "关闭",
                tint = AirSub,
                modifier = Modifier.size(14.dp),
            )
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

internal data class PreviewImage(val bitmap: Bitmap, val width: Int, val height: Int)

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
    path.startsWith("content://") ||
        path.startsWith("file://") ||
        path.substringAfterLast('.', "").lowercase(Locale.getDefault()) in ImageExtensions

/**
 * 按总像素预算选择 2 的幂采样率：普通长图/窄图保持原始分辨率，
 * 只对超大像素图片降采样，避免窄截图在首页被过度缩小后放大发糊。
 */
private fun sampleSize(width: Int, height: Int, target: Int = 0): Int {
    val maxPixels = 4_000_000L
    var sample = 1
    while (sample < 16) {
        val w = (width / sample).coerceAtLeast(1).toLong()
        val h = (height / sample).coerceAtLeast(1).toLong()
        if (w * h <= maxPixels && width / sample >= 1 && height / sample >= 1) break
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

private fun decodeContentUriPreview(context: Context, uriString: String): PreviewImage? =
    runCatchingCancellable {
        val uri = Uri.parse(uriString)
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        context.contentResolver.openInputStream(uri)?.use { stream ->
            BitmapFactory.decodeStream(stream, null, bounds)
        }
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return@runCatchingCancellable null
        val options = BitmapFactory.Options().apply {
            inSampleSize = sampleSize(bounds.outWidth, bounds.outHeight, 1400)
        }
        val bitmap = context.contentResolver.openInputStream(uri)?.use { stream ->
            BitmapFactory.decodeStream(stream, null, options)
        } ?: return@runCatchingCancellable null
        PreviewImage(bitmap = bitmap, width = bounds.outWidth, height = bounds.outHeight)
    }.getOrNull()

@Composable
private fun rememberPreviewImage(item: FeedItem): PreviewImage? {
    val context = LocalContext.current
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
            val fromPath = if (item.path != null && isImagePath(item.path)) {
                if (item.path.startsWith("content://") || item.path.startsWith("file://")) {
                    decodeContentUriPreview(context, item.path)
                } else if (File(item.path).exists()) {
                    decodeFilePreview(item.path)
                } else {
                    null
                }
            } else {
                null
            }
            fromPath ?: item.preview?.takeIf { it.isNotBlank() }?.let { decodeDataUrlPreview(it) }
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
        if (path != null && (path.startsWith("content://") || path.startsWith("file://"))) {
            val uri = Uri.parse(path)
            val bytes = context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                ?: return@runCatchingCancellable false
            val mime = runCatching { context.contentResolver.getType(uri) }.getOrNull().orEmpty()
            val format = ClipboardBridge.normalizeImageFormat(
                format = when {
                    mime.contains("jpeg", ignoreCase = true) || mime.contains("jpg", ignoreCase = true) -> "jpeg"
                    mime.contains("webp", ignoreCase = true) -> "webp"
                    mime.contains("gif", ignoreCase = true) -> "gif"
                    mime.contains("bmp", ignoreCase = true) -> "bmp"
                    else -> normalizeImageFormat(
                        uri.lastPathSegment?.substringAfterLast('.', "")?.takeIf { it.isNotBlank() } ?: "",
                    )
                },
                mime = mime,
                fileName = uri.lastPathSegment,
                bytes = bytes,
            )
            ClipboardBridge.writeRemoteImage(context, bytes, format) != null
        } else if (path != null && File(path).exists()) {
            val bytes = File(path).readBytes()
            val format = ClipboardBridge.normalizeImageFormat(
                format = normalizeImageFormat(path.substringAfterLast('.', "")),
                fileName = path,
                bytes = bytes,
            )
            ClipboardBridge.writeRemoteImage(context, bytes, format) != null
        } else {
            val bitmap = preview?.bitmap ?: return@runCatchingCancellable false
            val out = ByteArrayOutputStream()
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
            val bytes = out.toByteArray()
            val format = ClipboardBridge.normalizeImageFormat(format = "png", bytes = bytes)
            ClipboardBridge.writeRemoteImage(context, bytes, format) != null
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

private fun openLocal(context: Context, path: String): Intent? = runCatchingCancellable {
    val file = File(path)
    val uri = androidx.core.content.FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
    Intent(Intent.ACTION_VIEW).apply {
        setDataAndType(uri, context.contentResolver.getType(uri) ?: "*/*")
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
    }
}.getOrNull()

private fun isDirectLanChannel(channel: String?): Boolean = channel == "lan" || channel == "local_lan"

private fun isTransientFileChannelError(failure: Throwable): Boolean {
    val raw = failure.message.orEmpty()
    return raw.contains("no active peer session", ignoreCase = true) ||
        raw.contains("idle timeout", ignoreCase = true)
}

private fun fileChannelErrorMessage(failure: Throwable): String {
    val raw = failure.message.orEmpty()
    return if (raw.contains("no active peer session", ignoreCase = true)) {
        "文件通道暂未就绪，点击重试"
    } else {
        CoreHolder.exceptionMessage(failure)
    }
}

/** Brief retry window for the file control channel while BLE/iroh finishes settling. */
internal suspend fun <T> retryFileChannelCall(block: suspend () -> T): Result<T> {
    var lastFailure: Throwable? = null
    val attempts = 10
    repeat(attempts) { attempt ->
        try {
            return Result.success(block())
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Throwable) {
            lastFailure = failure
            if (!isTransientFileChannelError(failure) || attempt == attempts - 1) return Result.failure(failure)
            // Give an on-demand Iroh LAN handshake time to settle (bounded),
            // then let the UI show the accurate retry state.
            delay(minOf(350L * (attempt + 1), 1_500L))
        }
    }
    return Result.failure(lastFailure ?: IllegalStateException("no active peer session"))
}

private fun isMobileData(context: Context): Boolean = runCatchingCancellable {
    val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
    caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) && !caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
}.getOrDefault(false)

private fun isOnWifi(context: Context): Boolean = runCatchingCancellable {
    val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
    caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
}.getOrDefault(false)
