package com.airloom.app.ui.components

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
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
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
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
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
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
fun <P : Any> AirLoomFluidSettingsHost(
    isOpen: Boolean,
    onClose: () -> Unit,
    anchorBoundsInRoot: Rect = Rect.Zero,
    anchorCoords: LayoutCoordinates? = null,
    settingsPage: P,
    settingsTitle: (P) -> String,
    settingsPageLevel: (P) -> Int = { 0 },
    pageScrollable: (P) -> Boolean = { true },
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
    settingsContent: @Composable ColumnScope.(page: P, scrollState: ScrollState) -> Unit,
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
                        page = settingsPage,
                        title = settingsTitle,
                        pageLevel = settingsPageLevel,
                        pageScrollable = pageScrollable,
                        hideBackIcon = isAnimating,
                        onBack = onBackClick,
                        onBackBtnCoords = { backCoords ->
                            val root = rootCoords
                            if (isOpen && !isAnimating && root != null && root.isAttached && backCoords.isAttached) {
                                driver.frozenBackRect = root.localBoundingBoxOf(backCoords, clipBounds = false)
                            }
                        },
                        surfaceColor = surfaceColor,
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

/**
 * Persistent top bar + per-page scroll layers.
 *
 * MAIN owns a hoisted [mainScrollState] so its offset survives a round trip into any sub page.
 * Sub pages create a fresh [ScrollState] each time they enter composition and therefore always
 * start at the top. Pages are swapped through a 240 ms directional slide/fade: forward pushes the
 * new page in from the right while the outgoing page drifts left; back slides the sub page out to
 * the right and lets MAIN settle back from a light parallax offset.
 */
@Composable
internal fun <P : Any> SettingsHyperOSScaffold(
    page: P,
    title: (P) -> String,
    pageLevel: (P) -> Int,
    hideBackIcon: Boolean,
    onBack: () -> Unit,
    onBackBtnCoords: (LayoutCoordinates) -> Unit,
    surfaceColor: Color,
    pageScrollable: (P) -> Boolean = { true },
    content: @Composable ColumnScope.(P, ScrollState) -> Unit,
) {
    val density = LocalDensity.current
    val mainScrollState = rememberScrollState()
    var activeSubScroll by remember { mutableStateOf<ScrollState?>(null) }
    var activeSubScrollPage by remember { mutableStateOf<P?>(null) }

    val currentLevel = pageLevel(page)
    val activeScroll = if (currentLevel == 0) {
        mainScrollState
    } else {
        // Only trust the sub scroll while it belongs to the page currently being shown;
        // otherwise the bar could briefly react to the previous sub page's offset.
        activeSubScroll.takeIf { activeSubScrollPage == page }
    }

    // One continuous 0..1 progress shared by the floating back plate, compact bar title and
    // top fade. It follows the same 56 dp range as the large title's collapse, and is read
    // strictly inside graphicsLayer/draw lambdas so scrolling never triggers recomposition.
    val collapseDistancePx = remember(density) { with(density) { 56.dp.toPx() } }
    val collapseFraction = remember(activeScroll, collapseDistancePx) {
        derivedStateOf {
            val scrollPx = (activeScroll?.value ?: 0).toFloat()
            (scrollPx / collapseDistancePx).coerceIn(0f, 1f)
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .statusBarsPadding()
    ) {
        AnimatedContent(
            targetState = page,
            transitionSpec = {
                val forward = pageLevel(targetState) >= pageLevel(initialState)
                if (forward) {
                    (slideInHorizontally(
                        animationSpec = tween(durationMillis = 240, easing = FastOutSlowInEasing),
                    ) { fullWidth -> fullWidth / 3 } +
                        fadeIn(animationSpec = tween(durationMillis = 210, delayMillis = 20))) togetherWith
                        (slideOutHorizontally(
                            animationSpec = tween(durationMillis = 220, easing = FastOutSlowInEasing),
                        ) { fullWidth -> -fullWidth / 18 } +
                            fadeOut(animationSpec = tween(durationMillis = 170)))
                } else {
                    (slideInHorizontally(
                        animationSpec = tween(durationMillis = 250, easing = FastOutSlowInEasing),
                    ) { fullWidth -> -fullWidth / 18 } +
                        fadeIn(animationSpec = tween(durationMillis = 220, delayMillis = 20))) togetherWith
                        (slideOutHorizontally(
                            animationSpec = tween(durationMillis = 240, easing = FastOutSlowInEasing),
                        ) { fullWidth -> fullWidth / 3 } +
                            fadeOut(animationSpec = tween(durationMillis = 190)))
                }
            },
            modifier = Modifier
                .fillMaxSize()
                .padding(top = 56.dp),
            label = "settings-page-transition",
        ) { targetPage ->
            val isMain = pageLevel(targetPage) == 0
            // `remember` (not rememberSaveable) is intentional: leaving a sub page disposes its
            // state, so the next visit starts at the top instead of restoring an old offset.
            val subScrollState = remember(targetPage) { ScrollState(0) }
            val pageScrollState = if (isMain) mainScrollState else subScrollState
            LaunchedEffect(targetPage, subScrollState) {
                if (!isMain && page == targetPage) {
                    activeSubScroll = subScrollState
                    activeSubScrollPage = targetPage
                }
            }
            SettingsPageLayer(
                title = title(targetPage),
                scrollState = pageScrollState,
                scrollable = pageScrollable(targetPage),
            ) {
                content(targetPage, pageScrollState)
            }
        }

        // The bar's own canvas fill fades in with scroll so the collapsed title never collides
        // with a hard page seam.
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(56.dp)
                .graphicsLayer { alpha = collapseFraction.value }
                .background(surfaceColor)
        )
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(56.dp)
                .padding(horizontal = 16.dp),
            contentAlignment = Alignment.CenterStart
        ) {
            SettingsBackButton(
                onClick = onBack,
                pillProgress = { collapseFraction.value },
                hideIcon = hideBackIcon,
                modifier = Modifier.onGloballyPositioned { onBackBtnCoords(it) },
            )
            // Compact bar title fades in as the large 30 sp title collapses.
            Text(
                text = title(page),
                color = Color(0xFF0F172A),
                fontSize = 16.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier
                    .padding(start = 52.dp, end = 8.dp)
                    .graphicsLayer { alpha = collapseFraction.value },
            )
        }
        // 24 dp feather directly beneath the bar, tied to the same scroll progress. It is a
        // display-only layer (no pointer input), so swipes and clicks pass straight through.
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(top = 56.dp)
                .height(24.dp)
                .graphicsLayer { alpha = collapseFraction.value }
                .background(
                    Brush.verticalGradient(
                        0f to surfaceColor,
                        1f to Color.Transparent,
                    )
                )
        )
    }
}

