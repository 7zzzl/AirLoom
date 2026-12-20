package com.airloom.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.LinkPresentation
import com.airloom.app.ui.components.SettingsHyperOSScaffold
import uniffi.airloom_core.FfiTransfer
import kotlin.math.roundToInt

/** 传输记录覆盖层的生命周期状态，锚点使用窗口坐标系，保证与底部横幅完全对齐。 */
internal data class HistoryOverlayState(
    val id: Long,
    val anchorWindowRect: Rect,
    val direction: String,
    val closing: Boolean = false,
    val restoreUnderlying: Boolean = false,
)

// 与设置页 / 文件页统一的舒展弹簧节奏。
private val HistoryMorphSpring = spring<Float>(dampingRatio = 0.88f, stiffness = 340f)

private fun historySmoothStep(edge0: Float, edge1: Float, value: Float): Float {
    if (edge1 <= edge0) return if (value >= edge1) 1f else 0f
    val t = ((value - edge0) / (edge1 - edge0)).coerceIn(0f, 1f)
    return t * t * (3f - 2f * t)
}

// 展开：0 -> 0.25 横幅淡出；0.15 -> 0.55 传输记录内容淡入。
private fun historyOpenSourceAlpha(t: Float): Float =
    1f - historySmoothStep(0f, 0.25f, t)

private fun historyOpenContentAlpha(t: Float): Float =
    historySmoothStep(0.15f, 0.55f, t)

// 收起：1.0 -> 0.55 列表内容淡出；0.45 -> 0.0 横幅在变形框内淡入。
private fun historyCloseContentAlpha(t: Float): Float =
    historySmoothStep(0.55f, 1f, t)

private fun historyCloseSourceAlpha(t: Float): Float =
    1f - historySmoothStep(0f, 0.45f, t)

private fun historyContentAlpha(t: Float, closing: Boolean): Float =
    if (closing) historyCloseContentAlpha(t) else historyOpenContentAlpha(t)

private fun historySourceAlpha(t: Float, closing: Boolean): Float =
    if (closing) historyCloseSourceAlpha(t) else historyOpenSourceAlpha(t)

private fun historyMorphRect(start: Rect, end: Rect, t: Float): Rect = Rect(
    left = start.left + (end.left - start.left) * t,
    top = start.top + (end.top - start.top) * t,
    right = start.right + (end.right - start.right) * t,
    bottom = start.bottom + (end.bottom - start.bottom) * t,
)

/**
 * 底部传输完成横幅 -> 传输记录全屏页的容器变形动画。
 * 外层纯白实体卡片由单一进度驱动位置、宽高与圆角；内部内容保持 1:1 最终尺寸，
 * 仅通过外层 clipToBounds 裁切，并以错峰交叉淡化完成内容接力。
 */
