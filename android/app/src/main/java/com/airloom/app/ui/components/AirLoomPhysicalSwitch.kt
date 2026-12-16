package com.airloom.app.ui.components

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * AirLoom 物理可拖动胶囊开关
 * - 外层固定 3.dp 内缩安全区，物理上彻底杜绝“贴死边”和“右侧留空不对称”
 * - 无任何 Material 默认黑色点击波纹/光晕
 * - 同时支持点击切换与按住横向拖动，松手带干脆轻弹回弹
 */
@Composable
fun AirLoomPhysicalSwitch(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    activeColor: Color = Color(0xFF2563EB),
    inactiveColor: Color = Color(0xFFD5DCE6)
) {
    val trackWidth = 52.dp
    val trackHeight = 30.dp
    val trackPadding = 3.dp
    val safeWidth = trackWidth - trackPadding * 2 // 46.dp
    val thumbRestSize = trackHeight - trackPadding * 2 // 24.dp
    val thumbDragWidth = 29.dp

    val density = LocalDensity.current
    val viewConfig = LocalViewConfiguration.current
    val scope = rememberCoroutineScope()

    val currentChecked by rememberUpdatedState(checked)
    val currentOnCheckedChange by rememberUpdatedState(onCheckedChange)

    val progress = remember { Animatable(if (checked) 1f else 0f) }
    var isPressed by remember { mutableStateOf(false) }
    var isDragging by remember { mutableStateOf(false) }

    val bounceSpring = remember {
        spring<Float>(dampingRatio = 0.60f, stiffness = 480f)
    }

    val safeWidthPxFixed = remember(density) { with(density) { safeWidth.toPx() } }
    val overshootLimitPx = remember(density) { with(density) { 1.5.dp.toPx() } }

    // 外部状态变化（如互斥开关联动关闭）时平滑同步
    LaunchedEffect(checked) {
        if (!isDragging) {
            progress.animateTo(if (checked) 1f else 0f, bounceSpring)
        }
    }

    val thumbWidth by animateDpAsState(
        targetValue = if (isPressed || isDragging) thumbDragWidth else thumbRestSize,
        animationSpec = spring(dampingRatio = 0.72f, stiffness = 520f),
        label = "switch_thumb_width"
    )
    val thumbWidthPx = with(density) { thumbWidth.toPx() }
    val currentMaxTravelPx by rememberUpdatedState((safeWidthPxFixed - thumbWidthPx).coerceAtLeast(0f))

    val clampedProgress = progress.value.coerceIn(0f, 1f)
    val trackColor = lerp(inactiveColor, activeColor, clampedProgress)

    Box(
        modifier = modifier
            .size(width = trackWidth, height = trackHeight)
            .clip(CircleShape)
            .background(if (enabled) trackColor else trackColor.copy(alpha = 0.45f))
            .pointerInput(enabled) {
                if (!enabled) return@pointerInput
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    down.consume()
                    isPressed = true
                    isDragging = false

                    val startProgress = progress.value.coerceIn(0f, 1f)
                    var totalDragX = 0f
                    var lastDx = 0f
                    val dragThreshold = viewConfig.touchSlop * 0.5f

                    try {
                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull { it.id == down.id } ?: break
                            if (!change.pressed) {
                                change.consume()
                                break
                            }
                            val dx = change.positionChange().x
                            if (dx != 0f) {
                                lastDx = dx
                                totalDragX += dx
                                if (!isDragging && abs(totalDragX) > dragThreshold) {
                                    isDragging = true
                                }
                                val travel = currentMaxTravelPx
                                if (isDragging && travel > 0f) {
                                    change.consume()
                                    val next = (startProgress + totalDragX / travel).coerceIn(0f, 1f)
                                    scope.launch { progress.snapTo(next) }
                                }
                            }
                        }

                        // 轻拨方向容错 + 过半吸附
                        val target = if (isDragging) {
                            when {
                                lastDx > 6f && progress.value > 0.25f -> true
                                lastDx < -6f && progress.value < 0.75f -> false
                                else -> progress.value >= 0.5f
                            }
                        } else {
                            !currentChecked
                        }

                        if (target != currentChecked) {
                            currentOnCheckedChange(target)
                        }
                        scope.launch {
                            progress.animateTo(if (target) 1f else 0f, bounceSpring)
                        }
                    } finally {
                        isPressed = false
                        isDragging = false
                    }
                }
            }
            .padding(trackPadding),
        contentAlignment = Alignment.CenterStart
    ) {
        val visualX = (currentMaxTravelPx * progress.value).coerceIn(
            -overshootLimitPx,
            currentMaxTravelPx + overshootLimitPx
        )

        Box(
            modifier = Modifier
                .offset { IntOffset(visualX.roundToInt(), 0) }
                .width(thumbWidth)
                .height(thumbRestSize)
                .shadow(
                    elevation = if (isPressed || isDragging) 3.dp else 2.dp,
                    shape = CircleShape,
                    ambientColor = Color(0x220F172A),
                    spotColor = Color(0x2A0F172A)
                )
                .clip(CircleShape)
                .background(Color.White)
        )
    }
}

/**
 * 无黑框、无默认波纹的轻弹圆形图标按钮（用于主页齿轮按钮与设置页返回按钮）
 */
@Composable
fun AirLoomBouncyIconButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    size: Dp = 42.dp,
    backgroundColor: Color = Color.White,
    borderColor: Color = Color(0x140F172A),
    shadowElevation: Dp = 3.dp,
    cancelSlop: Dp = 12.dp,
    content: @Composable BoxScope.() -> Unit
) {
    var isPressed by remember { mutableStateOf(false) }
    val scale by animateFloatAsState(
        targetValue = if (isPressed) 0.90f else 1f,
        animationSpec = spring(dampingRatio = 0.56f, stiffness = 520f),
        label = "bouncy_btn_scale"
    )
    val density = LocalDensity.current
    val currentOnClick by rememberUpdatedState(onClick)
    val cancelSlopPx = remember(density, cancelSlop) { with(density) { cancelSlop.toPx() } }
    val buttonSizePx = remember(density, size) { with(density) { size.toPx() } }

    Box(
        modifier = modifier
            .size(size)
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
            }
            .then(
                if (shadowElevation > 0.dp) {
                    Modifier.shadow(
                        elevation = shadowElevation,
                        shape = CircleShape,
                        ambientColor = Color(0x180F172A),
                        spotColor = Color(0x1F0F172A)
                    )
                } else Modifier
            )
            .clip(CircleShape)
            .background(backgroundColor)
            .then(
                if (borderColor.alpha > 0f) {
                    Modifier.border(1.dp, borderColor, CircleShape)
                } else Modifier
            )
            .pointerInput(buttonSizePx, cancelSlopPx) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    down.consume()
                    isPressed = true
                    var cancelled = false
                    try {
                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull { it.id == down.id } ?: break
                            if (!change.pressed) {
                                change.consume()
                                break
                            }
                            if (change.position.x < -cancelSlopPx || change.position.y < -cancelSlopPx ||
                                change.position.x > buttonSizePx + cancelSlopPx || change.position.y > buttonSizePx + cancelSlopPx
                            ) {
                                cancelled = true
                            }
                        }
                        if (!cancelled) currentOnClick()
                    } finally {
                        isPressed = false
                    }
                }
            },
        contentAlignment = Alignment.Center,
        content = content
    )
}