@Composable
private fun SettingsBackButton(
    onClick: () -> Unit,
    pillProgress: () -> Float,
    hideIcon: Boolean,
    modifier: Modifier = Modifier,
) {
    var isPressed by remember { mutableStateOf(false) }
    val pressScale by animateFloatAsState(
        targetValue = if (isPressed) 0.94f else 1f,
        animationSpec = spring(dampingRatio = 0.56f, stiffness = 520f),
        label = "settings_back_press_scale",
    )
    val pressedOverlay by animateFloatAsState(
        targetValue = if (isPressed) 1f else 0f,
        animationSpec = tween(durationMillis = 110),
        label = "settings_back_pressed_overlay",
    )
    val density = LocalDensity.current
    val currentOnClick by rememberUpdatedState(onClick)
    val cancelSlopPx = remember(density) { with(density) { 12.dp.toPx() } }
    val buttonSizePx = remember(density) { with(density) { 40.dp.toPx() } }

    Box(
        modifier = modifier
            .size(40.dp)
            .graphicsLayer {
                scaleX = pressScale
                scaleY = pressScale
            },
        contentAlignment = Alignment.Center,
    ) {
        // The floating plate and the glyph scale as one unit while pressed; the plate fades
        // with scroll and would otherwise make the icon appear to jump.
        Box(
            modifier = Modifier
                .matchParentSize()
                .graphicsLayer { alpha = pillProgress().coerceIn(0f, 1f) }
                .shadow(
                    elevation = 2.dp,
                    shape = CircleShape,
                    ambientColor = Color(0x100F172A),
                    spotColor = Color(0x180F172A),
                )
                .background(Color.White.copy(alpha = 0.92f), CircleShape)
                .border(0.75.dp, Color(0xFFECEEF2), CircleShape)
        )
        Box(
            modifier = Modifier
                .matchParentSize()
                .graphicsLayer { alpha = pressedOverlay }
                .clip(CircleShape)
                .background(Color(0x140F172A))
        )
        Box(
            modifier = Modifier
                .matchParentSize()
                .clip(CircleShape)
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
                                    change.position.x > buttonSizePx + cancelSlopPx ||
                                    change.position.y > buttonSizePx + cancelSlopPx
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
        ) {
            Box(Modifier.graphicsLayer { alpha = if (hideIcon) 0f else 1f }) {
                AirLoomChevronLeftIcon(tint = Color(0xFF0F172A), modifier = Modifier.size(22.dp))
            }
        }
    }
}

/** One scrollable settings page: large fading title under the bar. */
@Composable
private fun SettingsPageLayer(
    title: String,
    scrollState: ScrollState,
    scrollable: Boolean = true,
    content: @Composable ColumnScope.() -> Unit,
) {
    val density = LocalDensity.current
    val titleFadeRangePx = remember(density) { with(density) { 56.dp.toPx() } }

    if (scrollable) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .verticalScroll(scrollState)
                .padding(horizontal = 16.dp),
        ) {
            SettingsPageTitle(title, scrollState, titleFadeRangePx)

            content()

            Spacer(modifier = Modifier.height(36.dp))
        }
    } else {
        // 页面内容自带 LazyColumn，外层不再包 verticalScroll，避免嵌套滚动冲突与无限高度约束。
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(horizontal = 16.dp),
        ) {
            SettingsPageTitle(title, scrollState, titleFadeRangePx)

            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
            ) {
                content()
            }
        }
    }
}

@Composable
private fun SettingsPageTitle(
    title: String,
    scrollState: ScrollState,
    titleFadeRangePx: Float,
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
            },
    )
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
