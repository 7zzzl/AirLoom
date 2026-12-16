package com.airloom.app.ui.components

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp as lerpColor
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.util.lerp
import kotlin.math.PI
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin

private const val OpenDurationMs = 540L
private const val CloseDurationMs = 420L
private val DefaultSurfaceColor = Color(0xFFECEFF4)
private val DefaultStartColor = Color(0xFFFFFFFF)
private const val DefaultFallbackAnchorSizeDp = 44f
private const val DefaultFallbackAnchorTopDp = 14f
private const val DefaultFallbackAnchorRightMarginDp = 16f

private fun clamp01(v: Float): Float = v.coerceIn(0f, 1f)

private fun smoothstep(edge0: Float, edge1: Float, x: Float): Float {
    val t = clamp01((x - edge0) / (edge1 - edge0))
    return t * t * (3f - 2f * t)
}

@Stable
private class FluidFrameDriver(initialT: Float) {
    var tLinear by mutableFloatStateOf(initialT)
    var isClosing by mutableStateOf(false)
    var rootSize by mutableStateOf(Size.Zero)
    var frozenAnchorRect by mutableStateOf(Rect.Zero)
    var frozenBackRect by mutableStateOf(Rect.Zero)
    var surfaceColor: Color = DefaultSurfaceColor
    var densityPx: Float = 3f

    fun resolvedAnchor(): Rect {
        if (frozenAnchorRect != Rect.Zero) return frozenAnchorRect
        val sw = rootSize.width.coerceAtLeast(1f)
        val sizePx = DefaultFallbackAnchorSizeDp * densityPx
        val topPx = DefaultFallbackAnchorTopDp * densityPx
        val rightPx = sw - DefaultFallbackAnchorRightMarginDp * densityPx
        return Rect(rightPx - sizePx, topPx, rightPx, topPx + sizePx)
    }

    fun resolvedBack(): Rect {
        if (frozenBackRect != Rect.Zero) return frozenBackRect
        val left = 16f * densityPx
        val sizePx = 42f * densityPx
        val top = 7f * densityPx
        return Rect(left, top, left + sizePx, top + sizePx)
    }

    fun openP(): Float = 1f - (1f - clamp01(tLinear)).pow(3.4f)

    fun closeT(): Float = clamp01(1f - tLinear)

    fun contentAlpha(): Float {
        return if (!isClosing) {
            val p = openP()
            if (p <= 0.60f) 0f else clamp01((p - 0.60f) / 0.40f)
        } else {
            val t = closeT()
            if (t >= 0.15f) 0f else clamp01(1f - t / 0.15f)
        }
    }

    fun contentTranslationY(): Float {
        if (isClosing) return 0f
        val unit = if (rootSize.width > 1f) rootSize.width / 384f else densityPx
        val p = openP()
        val ct = if (p <= 0.60f) 0f else clamp01((p - 0.60f) / 0.40f)
        return (1f - ct) * 16f * unit
    }

    fun bgColor(): Color {
        return if (!isClosing) {
            lerpColor(DefaultStartColor, surfaceColor, clamp01(openP() / 0.45f))
        } else {
            lerpColor(surfaceColor, DefaultStartColor, smoothstep(0.35f, 0.90f, closeT()))
        }
    }

    fun shadowElevationPx(): Float {
        val wave = if (!isClosing) sin(openP() * PI.toFloat()) else sin(closeT() * PI.toFloat())
        val base = if (!isClosing) 22f else 18f
        return base * densityPx * wave.coerceAtLeast(0f)
    }

    fun homeScale(): Float {
        return if (!isClosing) {
            lerp(1f, 0.94f, openP())
        } else {
            val bgP = 1f - (1f - closeT()).pow(2.4f)
            lerp(0.94f, 1f, bgP)
        }
    }

    fun homeAlpha(): Float {
        return if (!isClosing) {
            lerp(1f, 0.85f, openP())
        } else {
            val bgP = 1f - (1f - closeT()).pow(2.4f)
            lerp(0.85f, 1f, bgP)
        }
    }

