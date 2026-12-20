package com.airloom.app.ui

import android.view.HapticFeedbackConstants
import android.view.inputmethod.InputMethodManager
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.snapping.rememberSnapFlingBehavior
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredWidth
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.util.lerp
import com.airloom.app.sync.AppIconCache
import com.airloom.app.ui.components.AirLoomDialogTextField
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirBlueSoft
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirFaint
import com.airloom.app.ui.theme.AirHairline
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.AirSub
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.roundToInt

internal enum class SettingsOverlayKind {
    NONE,
    BLUETOOTH_LIMIT,
    WHITELIST,
    DOWNLOAD_DIRECTORY,
    DEVICE_NAME,
    RELAY_URL,
}

/** Shared row titles for the real settings rows and the five overlays. */
internal val SettingsOverlayKind.rowTitle: String
    get() = when (this) {
        SettingsOverlayKind.NONE -> ""
        SettingsOverlayKind.BLUETOOTH_LIMIT -> "蓝牙直传上限"
        SettingsOverlayKind.WHITELIST -> "转发白名单"
        SettingsOverlayKind.DOWNLOAD_DIRECTORY -> "默认下载目录"
        SettingsOverlayKind.DEVICE_NAME -> "本机名称"
        SettingsOverlayKind.RELAY_URL -> "自定义中继地址"
    }

/** Where the tapped row sits in its rounded group card. */
internal enum class SettingsRowSlot { SINGLE, TOP, MIDDLE, BOTTOM }

/** Bounds and corner slot of the tapped row in root px, captured before opening. */
internal data class SettingsOverlayAnchor(
    val rect: Rect,
    val slot: SettingsRowSlot,
    /** 行所在设置卡片的真实边界；横向几何始终以它为终点，避免比父卡片更宽。 */
    val cardRect: Rect = Rect.Zero,
)

/** The single overlay visibility contract used by both the host and the real rows. */
@Immutable
internal data class SettingsOverlayState(
    val activeKey: SettingsOverlayKind = SettingsOverlayKind.NONE,
    val isVisible: Boolean = false,
    val anchor: SettingsOverlayAnchor? = null,
)

internal fun settingsWhitelistRowValue(count: Int): String = "已选 $count 项"

internal fun settingsBluetoothRowValue(mb: Int): String =
    if (mb == 0) "已关闭" else "$mb MB"

internal fun settingsDownloadRowValue(path: String): String {
    val marker = "/storage/emulated/0"
    return if (path.startsWith(marker)) {
        path.removePrefix(marker).ifEmpty { "/内部存储" }
    } else {
        path
    }
}

internal fun settingsRelayRowValue(value: String): String =
    if (value.isBlank()) "默认中继" else value.replace("\n", " ")

/**
 * Shared crossfade contract for morphing white containers (settings overlays and
 * the full-screen file manager). Inside the card the source content (the original
 * row / compact home card) and the destination content are both laid out at 1:1
 * and only crossfade by alpha; geometry never scales either content layer.
 */
internal object MorphCrossfade {
    const val OpenSourceFadeEnd = 0.25f
    const val OpenContentFadeStart = 0.15f
    const val OpenContentFadeEnd = 0.55f

    // 收起阶段（1 -> 0）错峰接力：弹窗内容先彻底淡出，原列表行克隆随后淡入，
    // 中间留出干净间隔，杜绝弹窗标题与列表行标题同框叠加。
    const val CloseContentFadeEnd = 0.72f
    const val CloseSourceFadeEnd = 0.65f
    const val CloseSourceFadeStart = 0.15f

    fun contentAlpha(progress: Float, closing: Boolean): Float {
        val p = progress.coerceIn(0f, 1f)
        return if (closing) {
            // 1.0 -> 0.72 淡出，0.72 以下保持透明。
            smoothStep(CloseContentFadeEnd, 1f, p)
        } else {
            smoothStep(OpenContentFadeStart, OpenContentFadeEnd, p)
        }
    }

    fun sourceAlpha(progress: Float, closing: Boolean): Float {
        val p = progress.coerceIn(0f, 1f)
        if (!closing) {
            return 1f - smoothStep(0f, OpenSourceFadeEnd, p)
        }
        // 0.65 -> 0.15 淡入；0.65 以上保持透明，避免与弹窗内容重叠。
        return 1f - smoothStep(CloseSourceFadeStart, CloseSourceFadeEnd, p)
    }

    private fun smoothStep(edge0: Float, edge1: Float, value: Float): Float {
        if (edge1 <= edge0) return if (value >= edge1) 1f else 0f
        val t = ((value - edge0) / (edge1 - edge0)).coerceIn(0f, 1f)
        return t * t * (3f - 2f * t)
    }
}

/**
 * The settings-overlay motion contract. One spring progress `t` (0 -> 1) drives
 * geometry, corners, scrim and the crossfade of every overlay. The card surface
 * is an opaque white solid from t = 0; the clone of the tapped row and the real
 * dialog content are both rendered at 1:1 and only change alpha.
 */
internal object SettingsOverlayMotion {
    const val ScrimMaxAlpha = 0.28f
    const val CardCornerDp = 22f
    const val RowCornerDp = 20f
    const val ShadowElevationDp = 14f
    const val BorderAlpha = 0.08f

