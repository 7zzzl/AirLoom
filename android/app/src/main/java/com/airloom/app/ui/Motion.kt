package com.airloom.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.interaction.InteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirHairline
import com.airloom.app.ui.theme.AirTrack
import com.airloom.app.ui.theme.PillShape
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * Physical capsule switch. No Material ripple, no black halo: the track is a
 * plain light capsule, the thumb stretches while dragged and snaps with a
 * crisp spring. Tap toggles; press-and-drag commits by the halfway threshold.
 */
@Composable
fun AirSwitch(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val density = LocalDensity.current
    val trackWidth = 46.dp
    val trackHeight = 28.dp
    val thumbRest = 22.dp
    val thumbDrag = 26.dp
    val inset = 3.dp
    // Sensitivity is measured against the widest (pressed) thumb. The actual
    // resting offset is recomputed from the live thumb width below.
    val dragTravelPx = with(density) { (trackWidth - inset * 2 - thumbDrag).toPx() }

    val anim = remember { Animatable(if (checked) 1f else 0f) }
    val scope = rememberCoroutineScope()
    var dragFraction by remember { mutableStateOf<Float?>(null) }
    var pressed by remember { mutableStateOf(false) }
    val stretch by animateFloatAsState(
        targetValue = if (pressed || dragFraction != null) 1f else 0f,
        animationSpec = spring(dampingRatio = 0.58f, stiffness = 480f),
        label = "switch-stretch",
    )

    LaunchedEffect(checked) {
        if (dragFraction == null) {
            anim.animateTo(
                if (checked) 1f else 0f,
                spring(dampingRatio = 0.58f, stiffness = 480f),
            )
        }
    }

    val rawFraction = dragFraction ?: anim.value
    val fraction = rawFraction.coerceIn(0f, 1f)
    // Let the thumb follow the spring's tiny overshoot after release; the
    // colour and drag math stay clamped.
    val thumbFraction = if (dragFraction != null) fraction else rawFraction
    val scale by animateFloatAsState(
        targetValue = if (pressed) 0.97f else 1f,
        animationSpec = spring(dampingRatio = 0.58f, stiffness = 480f),
        label = "switch-press",
    )

    Box(
        modifier
            .size(trackWidth, trackHeight)
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
            }
            .semantics {
                role = Role.Switch
                stateDescription = if (checked) "已开启" else "已关闭"
            }
            .pointerInput(checked, enabled, dragTravelPx) {
                if (!enabled) return@pointerInput
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    pressed = true
                    val startFraction = if (checked) 1f else 0f
                    var total = 0f
                    var dragging = false
                    var released = false
                    while (!released) {
                        val event = awaitPointerEvent()
                        val change = event.changes.firstOrNull { it.id == down.id }
                        if (change == null || !change.pressed) {
                            change?.consume()
                            released = true
                            break
                        }
                        total += change.positionChange().x
                        if (abs(total) > viewConfiguration.touchSlop) dragging = true
                        if (dragging) {
                            change.consume()
                            val next = (startFraction + total / dragTravelPx).coerceIn(0f, 1f)
                            dragFraction = next
                        }
                    }
                    pressed = false
                    if (dragging) {
                        val releasedFraction = dragFraction ?: startFraction
                        val target = releasedFraction >= 0.5f
                        scope.launch {
                            anim.snapTo(releasedFraction)
                            dragFraction = null
                            anim.animateTo(
                                if (target) 1f else 0f,
                                spring(dampingRatio = 0.58f, stiffness = 480f),
                            )
                        }
                        if (target != checked) onCheckedChange(target)
                    } else {
                        onCheckedChange(!checked)
                    }
                }
            }
            .clip(PillShape)
            .background(
                Brush.horizontalGradient(
                    listOf(
                        lerpColor(AirTrack, AirBlue, fraction),
                        lerpColor(AirTrack, AirBlue, (fraction * 1.08f).coerceAtMost(1f)),
                    ),
                ),
            )
            .border(1.dp, AirHairline, PillShape),
        contentAlignment = Alignment.CenterStart,
    ) {
        val thumbWidth = thumbRest + (thumbDrag - thumbRest) * stretch
        // Critical: the travel uses the live thumb width, so an open resting
        // thumb ends exactly `inset` from the right edge, mirroring the closed
        // left inset instead of leaving a gap.
        val maxOffset = (trackWidth - inset * 2 - thumbWidth).coerceAtLeast(0.dp)
        Box(
            Modifier
                .offset { IntOffset((maxOffset * thumbFraction).roundToPx(), 0) }
                .size(thumbWidth, thumbRest)
                .shadow(2.dp, PillShape)
                .clip(PillShape)
                .background(AirCard)
                .border(0.5.dp, Color(0x140F172A), PillShape),
        )
    }
}

private fun lerpColor(start: Color, end: Color, t: Float): Color = Color(
    red = start.red + (end.red - start.red) * t,
    green = start.green + (end.green - start.green) * t,
    blue = start.blue + (end.blue - start.blue) * t,
    alpha = start.alpha + (end.alpha - start.alpha) * t,
)

/** Press-down micro shrink with a small spring overshoot on release. */
@Composable
fun Modifier.airPressScale(
    interactionSource: InteractionSource,
    pressedScale: Float = 0.97f,
): Modifier {
    val pressed by interactionSource.collectIsPressedAsState()
    val scale by animateFloatAsState(
        targetValue = if (pressed) pressedScale else 1f,
        animationSpec = spring(dampingRatio = 0.54f, stiffness = 480f),
        label = "press-scale",
    )
    return this.graphicsLayer {
        scaleX = scale
        scaleY = scale
    }
}

/**
 * Soft top fade for scroll containers. Content is drawn offscreen first so the
 * gradient can erase it with DstIn, avoiding a hard clipped edge.
 */
@Composable
fun Modifier.airTopFade(height: Dp = 58.dp): Modifier {
    val density = LocalDensity.current
    val fadePx = with(density) { height.toPx() }
    return this
        .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
        .drawWithContent {
            drawContent()
            val stop = (fadePx / size.height.coerceAtLeast(1f)).coerceIn(0f, 1f)
            drawRect(
                brush = Brush.verticalGradient(
                    0f to Color.Transparent,
                    stop to Color.Black,
                ),
                blendMode = BlendMode.DstIn,
            )
        }
}