    fun containerRoundRect(): RoundRect {
        val sw = rootSize.width.coerceAtLeast(1f)
        val sh = rootSize.height.coerceAtLeast(1f)
        val unit = if (sw > 1f) sw / 384f else densityPx
        val screenR = 43f * unit
        val anchor = resolvedAnchor()
        val btnW = anchor.width.coerceAtLeast(1f)
        val btnH = anchor.height.coerceAtLeast(1f)

        val curLeft: Float
        val curTop: Float
        val curW: Float
        val curH: Float
        val rTL: Float
        val rTR: Float
        val rBR: Float
        val rBL: Float

        if (!isClosing) {
            val p = openP()
            val pTopRight = p.pow(1.22f)
            val pBottom = p.pow(0.88f)
            val pLeft = p

            curTop = lerp(anchor.top, 0f, pTopRight)
            val curRight = lerp(anchor.right, sw, pTopRight)
            curLeft = lerp(anchor.left, 0f, pLeft)
            val curBottom = lerp(anchor.bottom, sh, pBottom)

            curW = max(btnW, curRight - curLeft)
            curH = max(btnH, curBottom - curTop)
            val maxR = min(curW, curH) / 2f
            val swell = sin(PI.toFloat() * p.pow(0.72f))
            val baseR = lerp(btnW / 2f, screenR, p.pow(1.45f))
            rTR = min(maxR, baseR + swell * 16f * unit)
            rTL = min(maxR, baseR + swell * 90f * unit)
            rBR = min(maxR, baseR + swell * 90f * unit)
            rBL = min(maxR, baseR + swell * 160f * unit)
        } else {
            val t = closeT()
            val pX = 1f - (1f - t).pow(2.75f)
            curW = lerp(sw, btnW, pX).coerceAtLeast(btnW)
            val extraH = (sh - sw).coerceAtLeast(0f) * max(0f, 1f - t / 0.72f).pow(2.2f)
            curH = max(btnH, curW + extraH)

            val curRight = lerp(sw, anchor.right, pX)
            curLeft = curRight - curW
            curTop = lerp(0f, anchor.top, pX)

            val r = min(curW / 2f, lerp(screenR, curW / 2f, smoothstep(0.12f, 0.68f, t)))
            rTL = r
            rTR = r
            rBR = r
            rBL = r
        }

        val left = curLeft.coerceIn(0f, sw)
        val top = curTop.coerceIn(0f, sh)
        val right = (curLeft + curW).coerceIn(left + 1f, sw)
        val bottom = (curTop + curH).coerceIn(top + 1f, sh)
        return RoundRect(
            left = left,
            top = top,
            right = right,
            bottom = bottom,
            topLeftCornerRadius = CornerRadius(rTL, rTL),
            topRightCornerRadius = CornerRadius(rTR, rTR),
            bottomRightCornerRadius = CornerRadius(rBR, rBR),
            bottomLeftCornerRadius = CornerRadius(rBL, rBL),
        )
    }

    fun iconCenter(): Pair<Float, Float> {
        val sw = rootSize.width.coerceAtLeast(1f)
        val sh = rootSize.height.coerceAtLeast(1f)
        val unit = if (sw > 1f) sw / 384f else densityPx
        val anchor = resolvedAnchor()
        val back = resolvedBack()
        val btnCX = (anchor.left + anchor.right) / 2f
        val btnCY = (anchor.top + anchor.bottom) / 2f
        val backCX = (back.left + back.right) / 2f
        val backCY = (back.top + back.bottom) / 2f

        return if (!isClosing) {
            val p = openP()
            val ctrlX = (btnCX + backCX) / 2f
            val ctrlY = (btnCY + backCY) / 2f + 20f * unit
            val inv = 1f - p
            val x = inv * inv * btnCX + 2f * inv * p * ctrlX + p * p * backCX
            val y = inv * inv * btnCY + 2f * inv * p * ctrlY + p * p * backCY
            x to y
        } else {
            val t = closeT()
            val btnW = anchor.width.coerceAtLeast(1f)
            val btnH = anchor.height.coerceAtLeast(1f)
            val pX = 1f - (1f - t).pow(2.75f)
            val curW = lerp(sw, btnW, pX).coerceAtLeast(btnW)
            val extraH = (sh - sw).coerceAtLeast(0f) * max(0f, 1f - t / 0.72f).pow(2.2f)
            val curH = max(btnH, curW + extraH)
            val curRight = lerp(sw, anchor.right, pX)
            val curLeft = curRight - curW
            val curTop = lerp(0f, anchor.top, pX)
            val targetCX = curLeft + curW / 2f
            val targetCY = curTop + min(curW, curH) / 2f

            val iconRaw = clamp01(t / 0.56f)
            val iconEased = 1f - (1f - iconRaw).pow(2.6f)
            val arcOffset = sin(iconEased * PI.toFloat()) * 12f * unit
            lerp(backCX, targetCX, iconEased) to (lerp(backCY, targetCY, iconEased) + arcOffset)
        }
    }