    fun scrimAlpha(progress: Float): Float =
        ScrimMaxAlpha * progress.coerceIn(0f, 1f)

    fun chromeFactor(progress: Float): Float =
        smoothStep(0.06f, 1f, progress.coerceIn(0f, 1f))

    private fun smoothStep(edge0: Float, edge1: Float, value: Float): Float {
        if (edge1 <= edge0) return if (value >= edge1) 1f else 0f
        val t = ((value - edge0) / (edge1 - edge0)).coerceIn(0f, 1f)
        return t * t * (3f - 2f * t)
    }
}

/**
 * Anchors are captured in the coordinate space of the outer full-screen Box that
 * also hosts the overlay. The real settings row deliberately stays fully visible
 * underneath the overlay: it is never hidden with alpha = 0, so there is no frame
 * where the list shows a blank gap before the opaque white card arrives at t = 0,
 * and the row is already in place the moment the card folds back onto it on exit.
 */
internal fun Modifier.settingsOverlayMotion(
    controller: SettingsOverlayController,
    kind: SettingsOverlayKind,
    slot: SettingsRowSlot,
): Modifier = this.onGloballyPositioned { rowCoordinates ->
    controller.recordAnchor(kind, rowCoordinates, slot)
}

/** Records the enclosing SectionCard bounds so overlay horizontal edges lock to the card. */
internal fun Modifier.settingsOverlayCardAnchor(
    controller: SettingsOverlayController,
    vararg kinds: SettingsOverlayKind,
): Modifier = this.onGloballyPositioned { cardCoordinates ->
    controller.recordCardAnchor(kinds, cardCoordinates)
}

// 弹窗容器弹簧：比原先放慢约 50~80ms，末段缓冲更柔顺且不拖沓。
private val SettingsOverlaySpring = spring<Float>(dampingRatio = 0.87f, stiffness = 320f)
// Critically damped and responsive: the card trails the rising IME smoothly rather than
// snapping with the inset. Closing freezes its target rect and ignores later inset changes.
private val SettingsOverlayKeyboardSpring = spring<Float>(dampingRatio = 1f, stiffness = 2400f)

/**
 * Owns the five settings overlays. They live inside the main Window instead of a
 * system Dialog, so opening/closing cannot re-run window insets, change the
 * status-bar appearance or jump the settings page. The page itself never scales.
 */
@Stable
internal class SettingsOverlayController {
    var overlayState by mutableStateOf(SettingsOverlayState())
        private set

    val kind: SettingsOverlayKind get() = overlayState.activeKey
    val isOpen: Boolean get() = overlayState.isVisible && overlayState.activeKey != SettingsOverlayKind.NONE
    val activeAnchor: SettingsOverlayAnchor? get() = overlayState.anchor

    var bluetoothInitialMb by mutableIntStateOf(0)
        private set
    var whitelistInitial by mutableStateOf<Set<String>>(emptySet())
        private set
    var downloadInitialPath by mutableStateOf("")
        private set
    var deviceNameInitial by mutableStateOf("")
        private set
    var relayInitial by mutableStateOf("")
        private set

    private var rootCoordinates: LayoutCoordinates? = null
    private val rowCoordinates = mutableMapOf<SettingsOverlayKind, LayoutCoordinates>()
    private val cardCoordinates = mutableMapOf<SettingsOverlayKind, LayoutCoordinates>()
    private val anchors = mutableMapOf<SettingsOverlayKind, SettingsOverlayAnchor>()

    private var onBluetoothConfirmed: ((Int) -> Unit)? = null
    private var onWhitelistSaved: ((Set<String>) -> Unit)? = null
    private var onDownloadSelected: ((String) -> Unit)? = null
    private var onDeviceNameSaved: ((String) -> Unit)? = null
    private var onRelaySaved: ((String) -> Unit)? = null

    /** Called on the outer full-screen Box that also contains [SettingsOverlayHost]. */
    fun recordRootCoordinates(coordinates: LayoutCoordinates) {
        rootCoordinates = coordinates
        anchors.keys.toList().forEach(::refreshAnchor)
    }

    fun recordAnchor(kind: SettingsOverlayKind, coordinates: LayoutCoordinates, slot: SettingsRowSlot) {
        if (kind == SettingsOverlayKind.NONE) return
        rowCoordinates[kind] = coordinates
        anchors[kind] = SettingsOverlayAnchor(Rect.Zero, slot)
        refreshAnchor(kind)
    }

    fun recordCardAnchor(
        kinds: Array<out SettingsOverlayKind>,
        coordinates: LayoutCoordinates,
    ) {
        kinds.forEach { kind ->
            if (kind == SettingsOverlayKind.NONE) return@forEach
            cardCoordinates[kind] = coordinates
            refreshAnchor(kind)
        }
    }

    private fun refreshAnchor(kind: SettingsOverlayKind) {
        val root = rootCoordinates ?: return
        val row = rowCoordinates[kind] ?: return
        if (!root.isAttached || !row.isAttached) return
        val rect = root.localBoundingBoxOf(row, clipBounds = false)
        if (rect.width > 1f && rect.height > 1f) {
            val slot = anchors[kind]?.slot ?: return
            val card = cardCoordinates[kind]
            val cardRect = if (card != null && card.isAttached) {
                root.localBoundingBoxOf(card, clipBounds = false)
            } else {
                rect
            }
            val safeCardRect = cardRect.takeIf { it.width > 1f && it.height > 1f } ?: rect
            anchors[kind] = SettingsOverlayAnchor(rect, slot, safeCardRect)
        }
    }