@Composable
internal fun HistoryMorphOverlay(
    anchorRootRect: Rect,
    selectedTab: String,
    onSelectTab: (String) -> Unit,
    onToast: (String) -> Unit,
    transfers: List<FfiTransfer>,
    link: LinkPresentation,
    closing: Boolean,
    onRequestClose: () -> Unit,
    onRestoreUnderlying: () -> Unit,
    onExitFinished: () -> Unit,
) {
    val density = LocalDensity.current
    val history by CoreHolder.transferHistory.collectAsState()
    val sourceTransfers = remember { transfers }
    val sourceLink = remember { link }
    val progress = remember { Animatable(0f) }
    val latestExit by rememberUpdatedState(onExitFinished)
    val latestRestore by rememberUpdatedState(onRestoreUnderlying)
    val latestOnToast by rememberUpdatedState(onToast)

    var rootSize by remember { mutableStateOf(IntSize.Zero) }
    var rootOrigin by remember { mutableStateOf(Offset.Zero) }

    val startCornerPx = with(density) { 24.dp.toPx() }
    val shadowPx = with(density) { 14.dp.toPx() }

    val localAnchor = if (anchorRootRect.width > 1f && anchorRootRect.height > 1f) {
        anchorRootRect.translate(-rootOrigin.x, -rootOrigin.y)
    } else {
        val sw = rootSize.width.coerceAtLeast(1).toFloat()
        val sh = rootSize.height.coerceAtLeast(1).toFloat()
        Rect(
            left = 16f * density.density,
            top = (sh - 150f * density.density).coerceAtLeast(0f),
            right = (sw - 16f * density.density).coerceAtLeast(1f),
            bottom = (sh - 60f * density.density).coerceAtLeast(1f),
        )
    }
    val anchorWidthDp = with(density) { localAnchor.width.coerceAtLeast(1f).toDp() }

    LaunchedEffect(closing, rootSize) {
        if (rootSize.width <= 0 || rootSize.height <= 0) return@LaunchedEffect
        if (closing) {
            progress.animateTo(0f, HistoryMorphSpring)
            progress.snapTo(0f)
            // 先恢复底层真横幅可见，下一帧再移除覆盖层，杜绝落位白洞。
            latestRestore()
            withFrameNanos { }
            latestExit()
        } else if (progress.value < 1f) {
            progress.animateTo(1f, HistoryMorphSpring)
            progress.snapTo(1f)
        }
    }

    BackHandler(enabled = true) {
        if (!closing) onRequestClose()
    }

    val cardInteraction = remember { MutableInteractionSource() }
    val scrimInteraction = remember { MutableInteractionSource() }

    Box(
        Modifier
            .fillMaxSize()
            .onSizeChanged { rootSize = it }
            .onGloballyPositioned { rootOrigin = it.boundsInRoot().topLeft },
    ) {
        // 背景遮罩
        Box(
            Modifier
                .fillMaxSize()
                .drawBehind {
                    val t = progress.value.coerceIn(0f, 1f)
                    drawRect(Color.Black.copy(alpha = 0.18f * t))
                }
                .clickable(
                    interactionSource = scrimInteraction,
                    indication = null,
                ) {
                    if (!closing) onRequestClose()
                },
        )

        // 外层纯白实体变形卡片
        Box(
            modifier = Modifier
                .offset {
                    val t = progress.value.coerceIn(0f, 1f)
                    val target = Rect(
                        0f,
                        0f,
                        rootSize.width.coerceAtLeast(1).toFloat(),
                        rootSize.height.coerceAtLeast(1).toFloat(),
                    )
                    val rect = historyMorphRect(localAnchor, target, t)
                    IntOffset(rect.left.roundToInt(), rect.top.roundToInt())
                }
                .clickable(
                    interactionSource = cardInteraction,
                    indication = null,
                    onClick = {},
                )
                .graphicsLayer {
                    val t = progress.value.coerceIn(0f, 1f)
                    val radius = startCornerPx * (1f - t)
                    shape = RoundedCornerShape(radius.toDp())
                    clip = true
                    shadowElevation = shadowPx * (1f - t)
                    ambientShadowColor = Color(0x140F172A)
                    spotShadowColor = Color(0x330F172A)
                }
                .clipToBounds()
                .background(Color.White)
                .layout { measurable, constraints ->
                    val t = progress.value.coerceIn(0f, 1f)
                    val targetW = constraints.maxWidth.coerceAtLeast(1)
                    val targetH = constraints.maxHeight.coerceAtLeast(1)
                    val target = Rect(0f, 0f, targetW.toFloat(), targetH.toFloat())
                    val rect = historyMorphRect(localAnchor, target, t)
                    val frameW = rect.width.roundToInt().coerceIn(1, targetW)
                    val frameH = rect.height.roundToInt().coerceIn(1, targetH)
                    // 内容严格按全屏最终尺寸测量，并固定在窗口坐标系中，仅由外层圆角框裁切。
                    val placeable = measurable.measure(Constraints.fixed(targetW, targetH))
                    layout(frameW, frameH) {
                        placeable.place(-rect.left.roundToInt(), -rect.top.roundToInt())
                    }
                },
        ) {
            Box(Modifier.fillMaxSize()) {
                // 目标内容：传输记录页，保持 1:1 全屏布局。
                Box(
                    Modifier
                        .fillMaxSize()
                        .graphicsLayer {
                            val t = progress.value.coerceIn(0f, 1f)
                            alpha = historyContentAlpha(t, closing)
                        },
                ) {
                    SettingsHyperOSScaffold(
                        page = SettingsPage.HISTORY,
                        title = { "传输记录" },
                        pageLevel = { 1 },
                        pageScrollable = { false },
                        hideBackIcon = false,
                        onBack = { if (!closing) onRequestClose() },
                        onBackBtnCoords = {},
                        surfaceColor = Color.White,
                        content = { _, _ ->
                            Box(
                                Modifier
                                    .fillMaxSize()
                                    .navigationBarsPadding(),
                            ) {
                                TransferHistoryPanel(
                                    items = history,
                                    selectedTab = selectedTab,
                                    onSelectTab = onSelectTab,
                                    onToast = { latestOnToast(it) },
                                    modifier = Modifier.fillMaxSize(),
                                )
                            }
                        },
                    )
                }

                // 源内容：底部横幅克隆，固定在原屏幕锚点位置，随变形框裁切淡入淡出。
                Box(
                    Modifier
                        .graphicsLayer {
                            val t = progress.value.coerceIn(0f, 1f)
                            val target = Rect(
                                0f,
                                0f,
                                rootSize.width.coerceAtLeast(1).toFloat(),
                                rootSize.height.coerceAtLeast(1).toFloat(),
                            )
                            val rect = historyMorphRect(localAnchor, target, t)
                            translationX = localAnchor.left - rect.left
                            translationY = localAnchor.top - rect.top
                            alpha = historySourceAlpha(t, closing)
                        }
                        .width(anchorWidthDp),
                ) {
                    TransferPill(
                        transfers = sourceTransfers,
                        link = sourceLink,
                        onAction = { _, _ -> },
                        onRequestCancel = {},
                        onDismiss = {},
                    )
                }

                if (closing) {
                    // 收起过程中吞掉所有指针事件，避免误触底层页面。
                    Box(
                        Modifier
                            .fillMaxSize()
                            .pointerInput(Unit) {
                                awaitPointerEventScope {
                                    while (true) {
                                        awaitPointerEvent(PointerEventPass.Initial)
                                            .changes
                                            .forEach { it.consume() }
                                    }
                                }
                            },
                    )
                }
            }
        }
    }
}