    fun gearState(): Triple<Float, Float, Float> {
        return if (!isClosing) {
            val p = openP()
            val a = clamp01(1f - p / 0.50f)
            Triple(a, lerp(0.75f, 1f, a), -140f * p)
        } else {
            val a = clamp01((closeT() - 0.16f) / 0.36f)
            Triple(a, lerp(0.78f, 1f, a), (1f - a) * -120f)
        }
    }

    fun chevState(): Triple<Float, Float, Float> {
        return if (!isClosing) {
            val a = clamp01((openP() - 0.34f) / 0.66f)
            Triple(a, lerp(0.75f, 1f, a), (1f - a) * 38f)
        } else {
            val a = clamp01(1f - closeT() / 0.25f)
            Triple(a, lerp(0.75f, 1f, a), (1f - a) * 32f)
        }
    }
}

/**
 * AirLoom 流体变形设置页宿主（零逐帧 Recomposition、零重排、全屏固定约束 + Offscreen 离屏缓存）。
 *
 * 动画进度仅在 `graphicsLayer` / `drawWithContent` / `offset {}` 绘制和图层阶段读取：
 * - 打开 540ms：前 60% 完全跳过内容绘制，60% 后平滑淡入。
 * - 关闭 420ms：前 15% 内极速淡出后停止绘制，只保留纯白圆角容器在 GPU 满帧归位。
 */