    fun openBluetoothLimit(initialMb: Int, onConfirm: (Int) -> Unit) {
        resetPending()
        bluetoothInitialMb = initialMb.coerceIn(0, 10)
        onBluetoothConfirmed = onConfirm
        begin(SettingsOverlayKind.BLUETOOTH_LIMIT)
    }

    fun openWhitelist(initial: Set<String>, onSave: (Set<String>) -> Unit) {
        resetPending()
        whitelistInitial = initial
        onWhitelistSaved = onSave
        begin(SettingsOverlayKind.WHITELIST)
    }

    fun openDownloadDirectory(initialPath: String, onSelect: (String) -> Unit) {
        resetPending()
        downloadInitialPath = initialPath
        onDownloadSelected = onSelect
        begin(SettingsOverlayKind.DOWNLOAD_DIRECTORY)
    }

    fun openDeviceName(initial: String, onSave: (String) -> Unit) {
        resetPending()
        deviceNameInitial = initial
        onDeviceNameSaved = onSave
        begin(SettingsOverlayKind.DEVICE_NAME)
    }

    fun openRelay(initial: String, onSave: (String) -> Unit) {
        resetPending()
        relayInitial = initial
        onRelaySaved = onSave
        begin(SettingsOverlayKind.RELAY_URL)
    }

    /** One atomic snapshot swap: activeKey, visibility and the frozen root anchor change together. */
    private fun begin(next: SettingsOverlayKind) {
        anchors[next]?.let { anchor ->
            overlayState = SettingsOverlayState(activeKey = next, isVisible = true, anchor = anchor)
        }
    }

    fun completeBluetooth(value: Int) {
        val callback = onBluetoothConfirmed
        clear()
        callback?.invoke(value)
    }

    fun completeWhitelist(value: Set<String>) {
        val callback = onWhitelistSaved
        clear()
        callback?.invoke(value)
    }

    fun completeDownload(path: String) {
        val callback = onDownloadSelected
        clear()
        callback?.invoke(path)
    }

    fun completeDeviceName(value: String) {
        val callback = onDeviceNameSaved
        clear()
        callback?.invoke(value)
    }

    fun completeRelay(value: String) {
        val callback = onRelaySaved
        clear()
        callback?.invoke(value)
    }

    /** Called only after the closing spring has actually reached zero. */
    fun clear() {
        overlayState = SettingsOverlayState()
        resetPending()
    }

    private fun resetPending() {
        bluetoothInitialMb = 0
        whitelistInitial = emptySet()
        downloadInitialPath = ""
        deviceNameInitial = ""
        relayInitial = ""
        onBluetoothConfirmed = null
        onWhitelistSaved = null
        onDownloadSelected = null
        onDeviceNameSaved = null
        onRelaySaved = null
    }
}

@Composable
internal fun SettingsOverlayHost(controller: SettingsOverlayController) {
    val state = controller.overlayState
    if (!state.isVisible) return
    key(state.activeKey) {
        when (state.activeKey) {
            SettingsOverlayKind.NONE -> Unit
            SettingsOverlayKind.BLUETOOTH_LIMIT -> BluetoothLimitOverlay(
                controller = controller,
                initialMb = controller.bluetoothInitialMb,
                onDismiss = { controller.clear() },
                onConfirm = { controller.completeBluetooth(it) },
            )
            SettingsOverlayKind.WHITELIST -> AppPickerOverlay(
                controller = controller,
                selected = controller.whitelistInitial,
                onDismiss = { controller.clear() },
                onSave = { controller.completeWhitelist(it) },
            )
            SettingsOverlayKind.DOWNLOAD_DIRECTORY -> DownloadDirectoryOverlay(
                controller = controller,
                initialPath = controller.downloadInitialPath,
                onDismiss = { controller.clear() },
                onSelect = { controller.completeDownload(it) },
            )
            SettingsOverlayKind.DEVICE_NAME -> TextSettingOverlay(
                controller = controller,
                kind = SettingsOverlayKind.DEVICE_NAME,
                title = SettingsOverlayKind.DEVICE_NAME.rowTitle,
                hint = "留空则跟随系统蓝牙名称",
                placeholder = "请输入设备名称",
                initialValue = controller.deviceNameInitial,
                singleLine = true,
                onDismiss = { controller.clear() },
                onSave = { controller.completeDeviceName(it) },
            )
            SettingsOverlayKind.RELAY_URL -> TextSettingOverlay(
                controller = controller,
                kind = SettingsOverlayKind.RELAY_URL,
                title = SettingsOverlayKind.RELAY_URL.rowTitle,
                hint = "每行一个 https://…；留空使用默认",
                placeholder = "https://…",
                initialValue = controller.relayInitial,
                singleLine = false,
                onDismiss = { controller.clear() },
                onSave = { controller.completeRelay(it) },
            )
        }
    }
}

/** Immutable viewport snapshot. It is captured once per opening so IME resizes cannot re-target it. */
private data class SettingsOverlayEnvironment(
    val widthPx: Float,
    val heightPx: Float,
    val safeTopPx: Float,
    val safeBottomPx: Float,
)