@Composable
fun AirLoomFluidSettingsHost(
    isOpen: Boolean,
    onClose: () -> Unit,
    anchorBoundsInRoot: Rect = Rect.Zero,
    anchorCoords: LayoutCoordinates? = null,
    settingsTitle: String = "设置",
    onBackClick: () -> Unit = onClose,
    backEnabled: Boolean = isOpen,
    surfaceColor: Color = DefaultSurfaceColor,
    originIcon: @Composable () -> Unit = {
        Icon(
            Icons.Filled.Settings,
            contentDescription = null,
            tint = Color(0xFF0F172A),
            modifier = Modifier.size(19.dp)
        )
    },
    targetIcon: @Composable () -> Unit = {
        AirLoomChevronLeftIcon(
            tint = Color(0xFF0F172A),
            modifier = Modifier.size(22.dp)
        )
    },
    homeContent: @Composable (isSettingsAnimating: Boolean) -> Unit,
    settingsContent: @Composable ColumnScope.(ScrollState) -> Unit
) {
    val density = LocalDensity.current
    var rootCoords by remember { mutableStateOf<LayoutCoordinates?>(null) }
    var isMounted by remember { mutableStateOf(isOpen) }
    var isAnimating by remember { mutableStateOf(false) }

    val driver = remember { FluidFrameDriver(if (isOpen) 1f else 0f) }
    driver.surfaceColor = surfaceColor
    driver.densityPx = density.density

    val morphShape = remember(driver) {
        object : Shape {
            override fun createOutline(size: Size, layoutDirection: LayoutDirection, density: Density): Outline {
                return Outline.Rounded(driver.containerRoundRect())
            }
        }
    }

    LaunchedEffect(isOpen) {
        if (isOpen) {
            isMounted = true
            driver.isClosing = false
            val startT = driver.tLinear.coerceIn(0f, 1f)
            if (startT < 1f) {
                isAnimating = true
                val durNs = (OpenDurationMs * 1_000_000f * (1f - startT)).coerceAtLeast(1f)
                var startNs = -1L
                while (driver.tLinear < 1f) {
                    withFrameNanos { frameNs ->
                        if (startNs < 0L) startNs = frameNs
                        val frac = ((frameNs - startNs).toFloat() / durNs).coerceIn(0f, 1f)
                        driver.tLinear = lerp(startT, 1f, frac)
                    }
                }
            }
            driver.tLinear = 1f
            isAnimating = false
        } else if (isMounted) {
            driver.isClosing = true
            val startT = driver.tLinear.coerceIn(0f, 1f)
            if (startT > 0f) {
                isAnimating = true
                val durNs = (CloseDurationMs * 1_000_000f * startT).coerceAtLeast(1f)
                var startNs = -1L
                while (driver.tLinear > 0f) {
                    withFrameNanos { frameNs ->
                        if (startNs < 0L) startNs = frameNs
                        val frac = ((frameNs - startNs).toFloat() / durNs).coerceIn(0f, 1f)
                        driver.tLinear = lerp(startT, 0f, frac)
                    }
                }
            }
            driver.tLinear = 0f
            isAnimating = false
            isMounted = false
            driver.isClosing = false
        }
    }

    BackHandler(enabled = backEnabled) { onBackClick() }

    LaunchedEffect(rootCoords, anchorCoords, anchorBoundsInRoot, isMounted, isAnimating) {
        if (!isMounted && !isAnimating) {
            val root = rootCoords
            val gear = anchorCoords
            if (root != null && root.isAttached && gear != null && gear.isAttached) {
                driver.frozenAnchorRect = root.localBoundingBoxOf(gear, clipBounds = false)
            } else if (anchorBoundsInRoot != Rect.Zero) {
                driver.frozenAnchorRect = anchorBoundsInRoot
            }
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .onGloballyPositioned { coords ->
                rootCoords = coords
                driver.rootSize = Size(coords.size.width.toFloat(), coords.size.height.toFloat())
            }
    ) {
        // 1. 底层主页：仅在 RenderNode 图层读取缩放与透明度，零逐帧 Recomposition
        Box(
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer {
                    if (isMounted) {
                        val s = driver.homeScale()
                        scaleX = s
                        scaleY = s
                        alpha = driver.homeAlpha()
                    }
                }
        ) {
            homeContent(isAnimating)
        }

        // 2. 流体变形设置容器 + 顶层飞行图标
        if (isMounted) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .graphicsLayer {
                        if (isAnimating) {
                            shadowElevation = driver.shadowElevationPx()
                            shape = morphShape
                            clip = true
                            ambientShadowColor = Color(0x240F172A)
                            spotShadowColor = Color(0x320F172A)
                        }
                    }
                    .drawBehind {
                        drawRect(if (isAnimating) driver.bgColor() else surfaceColor)
                    }
            ) {
                // 内层设置页锁死全屏尺寸，开启离屏缓存，打开前 60% / 关闭 15% 后完全跳过绘制
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .graphicsLayer {
                            compositingStrategy = CompositingStrategy.Offscreen
                            if (isAnimating) {
                                alpha = driver.contentAlpha()
                                translationY = driver.contentTranslationY()
                            } else {
                                alpha = 1f
                                translationY = 0f
                            }
                        }
                        .drawWithContent {
                            if (!isAnimating || driver.contentAlpha() > 0.005f) {
                                drawContent()
                            }
                        }
                ) {
                    SettingsHyperOSScaffold(
                        title = settingsTitle,
                        hideBackIcon = isAnimating,
                        onBack = onBackClick,
                        onBackBtnCoords = { backCoords ->
                            val root = rootCoords
                            if (isOpen && !isAnimating && root != null && root.isAttached && backCoords.isAttached) {
                                driver.frozenBackRect = root.localBoundingBoxOf(backCoords, clipBounds = false)
                            }
                        },
                        content = settingsContent
                    )
                }
            }

            if (isAnimating) {
                val boxSizePx = with(density) { 44.dp.toPx() }
                Box(
                    modifier = Modifier
                        .offset {
                            val (cx, cy) = driver.iconCenter()
                            IntOffset(
                                (cx - boxSizePx / 2f).roundToInt(),
                                (cy - boxSizePx / 2f).roundToInt(),
                            )
                        }
                        .size(44.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Box(
                        modifier = Modifier.graphicsLayer {
                            val (a, s, rot) = driver.gearState()
                            alpha = a
                            scaleX = s
                            scaleY = s
                            rotationZ = rot
                        },
                        contentAlignment = Alignment.Center,
                    ) {
                        originIcon()
                    }
                    Box(
                        modifier = Modifier.graphicsLayer {
                            val (a, s, rot) = driver.chevState()
                            alpha = a
                            scaleX = s
                            scaleY = s
                            rotationZ = rot
                        },
                        contentAlignment = Alignment.Center,
                    ) {
                        targetIcon()
                    }
                }
            }
        }
    }
}