private class SettingsOverlayEnvironmentHolder {
    var value: SettingsOverlayEnvironment? = null
}

/** The frozen target rect of the closing journey, captured when closing begins. */
private class SettingsOverlayCloseStart {
    var target: Rect? = null
}

private fun lerpRect(start: Rect, end: Rect, tRaw: Float): Rect {
    val t = tRaw.coerceIn(0f, 1f)
    // 横向收敛略早于纵向：收起时高度尚未完全落回单行，左右边缘已先贴合卡片精确边界。
    val horizontalT = ((t - 0.12f) / 0.88f).coerceIn(0f, 1f)
    return Rect(
        left = lerp(start.left, end.left, horizontalT),
        top = lerp(start.top, end.top, t),
        right = lerp(start.right, end.right, horizontalT),
        bottom = lerp(start.bottom, end.bottom, t),
    )
}

private fun overlayCornerPath(size: Size, radii: FloatArray): Path = Path().apply {
    addRoundRect(
        RoundRect(
            0f,
            0f,
            size.width,
            size.height,
            CornerRadius(radii[0]),
            CornerRadius(radii[1]),
            CornerRadius(radii[2]),
            CornerRadius(radii[3]),
        ),
    )
}

/**
 * Nearest-to-the-row placement: keep the anchor's left and exact width, center the
 * natural content height on the tapped row, then clamp between the top safe inset
 * and the bottom breathing room. The target never changes the x axis.
 */
private fun calculateOverlayTarget(
    environment: SettingsOverlayEnvironment,
    anchor: Rect,
    naturalHeightPx: Float,
): Rect {
    val safeTop = environment.safeTopPx
    val safeBottom = environment.safeBottomPx
    val available = (safeBottom - safeTop).coerceAtLeast(1f)
    val height = naturalHeightPx.coerceIn(1f, available)
    val idealTop = anchor.center.y - height / 2f
    val top = idealTop.coerceIn(safeTop, (safeBottom - height).coerceAtLeast(safeTop))
    return Rect(left = anchor.left, top = top, right = anchor.right, bottom = top + height)
}

private fun requiredOverlayKeyboardLift(
    environment: SettingsOverlayEnvironment,
    baseTarget: Rect,
    rootHeightPx: Float,
    imeBottomPx: Float,
    bottomGapPx: Float,
): Float {
    val visibleBottom = if (rootHeightPx < environment.heightPx - 1f) {
        rootHeightPx
    } else {
        environment.heightPx - imeBottomPx.coerceAtLeast(0f)
    }
    val allowedBottom = minOf(environment.safeBottomPx, visibleBottom - bottomGapPx)
    val requiredShift = (baseTarget.bottom - allowedBottom).coerceAtLeast(0f)
    val topRoom = (baseTarget.top - environment.safeTopPx).coerceAtLeast(0f)
    return requiredShift.coerceAtMost(topRoom)
}

private fun overlayCornerRadiiPx(
    slot: SettingsRowSlot,
    progress: Float,
    targetPx: Float,
    rowPx: Float,
): FloatArray {
    val settled = progress.coerceIn(0f, 1f)
    val edge = lerp(rowPx, targetPx, settled)
    val inner = targetPx * settled
    return when (slot) {
        SettingsRowSlot.SINGLE -> floatArrayOf(edge, edge, edge, edge)
        SettingsRowSlot.TOP -> floatArrayOf(edge, edge, inner, inner)
        SettingsRowSlot.BOTTOM -> floatArrayOf(inner, inner, edge, edge)
        SettingsRowSlot.MIDDLE -> floatArrayOf(inner, inner, inner, inner)
    }
}

private fun frozenOverlayRowValue(
    kind: SettingsOverlayKind,
    controller: SettingsOverlayController,
): String = when (kind) {
    SettingsOverlayKind.NONE -> ""
    SettingsOverlayKind.BLUETOOTH_LIMIT -> settingsBluetoothRowValue(controller.bluetoothInitialMb)
    SettingsOverlayKind.WHITELIST -> settingsWhitelistRowValue(controller.whitelistInitial.size)
    SettingsOverlayKind.DOWNLOAD_DIRECTORY -> settingsDownloadRowValue(controller.downloadInitialPath)
    SettingsOverlayKind.DEVICE_NAME -> controller.deviceNameInitial
    SettingsOverlayKind.RELAY_URL -> settingsRelayRowValue(controller.relayInitial)
}

/**
 * One pure-Box top-level overlay in the existing Window. A single Animatable drives
 * geometry, the four independent radii, the scrim and the alpha crossfade of one
 * pure-white frame. Both the original-row clone and the dialog content keep their
 * 1:1 final layout at all times; the card clips them while its Rect morphs. The
 * native settings page behind it never scales or moves.
 */
@Composable
internal fun SettingsOverlayFrame(
    controller: SettingsOverlayController,
    kind: SettingsOverlayKind,
    closing: Boolean,
    onExitFinished: () -> Unit,
    onBack: () -> Unit,
    onScrimClick: () -> Unit,
    fixedHeight: Dp? = null,
    content: @Composable () -> Unit,
) {
    val density = LocalDensity.current
    val densityScale = density.density
    val view = LocalView.current
    val focusManager = LocalFocusManager.current
    val keyboardController = LocalSoftwareKeyboardController.current
    val progress = remember(kind) { Animatable(0f) }
    val latestExit by rememberUpdatedState(onExitFinished)
    val active = remember(kind) { controller.activeAnchor }
        ?: SettingsOverlayAnchor(Rect.Zero, SettingsRowSlot.SINGLE, Rect.Zero)
    val rowAnchorRect = active.rect
    val cardBounds = active.cardRect.takeIf { it.width > 1f } ?: rowAnchorRect
    // 横向（left/right/width）严格锁定到源设置卡片真实边界；纵向沿用被点击行位置。
    val anchorRect = Rect(
        left = cardBounds.left,
        top = rowAnchorRect.top,
        right = cardBounds.right,
        bottom = rowAnchorRect.bottom,
    )
    val slot = active.slot
    val anchorWidthPx = anchorRect.width.coerceAtLeast(1f)
    val anchorWidthDp = with(density) { anchorWidthPx.toDp() }
    val topGapPx = with(density) { 12.dp.toPx() }
    val bottomGapPx = with(density) { 16.dp.toPx() }
    val targetCornerPx = with(density) { SettingsOverlayMotion.CardCornerDp.dp.toPx() }
    val rowCornerPx = with(density) { SettingsOverlayMotion.RowCornerDp.dp.toPx() }

    var rootSize by remember { mutableStateOf(IntSize.Zero) }
    var naturalHeightPx by remember(kind) { mutableIntStateOf(0) }
    val statusTopPx = WindowInsets.statusBars.getTop(density).toFloat()
    val navigationBottomPx = WindowInsets.navigationBars.getBottom(density).toFloat()
    val imeBottomPx = WindowInsets.ime.getBottom(density).toFloat()

    val environmentHolder = remember(kind) { SettingsOverlayEnvironmentHolder() }
    val environment = environmentHolder.value ?: if (rootSize.width > 0 && rootSize.height > 0) {
        SettingsOverlayEnvironment(
            widthPx = rootSize.width.toFloat(),
            heightPx = rootSize.height.toFloat(),
            safeTopPx = statusTopPx + topGapPx,
            safeBottomPx = (rootSize.height - navigationBottomPx - bottomGapPx)
                .coerceAtLeast(statusTopPx + topGapPx + 1f),
        ).also { environmentHolder.value = it }
    } else {
        null
    }
    val ready = environment != null && naturalHeightPx > 0
    val baseTarget = if (environment != null && naturalHeightPx > 0) {
        calculateOverlayTarget(environment, anchorRect, naturalHeightPx.toFloat())
    } else {
        anchorRect
    }

    // Only a real overlap produces a lift. The relative spring follows IME insets
    // smoothly while the overlay is open; closing freezes the target rect below.
    val requiredLift = if (environment != null && ready) {
        requiredOverlayKeyboardLift(
            environment = environment,
            baseTarget = baseTarget,
            rootHeightPx = rootSize.height.toFloat(),
            imeBottomPx = imeBottomPx,
            bottomGapPx = bottomGapPx,
        )
    } else {
        0f
    }
    val keyboardLiftState = animateFloatAsState(
        targetValue = requiredLift,
        animationSpec = SettingsOverlayKeyboardSpring,
        label = "settingsOverlayKeyboardLift",
    )
    val closeStart = remember(kind) { SettingsOverlayCloseStart() }
    val frozenRowValue = remember(kind) { frozenOverlayRowValue(kind, controller) }

    fun computeOpenTarget(): Rect {
        val env = environmentHolder.value ?: return anchorRect
        val natural = naturalHeightPx
        if (rootSize.width <= 0 || rootSize.height <= 0 || natural <= 0) return anchorRect
        val base = calculateOverlayTarget(env, anchorRect, natural.toFloat())
        val lift = keyboardLiftState.value
        return Rect(base.left, base.top - lift, base.right, base.bottom - lift)
    }

    fun resolvedTarget(): Rect {
        if (closing) {
            return closeStart.target ?: computeOpenTarget().also { closeStart.target = it }
        }
        closeStart.target = null
        return computeOpenTarget()
    }

    LaunchedEffect(kind, closing, ready) {
        if (closing) {
            if (closeStart.target == null) closeStart.target = computeOpenTarget()
            // Stop typing first, then fold straight back to the original row rect.
            focusManager.clearFocus(force = true)
            keyboardController?.hide()
            view.context.getSystemService(InputMethodManager::class.java)
                ?.hideSoftInputFromWindow(view.windowToken, 0)
            progress.animateTo(0f, SettingsOverlaySpring)
            progress.snapTo(0f)
            // Keep the fully folded card on screen for one committed frame; the
            // original row is already intact beneath it, so removing the overlay
            // on the next frame cannot leave a blank gap.
            withFrameNanos { }
            latestExit()
        } else if (ready) {
            progress.animateTo(1f, SettingsOverlaySpring)
            progress.snapTo(1f)
        }
    }
    BackHandler(enabled = true) {
        if (!closing) onBack()
    }

    val scrimInteraction = remember(kind) { MutableInteractionSource() }
    val cardInteraction = remember(kind) { MutableInteractionSource() }

    Box(
        Modifier
            .fillMaxSize()
            .onSizeChanged { rootSize = it },
    ) {
        Box(
            Modifier
                .fillMaxSize()
                .drawBehind {
                    val t = progress.value.coerceIn(0f, 1f)
                    drawRect(Color.Black.copy(alpha = SettingsOverlayMotion.scrimAlpha(t)))
                }
                .clickable(interactionSource = scrimInteraction, indication = null) {
                    if (!closing) onScrimClick()
                },
        )
        Box(
            Modifier
                .offset {
                    val t = progress.value.coerceIn(0f, 1f)
                    val rect = lerpRect(anchorRect, resolvedTarget(), t)
                    IntOffset(rect.left.roundToInt(), rect.top.roundToInt())
                }
                // This no-op consumer sits inside offset/layout so its hit area is
                // exactly the visible card.
                .clickable(interactionSource = cardInteraction, indication = null, onClick = {})
                .graphicsLayer {
                    val t = progress.value.coerceIn(0f, 1f)
                    val radii = overlayCornerRadiiPx(slot, t, targetCornerPx, rowCornerPx)
                    shape = RoundedCornerShape(
                        topStart = radii[0].toDp(),
                        topEnd = radii[1].toDp(),
                        bottomEnd = radii[2].toDp(),
                        bottomStart = radii[3].toDp(),
                    )
                    clip = true
                    val chrome = SettingsOverlayMotion.chromeFactor(t)
                    shadowElevation = SettingsOverlayMotion.ShadowElevationDp * chrome * densityScale
                    ambientShadowColor = Color(0x140F172A)
                    spotShadowColor = Color(0x330F172A)
                }
                .clipToBounds()
                // Opaque solid white on every frame, including t = 0, so the card
                // never punches a hole over the row it grows out of.
                .background(Color.White)
                .drawWithContent {
                    drawContent()
                    val t = progress.value.coerceIn(0f, 1f)
                    val chrome = SettingsOverlayMotion.chromeFactor(t)
                    if (chrome > 0.001f) {
                        val radii = overlayCornerRadiiPx(slot, t, targetCornerPx, rowCornerPx)
                        drawPath(
                            path = overlayCornerPath(size, radii),
                            color = Color.Black.copy(alpha = SettingsOverlayMotion.BorderAlpha * chrome),
                            style = Stroke(width = 0.5.dp.toPx()),
                        )
                    }
                }
                .layout { measurable, constraints ->
                    val t = progress.value.coerceIn(0f, 1f)
                    val target = resolvedTarget()
                    val rect = lerpRect(anchorRect, target, t)
                    val maxW = constraints.maxWidth.coerceAtLeast(1)
                    val maxH = constraints.maxHeight.coerceAtLeast(1)
                    val finalWidth = target.width.roundToInt().coerceIn(1, maxW)
                    val frameW = rect.width.roundToInt().coerceIn(1, maxW)
                    val frameH = rect.height.roundToInt().coerceIn(1, maxH)
                    // Measure the dialog content once at its final width and let the
                    // card clip it while expanding, so text never re-wraps or gets
                    // squeezed into a narrow card.
                    val placeable = measurable.measure(
                        Constraints(minWidth = finalWidth, maxWidth = finalWidth),
                    )
                    layout(frameW, frameH) {
                        placeable.place(((frameW - finalWidth) / 2f).roundToInt(), 0)
                    }
                },
        ) {
            Box(
                Modifier
                    .requiredWidth(anchorWidthDp)
                    .onSizeChanged { naturalHeightPx = it.height },
            ) {
                // 1:1 clone of the tapped settings row. It fades out at the start of
                // opening and fades back in during the second half of closing, so the
                // shrinking card already looks like the original list row again.
                Box(
                    Modifier
                        .requiredWidth(anchorWidthDp)
                        .graphicsLayer {
                            val t = progress.value.coerceIn(0f, 1f)
                            alpha = MorphCrossfade.sourceAlpha(t, closing)
                        },
                ) {
                    SettingChevronRow(
                        title = kind.rowTitle,
                        value = frozenRowValue,
                        onClick = null,
                    )
                }
                // Real dialog content: always laid out at its 1:1 final width/height and
                // clipped by the outer card. No scaleX / scaleY is ever applied here.
                Box(
                    Modifier
                        .requiredWidth(anchorWidthDp)
                        .then(if (fixedHeight != null) Modifier.height(fixedHeight) else Modifier)
                        .graphicsLayer {
                            val t = progress.value.coerceIn(0f, 1f)
                            alpha = MorphCrossfade.contentAlpha(t, closing)
                        },
                ) {
                    content()
                }
            }
            if (closing) {
                Box(
                    Modifier
                        .fillMaxSize()
                        .pointerInput(kind) {
                            awaitPointerEventScope {
                                while (true) {
                                    awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
                                }
                            }
                        },
                )
            }
        }
    }
}