@Composable
private fun SettingsHyperOSScaffold(
    title: String,
    hideBackIcon: Boolean,
    onBack: () -> Unit,
    onBackBtnCoords: (LayoutCoordinates) -> Unit,
    content: @Composable ColumnScope.(ScrollState) -> Unit
) {
    val scrollState = rememberScrollState()
    val density = LocalDensity.current

    val titleFadeRangePx = remember(density) { with(density) { 56.dp.toPx() } }
    val pillThresholdPx = remember(density) { with(density) { 20.dp.roundToPx() } }
    val maskThresholdPx = remember(density) { with(density) { 4.dp.roundToPx() } }
    val maskHeightPx = remember(density) { with(density) { 36.dp.toPx() } }

    val showFloatingBackBg by remember(scrollState, pillThresholdPx) {
        derivedStateOf { scrollState.value > pillThresholdPx }
    }
    val showTopFadeMask by remember(scrollState, maskThresholdPx) {
        derivedStateOf { scrollState.value > maskThresholdPx }
    }
    // Keep State<Float> without delegate `by` so alpha is read strictly in draw/graphicsLayer phases.
    val pillAlphaState = animateFloatAsState(
        targetValue = if (showFloatingBackBg) 1f else 0f,
        animationSpec = tween(durationMillis = 180),
        label = "settings-back-pill-alpha",
    )
    val maskAlphaState = animateFloatAsState(
        targetValue = if (showTopFadeMask) 1f else 0f,
        animationSpec = tween(durationMillis = 160),
        label = "settings-top-mask-alpha",
    )

    Box(
        modifier = Modifier
            .fillMaxSize()
            .statusBarsPadding()
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(top = 56.dp)
                .graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen)
                .drawWithContent {
                    drawContent()
                    val maskAlpha = maskAlphaState.value
                    if (maskAlpha > 0.005f) {
                        drawRect(
                            brush = Brush.verticalGradient(
                                0f to Color.Black.copy(alpha = 1f - maskAlpha),
                                1f to Color.Black,
                                startY = 0f,
                                endY = maskHeightPx
                            ),
                            blendMode = BlendMode.DstIn
                        )
                    }
                }
                .verticalScroll(scrollState)
                .padding(horizontal = 16.dp)
        ) {
            Text(
                text = title,
                fontSize = 30.sp,
                fontWeight = FontWeight.Bold,
                color = Color(0xFF0F172A),
                modifier = Modifier
                    .padding(top = 8.dp, bottom = 18.dp, start = 4.dp)
                    .graphicsLayer {
                        val s = scrollState.value.toFloat()
                        val titleProgress = (s / titleFadeRangePx).coerceIn(0f, 1f)
                        translationY = s * 0.45f
                        alpha = 1f - titleProgress
                    }
            )

            content(scrollState)

            Spacer(modifier = Modifier.height(36.dp))
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(56.dp)
                .padding(horizontal = 16.dp),
            contentAlignment = Alignment.CenterStart
        ) {
            // Pre-elevated white circle layer faded strictly on GPU layer (zero shadow/layout relayout).
            Box(
                modifier = Modifier
                    .size(42.dp)
                    .graphicsLayer { alpha = pillAlphaState.value }
                    .shadow(
                        elevation = 4.dp,
                        shape = CircleShape,
                        ambientColor = Color(0x180F172A),
                        spotColor = Color(0x1F0F172A),
                    )
                    .background(Color(0xE6FFFFFF), CircleShape)
                    .border(1.dp, Color(0x140F172A), CircleShape)
            )
            AirLoomBouncyIconButton(
                onClick = onBack,
                size = 42.dp,
                backgroundColor = Color.Transparent,
                borderColor = Color.Transparent,
                shadowElevation = 0.dp,
                modifier = Modifier
                    .onGloballyPositioned { onBackBtnCoords(it) }
            ) {
                Box(Modifier.graphicsLayer { alpha = if (hideBackIcon) 0f else 1f }) {
                    AirLoomChevronLeftIcon(tint = Color(0xFF0F172A), modifier = Modifier.size(22.dp))
                }
            }
        }
    }
}

/**
 * Canvas 自绘细锐圆角左箭头，无需 material-icons-extended
 */
@Composable
fun AirLoomChevronLeftIcon(
    tint: Color,
    modifier: Modifier = Modifier
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        val path = Path().apply {
            moveTo(w * 0.62f, h * 0.22f)
            lineTo(w * 0.34f, h * 0.50f)
            lineTo(w * 0.62f, h * 0.78f)
        }
        drawPath(
            path = path,
            color = tint,
            style = Stroke(
                width = w * 0.095f,
                cap = StrokeCap.Round,
                join = StrokeJoin.Round
            )
        )
    }
}