@Composable
private fun BluetoothLimitOverlay(
    controller: SettingsOverlayController,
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

    var closing by remember { mutableStateOf(false) }
    var pendingAction by remember { mutableStateOf<(() -> Unit)?>(null) }
    fun closePage(action: () -> Unit) {
        if (!closing) {
            pendingAction = action
            closing = true
        }
    }

    SettingsOverlayFrame(
        controller = controller,
        kind = SettingsOverlayKind.BLUETOOTH_LIMIT,
        closing = closing,
        onExitFinished = {
            val action = pendingAction
            pendingAction = null
            action?.invoke()
        },
        onBack = { closePage(onDismiss) },
        onScrimClick = { closePage(onDismiss) },
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 18.dp, vertical = 16.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(
                "蓝牙直传上限",
                color = AirInk,
                fontSize = 17.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                "选择可优先走蓝牙的文件大小上限",
                color = AirSub,
                fontSize = 11.5.sp,
                modifier = Modifier.padding(top = 3.dp),
            )
            Spacer(Modifier.height(12.dp))

            Box(
                Modifier
                    .fillMaxWidth()
                    .height(rowHeight * 5),
                contentAlignment = Alignment.Center,
            ) {
                Box(
                    Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 8.dp)
                        .height(44.dp)
                        .clip(RoundedCornerShape(14.dp))
                        .background(com.airloom.app.ui.theme.AirCanvas),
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
                                    interactionSource = remember { MutableInteractionSource() },
                                    indication = null,
                                ) {
                                    scope.launch { listState.animateScrollToItem(index) }
                                },
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                value.toString(),
                                color = if (active) AirInk else AirSub,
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

                Text(
                    "MB",
                    color = AirInk,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.offset(x = 26.dp, y = 1.dp),
                )

                Box(
                    Modifier
                        .align(Alignment.TopCenter)
                        .fillMaxWidth()
                        .height(46.dp)
                        .background(Brush.verticalGradient(listOf(AirCard, Color.Transparent))),
                )
                Box(
                    Modifier
                        .align(Alignment.BottomCenter)
                        .fillMaxWidth()
                        .height(46.dp)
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
                color = AirSub,
                fontSize = 11.5.sp,
                lineHeight = 17.sp,
                textAlign = TextAlign.Center,
                modifier = Modifier.padding(horizontal = 4.dp),
            )

            Spacer(Modifier.height(16.dp))
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                AirLoomPanelSecondaryButton(
                    text = "取消",
                    modifier = Modifier
                        .weight(1f)
                        .height(46.dp),
                    onClick = { closePage(onDismiss) },
                )
                AirLoomPanelPrimaryButton(
                    text = "确定",
                    modifier = Modifier
                        .weight(1.35f)
                        .height(46.dp),
                    onClick = {
                        if (!closing) closePage { onConfirm(centeredMb) }
                    },
                )
            }
        }
    }
}

@Composable
private fun AppPickerOverlay(
    controller: SettingsOverlayController,
    selected: Set<String>,
    onDismiss: () -> Unit,
    onSave: (Set<String>) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var query by remember { mutableStateOf("") }
    val selection = remember(selected) { WhitelistSelectionState(selected) }
    val preloadedApps by AppIconCache.whitelistApps.collectAsState()
    val listState = rememberLazyListState()
    var closing by remember { mutableStateOf(false) }
    var pendingAction by remember { mutableStateOf<(() -> Unit)?>(null) }
    fun closePanel(action: () -> Unit) {
        if (!closing) {
            pendingAction = action
            closing = true
        }
    }

    LaunchedEffect(Unit) {
        AppIconCache.warmUpWhitelistApps(context, scope)
    }
    val filtered = remember(query, preloadedApps) {
        val apps = preloadedApps ?: return@remember emptyList()
        if (query.isBlank()) apps
        else apps.filter {
            it.label.contains(query, ignoreCase = true) ||
                it.pkg.contains(query, ignoreCase = true)
        }
    }
    val groups = remember(filtered) {
        if (filtered.isEmpty()) return@remember emptyList()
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
    val allFilteredSelected by remember(filtered) {
        derivedStateOf {
            filtered.isNotEmpty() && filtered.all { selection.isChecked(it.pkg) }
        }
    }
    val cardHeight = (LocalConfiguration.current.screenHeightDp.dp * 0.72f)

    SettingsOverlayFrame(
        controller = controller,
        kind = SettingsOverlayKind.WHITELIST,
        closing = closing,
        onExitFinished = {
            val action = pendingAction
            pendingAction = null
            action?.invoke()
        },
        onBack = { closePanel(onDismiss) },
        onScrimClick = { closePanel(onDismiss) },
        fixedHeight = cardHeight,
    ) {
        Column(
            Modifier.fillMaxSize(),
        ) {
            Column(
                Modifier
                    .fillMaxWidth()
                    .padding(start = 18.dp, end = 14.dp, top = 16.dp),
            ) {
                Row(
                    Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            "通知转发白名单",
                            color = AirInk,
                            fontSize = 17.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            "已选 ${selection.count} 项",
                            color = AirBlue,
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.padding(top = 3.dp),
                        )
                    }
                    WhitelistToggleAllButton(
                        text = if (allFilteredSelected) "取消全选" else "全选",
                        onClick = {
                            val target = !allFilteredSelected
                            selection.setChecked(filtered.map { it.pkg }, target)
                        },
                    )
                }
                Spacer(Modifier.height(10.dp))
                AirLoomDialogTextField(
                    value = query,
                    onValueChange = { query = it },
                    placeholder = "搜索应用",
                    singleLine = true,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(end = 4.dp),
                )
                Spacer(Modifier.height(10.dp))
            }
            Box(
                Modifier
                    .fillMaxWidth()
                    .height(1.dp)
                    .background(AirHairline),
            )
            Box(
                Modifier
                    .weight(1f)
                    .fillMaxWidth(),
            ) {
                if (preloadedApps == null) {
                    WhitelistLoadingSkeleton()
                } else {
                    Box(Modifier.fillMaxSize()) {
                        if (groups.isEmpty()) {
                            Text(
                                "没有匹配的应用",
                                color = AirFaint,
                                fontSize = 12.sp,
                                modifier = Modifier.align(Alignment.Center),
                            )
                        } else {
                            Row(Modifier.fillMaxSize()) {
                                LazyColumn(
                                    state = listState,
                                    modifier = Modifier
                                        .weight(1f)
                                        .fillMaxHeight(),
                                    contentPadding = PaddingValues(bottom = 8.dp),
                                    verticalArrangement = Arrangement.spacedBy(2.dp),
                                ) {
                                    groups.forEach { (letter, groupApps) ->
                                        item(key = "head-$letter") {
                                            Text(
                                                if (letter == '★') "常用应用" else letter.toString(),
                                                color = if (letter == '★') AirBlue else AirFaint,
                                                fontSize = 10.5.sp,
                                                fontWeight = FontWeight.SemiBold,
                                                modifier = Modifier.padding(start = 16.dp, top = 10.dp, bottom = 3.dp),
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
            }
            Box(
                Modifier
                    .fillMaxWidth()
                    .height(1.dp)
                    .background(AirHairline),
            )
            Row(
                Modifier
                    .fillMaxWidth()
                    .padding(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                AirLoomPanelSecondaryButton(
                    text = "取消",
                    modifier = Modifier
                        .weight(1f)
                        .height(46.dp),
                    onClick = { closePanel(onDismiss) },
                )
                Spacer(Modifier.width(10.dp))
                AirLoomPanelPrimaryButton(
                    text = "完成",
                    modifier = Modifier
                        .weight(1.35f)
                        .height(46.dp),
                    onClick = {
                        if (!closing) {
                            val snapshot = selection.snapshot()
                            closePanel { onSave(snapshot) }
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun TextSettingOverlay(
    controller: SettingsOverlayController,
    kind: SettingsOverlayKind,
    title: String,
    hint: String,
    placeholder: String,
    initialValue: String,
    singleLine: Boolean,
    onDismiss: () -> Unit,
    onSave: (String) -> Unit,
) {
    var text by remember { mutableStateOf(initialValue) }
    var closing by remember { mutableStateOf(false) }
    var pendingAction by remember { mutableStateOf<(() -> Unit)?>(null) }
    fun closePage(action: () -> Unit) {
        if (!closing) {
            pendingAction = action
            closing = true
        }
    }

    SettingsOverlayFrame(
        controller = controller,
        kind = kind,
        closing = closing,
        onExitFinished = {
            val action = pendingAction
            pendingAction = null
            action?.invoke()
        },
        onBack = { closePage(onDismiss) },
        onScrimClick = { closePage(onDismiss) },
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp, vertical = 20.dp),
        ) {
            Text(
                title,
                color = AirInk,
                fontSize = 17.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Spacer(Modifier.height(12.dp))
            Text(
                hint,
                color = AirSub,
                fontSize = 11.5.sp,
                lineHeight = 16.sp,
                modifier = Modifier.padding(bottom = 8.dp),
            )
            AirLoomDialogTextField(
                value = text,
                onValueChange = { value -> if (!closing) text = value },
                placeholder = placeholder,
                singleLine = singleLine,
                modifier = Modifier.fillMaxWidth(),
            )
            Spacer(Modifier.height(18.dp))
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.End),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OverlayTextActionButton(
                    text = "取消",
                    primary = false,
                    enabled = !closing,
                    onClick = { closePage(onDismiss) },
                )
                OverlayTextActionButton(
                    text = "保存",
                    primary = true,
                    enabled = !closing,
                    onClick = {
                        if (!closing) {
                            val next = text.trim()
                            closePage { onSave(next) }
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun OverlayTextActionButton(
    text: String,
    primary: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    Box(
        modifier = Modifier
            .heightIn(min = 40.dp)
            .clip(RoundedCornerShape(12.dp))
            .background(
                if (primary) {
                    if (enabled) AirBlue else AirBlue.copy(alpha = 0.38f)
                } else {
                    Color(0xFFF1F4F8)
                },
            )
            .clickable(
                enabled = enabled,
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick,
            )
            .padding(horizontal = 18.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text,
            color = if (primary) Color.White else AirSub,
            fontSize = 14.sp,
            fontWeight = if (primary) FontWeight.SemiBold else FontWeight.Medium,
        )
    }
}

@Composable
private fun WhitelistLoadingSkeleton() {
    val widths = listOf(148.dp, 118.dp, 164.dp, 134.dp, 104.dp)
    Column(
        Modifier
            .fillMaxSize()
            .padding(start = 16.dp, end = 16.dp, top = 18.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        widths.forEach { width ->
            Box(
                Modifier
                    .width(width)
                    .height(14.dp)
                    .clip(RoundedCornerShape(7.dp))
                    .background(Color(0xFFEEF2F7)),
            )
        }
    }
}

@Composable
private fun WhitelistToggleAllButton(
    text: String,
    onClick: () -> Unit,
) {
    Box(
        Modifier
            .clip(CircleShape)
            .background(AirBlueSoft)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick,
            )
            .padding(horizontal = 12.dp, vertical = 7.dp),
    ) {
        Text(
            text,
            color = AirBlue,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}
