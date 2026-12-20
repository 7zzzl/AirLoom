package com.airloom.app.ui

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.SystemClock
import android.util.Base64
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationSpec
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Download
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.util.lerp
import com.airloom.app.data.FeedItem
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirHairline
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.AirSub
import com.airloom.app.ui.theme.PillShape
import com.airloom.app.util.runCatchingCancellable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.io.File
import kotlin.math.roundToInt

private val ViewerOpenSpring = spring<Float>(dampingRatio = 0.88f, stiffness = 460f)
// 收起使用临界阻尼，保证进度单调回到原卡片且不越过起点。
private val ViewerCloseSpring = spring<Float>(dampingRatio = 1.0f, stiffness = 620f)
private val ViewerSettleSpring = spring<Float>(dampingRatio = 0.80f, stiffness = 420f)
private val ViewerPanSpring = spring<Offset>(dampingRatio = 0.80f, stiffness = 420f)

private const val VIEWER_TOP_CHROME_DP = 58f
private const val VIEWER_BOTTOM_CHROME_DP = 72f
private const val VIEWER_EDGE_PAD_DP = 10f

private data class OriginalImage(val bytes: ByteArray, val format: String)

private suspend fun animateFloatInto(
    initial: Float,
    target: Float,
    spec: AnimationSpec<Float>,
    onUpdate: (Float) -> Unit,
) {
    val anim = Animatable(initial)
    anim.animateTo(target, spec) { onUpdate(this.value) }
}

private suspend fun animateOffsetInto(
    initial: Offset,
    target: Offset,
    spec: AnimationSpec<Offset>,
    onUpdate: (Offset) -> Unit,
) {
    val anim = Animatable(initial, Offset.VectorConverter)
    anim.animateTo(target, spec) { onUpdate(this.value) }
}

/** 顶栏/底栏随预览进度平滑淡入淡出。 */
private fun viewerChromeAlpha(t: Float): Float {
    val x = ((t - 0.15f) / 0.85f).coerceIn(0f, 1f)
    return x * x * (3f - 2f * x)
}

/**
 * 剪贴板图片卡片的大图预览：优先解码原始分辨率，失败时回退到卡片预览位图。
 * 预览页挂载在 MainActivity 根部覆盖层，不再使用独立 Dialog 窗口。
 */
@Composable
internal fun ImagePreviewOverlay(
    item: FeedItem,
    preview: PreviewImage,
    origin: PreviewOrigin,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val hiRes by produceState<Bitmap?>(initialValue = null, item.id) {
        val original = withContext(Dispatchers.IO) { readOriginalImage(context, item) }
        val decoded = original?.let {
            withContext(Dispatchers.IO) { decodeViewerBitmap(it.bytes) }
        }
        value = decoded
        awaitDispose {
            decoded?.let { if (!it.isRecycled) it.recycle() }
        }
    }
    val bitmap = hiRes?.takeIf { !it.isRecycled && it.width > 0 && it.height > 0 }
        ?: preview.bitmap
    val resolvedWidth = when {
        item.width > 0 -> item.width
        hiRes != null && !hiRes!!.isRecycled -> hiRes!!.width
        else -> preview.width
    }
    val resolvedHeight = when {
        item.height > 0 -> item.height
        hiRes != null && !hiRes!!.isRecycled -> hiRes!!.height
        else -> preview.height
    }
    val details = if (resolvedWidth > 0 && resolvedHeight > 0) {
        "${resolvedWidth} × ${resolvedHeight}"
    } else if (!bitmap.isRecycled && bitmap.width > 0 && bitmap.height > 0) {
        "${bitmap.width} × ${bitmap.height}"
    } else {
        ""
    }

    fun copyImage(notify: (String) -> Unit) {
        scope.launch {
            val ok = withContext(Dispatchers.IO) {
                runCatchingCancellable {
                    val original = readOriginalImage(context, item)
                    if (original != null) {
                        val format = ClipboardBridge.normalizeImageFormat(
                            format = original.format,
                            bytes = original.bytes,
                        )
                        ClipboardBridge.writeRemoteImage(context, original.bytes, format) != null
                    } else if (!bitmap.isRecycled) {
                        val out = ByteArrayOutputStream()
                        bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
                        val bytes = out.toByteArray()
                        val format = ClipboardBridge.normalizeImageFormat(format = "png", bytes = bytes)
                        ClipboardBridge.writeRemoteImage(context, bytes, format) != null
                    } else {
                        false
                    }
                }.getOrDefault(false)
            }
            notify(if (ok) "已复制到剪贴板" else "复制失败")
        }
    }

    fun saveImage(notify: (String) -> Unit) {
        scope.launch {
            val ok = withContext(Dispatchers.IO) {
                runCatchingCancellable {
                    val original = readOriginalImage(context, item)
                    if (original != null) {
                        val format = ClipboardBridge.normalizeImageFormat(
                            format = original.format,
                            bytes = original.bytes,
                        )
                        val ext = ClipboardBridge.extFor(format)
                        val name = "AirLoom_${System.currentTimeMillis()}.$ext"
                        ClipboardBridge.saveImage(context, original.bytes, format, name) != null
                    } else if (!bitmap.isRecycled) {
                        val out = ByteArrayOutputStream()
                        bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
                        val bytes = out.toByteArray()
                        val format = ClipboardBridge.normalizeImageFormat(format = "png", bytes = bytes)
                        val name = "AirLoom_${System.currentTimeMillis()}.${ClipboardBridge.extFor(format)}"
                        ClipboardBridge.saveImage(context, bytes, format, name) != null
                    } else {
                        false
                    }
                }.getOrDefault(false)
            }
            notify(if (ok) "已保存到相册" else "保存失败")
        }
    }

    LightImageViewerOverlay(
        imageKey = item.id,
        bitmap = bitmap,
        title = item.title.ifBlank { "图片预览" },
        details = details,
        origin = origin,
        onDismiss = onDismiss,
    ) { notify, _ ->
        ViewerActionButton(
            text = "复制",
            onClick = { copyImage(notify) },
        ) {
            Icon(
                Icons.Filled.ContentCopy,
                contentDescription = null,
                tint = AirBlue,
                modifier = Modifier.size(17.dp),
            )
        }
        Spacer(Modifier.width(10.dp))
        ViewerPrimaryButton(
            text = "保存到相册",
            onClick = { saveImage(notify) },
            modifier = Modifier.weight(1f),
        ) {
            Icon(
                Icons.Filled.Download,
                contentDescription = null,
                tint = Color.White,
                modifier = Modifier.size(17.dp),
            )
        }
    }
}

/**
 * 纯浅色沉浸式图片预览覆盖层：双指缩放、双击还原、拖拽平移、下拉关闭。
 * 传入有效 [origin] 时执行共享容器动画（从原卡片 Rect + 圆角精确展开/缩回，
 * 图片使用中心裁剪平滑过渡到完整 Fit）；否则采用原地轻微缩放 + 淡出收起。
 */
@Composable
internal fun LightImageViewerOverlay(
    imageKey: Any,
    bitmap: Bitmap,
    title: String,
    details: String,
    origin: PreviewOrigin,
    onDismiss: () -> Unit,
    // 文件浏览预览由外层 PreviewMotionHost 统一做 0.94→1 微缩放浮现与收起，避免双重缩放。
    internalMotion: Boolean = true,
    bottomActions: @Composable RowScope.(
        notify: (String) -> Unit,
        closeThen: (() -> Unit) -> Unit,
    ) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val progress = remember { Animatable(0f) }
    var scaleValue by remember { mutableFloatStateOf(1f) }
    var panValue by remember { mutableStateOf(Offset.Zero) }
    var pullValue by remember { mutableFloatStateOf(0f) }
    var closing by remember { mutableStateOf(false) }
    var notice by remember { mutableStateOf<String?>(null) }
    var noticeTick by remember { mutableIntStateOf(0) }
    var settleJob by remember { mutableStateOf<Job?>(null) }
    var pullJob by remember { mutableStateOf<Job?>(null) }
    var lastTapUp by remember { mutableStateOf(0L) }
    val latestDismiss by rememberUpdatedState(onDismiss)

    val safeBitmap = if (!bitmap.isRecycled && bitmap.width > 0 && bitmap.height > 0) bitmap else null
    val aspect = safeBitmap?.let {
        it.width.toFloat() / it.height.coerceAtLeast(1).toFloat()
    }?.takeIf { it.isFinite() && it > 0.0001f } ?: 1f
    val aspectState = rememberUpdatedState(aspect)
    val imageBitmap = remember(bitmap) {
        runCatching { if (!bitmap.isRecycled) bitmap.asImageBitmap() else null }.getOrNull()
    }

    val padPx = with(density) { VIEWER_EDGE_PAD_DP.dp.toPx() }
    val topChromePx = with(density) { VIEWER_TOP_CHROME_DP.dp.toPx() }
    val bottomChromePx = with(density) { VIEWER_BOTTOM_CHROME_DP.dp.toPx() }
    val targetCornerPx = with(density) { 12.dp.toPx() }
    val statusTopPx = WindowInsets.statusBars.getTop(density).toFloat()
    val navBottomPx = WindowInsets.navigationBars.getBottom(density).toFloat()

    LaunchedEffect(imageKey) {
        if (internalMotion) {
            progress.snapTo(0f)
            progress.animateTo(1f, ViewerOpenSpring)
            progress.snapTo(1f)
        } else {
            progress.snapTo(1f)
        }
    }

    LaunchedEffect(noticeTick) {
        if (notice != null) {
            delay(1_900L)
            notice = null
        }
    }

    fun showNotice(text: String) {
        notice = text
        noticeTick++
    }

    fun requestDismiss(after: (() -> Unit)? = null) {
        if (closing) return
        closing = true
        settleJob?.cancel()
        pullJob?.cancel()
        scope.launch {
            launch {
                if (scaleValue != 1f) {
                    animateFloatInto(scaleValue, 1f, ViewerCloseSpring) { scaleValue = it }
                }
                scaleValue = 1f
            }
            launch {
                if (panValue != Offset.Zero) {
                    animateOffsetInto(panValue, Offset.Zero, ViewerPanSpring) { panValue = it }
                }
                panValue = Offset.Zero
            }
            launch {
                if (pullValue != 0f) {
                    animateFloatInto(pullValue, 0f, ViewerCloseSpring) { pullValue = it }
                }
                pullValue = 0f
            }
            if (internalMotion) {
                if (origin.isValid) {
                    progress.animateTo(0f, ViewerCloseSpring)
                } else {
                    // 无源卡片可归位时：纯浅色背景淡出 + 图片原地轻微缩小淡出，绝不出现悬空重影。
                    progress.animateTo(0f, tween(durationMillis = 180))
                }
                progress.snapTo(0f)
            } else {
                progress.snapTo(1f)
            }
            latestDismiss()
            after?.invoke()
        }
    }

    fun animateTransform(targetScale: Float, targetPan: Offset) {
        settleJob?.cancel()
        settleJob = scope.launch {
            launch {
                if (scaleValue != targetScale) {
                    animateFloatInto(scaleValue, targetScale, ViewerSettleSpring) { scaleValue = it }
                }
                scaleValue = targetScale
            }
            launch {
                if (panValue != targetPan) {
                    animateOffsetInto(panValue, targetPan, ViewerPanSpring) { panValue = it }
                }
                panValue = targetPan
            }
        }
    }

    fun animatePullTo(target: Float) {
        pullJob?.cancel()
        pullJob = scope.launch {
            if (pullValue != target) {
                animateFloatInto(pullValue, target, ViewerSettleSpring) { pullValue = it }
            }
            pullValue = target
        }
    }

    BackHandler(enabled = true) { requestDismiss() }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .consumeOverlayPointer()
            .drawBehind {
                val t = progress.value.coerceIn(0f, 1f)
                val dragFade = (
                    pullValue / (size.height.coerceAtLeast(1f) * 0.9f)
                    ).coerceIn(0f, 0.35f)
                // 统一使用纯浅色 #F5F6F8，仅随动画进度改变透明度，不叠加任何深色压暗。
                drawRect(
                    color = PreviewCanvas,
                    alpha = (t * (1f - dragFade)).coerceIn(0f, 1f),
                )
            },
    ) {
        Canvas(
            modifier = Modifier
                .fillMaxSize()
                .pointerInput(imageKey, closing, statusTopPx, navBottomPx) {
                    if (closing) return@pointerInput
                    fun safeAspect(value: Float): Float =
                        if (value.isFinite() && value > 0.0001f) value else 1f
                    fun fitSize(aspectValue: Float): Pair<Float, Float> {
                        val safe = safeAspect(aspectValue)
                        val availW = (size.width - padPx * 2f).coerceAtLeast(1f)
                        val availH = (
                            size.height - statusTopPx - topChromePx - navBottomPx -
                                bottomChromePx - padPx * 2f
                            ).coerceAtLeast(1f)
                        return if (safe > availW / availH) {
                            availW to (availW / safe)
                        } else {
                            (availH * safe) to availH
                        }
                    }
                    fun clampPan(value: Offset, s: Float, aspectValue: Float): Offset {
                        val scale = s.coerceAtLeast(1f)
                        val (fitW, fitH) = fitSize(aspectValue)
                        val maxX = (fitW * (scale - 1f) / 2f).coerceAtLeast(0f)
                        val maxY = (fitH * (scale - 1f) / 2f).coerceAtLeast(0f)
                        return Offset(
                            if (value.x.isFinite()) value.x.coerceIn(-maxX, maxX) else 0f,
                            if (value.y.isFinite()) value.y.coerceIn(-maxY, maxY) else 0f,
                        )
                    }
                    val dismissThreshold = (size.height * 0.14f)
                        .coerceAtLeast(90.dp.toPx())

                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false)
                        settleJob?.cancel()
                        pullJob?.cancel()
                        val downTime = down.uptimeMillis
                        var moved = false
                        var maxPointers = 1
                        var mode = 0 // 0 未判定，1 下拉关闭，2 缩放/平移
                        var lastEventTime = down.uptimeMillis
                        var active = true
                        while (active) {
                            val event = awaitPointerEvent()
                            val pressed = event.changes.filter { it.pressed }
                            if (pressed.isEmpty()) {
                                active = false
                                break
                            }
                            lastEventTime = event.changes.maxOfOrNull { it.uptimeMillis } ?: lastEventTime
                            if (pressed.size > 1) {
                                maxPointers = maxOf(maxPointers, pressed.size)
                                moved = true
                                mode = 2
                            }
                            val currentScale = scaleValue
                            if (pressed.size >= 2 || mode == 2 || currentScale > 1.01f) {
                                val zoom = event.calculateZoom()
                                val panDelta = event.calculatePan()
                                val centroid = event.calculateCentroid(useCurrent = true)
                                if (zoom != 1f || panDelta != Offset.Zero) {
                                    moved = true
                                    mode = 2
                                    val newScale = (currentScale * zoom).coerceIn(1f, 6f)
                                    val ratio = newScale / currentScale
                                    val center = Offset(size.width / 2f, size.height / 2f)
                                    val newPanRaw = centroid - center -
                                        (centroid - panDelta - center - panValue) * ratio
                                    scaleValue = newScale
                                    panValue = clampPan(newPanRaw, newScale, aspectState.value)
                                    event.changes.forEach {
                                        if (it.positionChanged()) it.consume()
                                    }
                                }
                            } else {
                                val change = event.changes.firstOrNull { it.id == down.id }
                                    ?: pressed.first()
                                val delta = change.positionChange()
                                if (!moved && delta.getDistance() > viewConfiguration.touchSlop) {
                                    moved = true
                                }
                                if (moved) {
                                    mode = 1
                                    pullValue = (pullValue + delta.y).coerceAtLeast(0f)
                                    change.consume()
                                }
                            }
                        }
                        if (mode == 1) {
                            val dragged = pullValue
                            if (dragged >= dismissThreshold) {
                                requestDismiss()
                            } else if (dragged > 0f) {
                                animatePullTo(0f)
                            }
                        } else if (!moved && maxPointers == 1 && lastEventTime - downTime < 300L) {
                            val upTime = SystemClock.uptimeMillis()
                            if (upTime - lastTapUp <= 260L) {
                                lastTapUp = 0L
                                val aspectValue = aspectState.value
                                val currentScale = scaleValue
                                if (currentScale > 1.05f) {
                                    animateTransform(1f, Offset.Zero)
                                } else {
                                    val targetScale = 2.5f
                                    val center = Offset(size.width / 2f, size.height / 2f)
                                    val newPan = clampPan(
                                        down.position - center -
                                            (down.position - center - panValue) *
                                            (targetScale / currentScale),
                                        targetScale,
                                        aspectValue,
                                    )
                                    animateTransform(targetScale, newPan)
                                }
                            } else {
                                lastTapUp = upTime
                            }
                        } else if (mode == 2) {
                            val aspectValue = aspectState.value
                            val settleScale = scaleValue.coerceAtLeast(1f)
                            val clamped = clampPan(panValue, settleScale, aspectValue)
                            if (clamped != panValue || scaleValue < 1f) {
                                animateTransform(settleScale, clamped)
                            }
                        }
                    }
                },
        ) {
            val t = progress.value.coerceIn(0f, 1f)
            val availW = (size.width - padPx * 2f).coerceAtLeast(1f)
            val contentTop = statusTopPx + topChromePx + padPx
            val contentBottom = (
                size.height - navBottomPx - bottomChromePx - padPx
                ).coerceAtLeast(contentTop + 1f)
            val availH = (contentBottom - contentTop).coerceAtLeast(1f)
            val fitW: Float
            val fitH: Float
            if (aspect > availW / availH) {
                fitW = availW
                fitH = fitW / aspect
            } else {
                fitH = availH
                fitW = fitH * aspect
            }
            val fitCenter = Offset(size.width / 2f, (contentTop + contentBottom) / 2f)
            val currentScale = scaleValue
            val currentPan = panValue
            val scaledW = fitW * currentScale
            val scaledH = fitH * currentScale
            val targetCenter = Offset(
                fitCenter.x + currentPan.x,
                fitCenter.y + currentPan.y + pullValue,
            )
            val targetRect = Rect(
                left = targetCenter.x - scaledW / 2f,
                top = targetCenter.y - scaledH / 2f,
                right = targetCenter.x + scaledW / 2f,
                bottom = targetCenter.y + scaledH / 2f,
            )
            val hasOrigin = origin.isValid
            val currentRect: Rect
            val cornerTL: Float
            val cornerTR: Float
            val cornerBR: Float
            val cornerBL: Float
            val imageAlpha: Float
            if (hasOrigin) {
                val startRect = origin.rect
                currentRect = Rect(
                    left = lerp(startRect.left, targetRect.left, t),
                    top = lerp(startRect.top, targetRect.top, t),
                    right = lerp(startRect.right, targetRect.right, t),
                    bottom = lerp(startRect.bottom, targetRect.bottom, t),
                )
                cornerTL = lerp(origin.topCornerPx, targetCornerPx, t)
                cornerTR = cornerTL
                cornerBL = lerp(origin.bottomCornerPx, targetCornerPx, t)
                cornerBR = cornerBL
                imageAlpha = 1f
            } else {
                val s = lerp(0.94f, 1f, t)
                currentRect = Rect(
                    left = targetCenter.x - scaledW * s / 2f,
                    top = targetCenter.y - scaledH * s / 2f,
                    right = targetCenter.x + scaledW * s / 2f,
                    bottom = targetCenter.y + scaledH * s / 2f,
                )
                cornerTL = targetCornerPx
                cornerTR = targetCornerPx
                cornerBR = targetCornerPx
                cornerBL = targetCornerPx
                imageAlpha = t.coerceIn(0f, 1f)
            }
            val rectW = currentRect.width.let { if (it.isFinite()) it.coerceAtLeast(1f) else 1f }
            val rectH = currentRect.height.let { if (it.isFinite()) it.coerceAtLeast(1f) else 1f }
            val safeBmp = safeBitmap
            val bmpW = safeBmp?.width?.toFloat() ?: 1f
            val bmpH = safeBmp?.height?.toFloat() ?: 1f
            val dstAspect = rectW / rectH
            val srcAspect = bmpW / bmpH
            val srcW: Float
            val srcH: Float
            if (srcAspect > dstAspect) {
                srcH = bmpH
                srcW = bmpH * dstAspect
            } else {
                srcW = bmpW
                srcH = bmpW / dstAspect
            }
            val srcWInt = srcW.roundToInt().coerceIn(1, safeBmp?.width ?: 1)
            val srcHInt = srcH.roundToInt().coerceIn(1, safeBmp?.height ?: 1)
            val srcXInt = ((bmpW - srcW) / 2f).roundToInt()
                .coerceIn(0, ((safeBmp?.width ?: 1) - srcWInt).coerceAtLeast(0))
            val srcYInt = ((bmpH - srcH) / 2f).roundToInt()
                .coerceIn(0, ((safeBmp?.height ?: 1) - srcHInt).coerceAtLeast(0))
            val dstOffset = IntOffset(
                currentRect.left.roundToInt(),
                currentRect.top.roundToInt(),
            )
            val dstSize = IntSize(
                rectW.roundToInt().coerceAtLeast(1),
                rectH.roundToInt().coerceAtLeast(1),
            )
            val imagePath = Path().apply {
                addRoundRect(
                    RoundRect(
                        currentRect.left,
                        currentRect.top,
                        currentRect.right,
                        currentRect.bottom,
                        CornerRadius(cornerTL),
                        CornerRadius(cornerTR),
                        CornerRadius(cornerBR),
                        CornerRadius(cornerBL),
                    ),
                )
            }
            clipPath(imagePath) {
                val drawable = imageBitmap
                if (drawable != null && safeBmp != null) {
                    drawImage(
                        image = drawable,
                        srcOffset = IntOffset(srcXInt, srcYInt),
                        srcSize = IntSize(srcWInt, srcHInt),
                        dstOffset = dstOffset,
                        dstSize = dstSize,
                        alpha = imageAlpha,
                        filterQuality = FilterQuality.High,
                    )
                }
            }
            if (imageAlpha > 0.01f) {
                drawPath(
                    path = imagePath,
                    color = Color(0x140F172A),
                    style = Stroke(width = 1.dp.toPx()),
                )
            }
        }

        val chromeAlpha = viewerChromeAlpha(progress.value.coerceIn(0f, 1f))

        Box(
            modifier = Modifier
                .align(Alignment.TopCenter)
                .fillMaxWidth()
                .graphicsLayer {
                    alpha = chromeAlpha
                    translationY = -(1f - chromeAlpha) * 12.dp.toPx()
                },
        ) {
            ViewerTopBar(
                title = title,
                details = details,
                onClose = { requestDismiss() },
            )
        }

        Column(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .graphicsLayer {
                    alpha = chromeAlpha
                    translationY = (1f - chromeAlpha) * 18.dp.toPx()
                }
                .background(AirCard),
        ) {
            Box(
                Modifier
                    .fillMaxWidth()
                    .height(0.75.dp)
                    .background(AirHairline),
            )
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .padding(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                bottomActions(
                    { text -> showNotice(text) },
                    { after -> requestDismiss(after) },
                )
            }
        }

        notice?.let { text ->
            Box(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .navigationBarsPadding()
                    .padding(bottom = 96.dp)
                    .graphicsLayer { alpha = chromeAlpha }
                    .clip(PillShape)
                    .background(Color(0xF2FFFFFF))
                    .border(1.dp, AirHairline, PillShape)
                    .padding(horizontal = 16.dp, vertical = 9.dp),
            ) {
                Text(
                    text = text,
                    color = AirInk,
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }
    }
}

@Composable
private fun ViewerTopBar(
    title: String,
    details: String,
    onClose: () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .padding(start = 14.dp, end = 14.dp, top = 10.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        ViewerCircleButton(
            description = "关闭",
            onClick = onClose,
        ) {
            Icon(
                Icons.Filled.Close,
                contentDescription = null,
                tint = AirInk,
                modifier = Modifier.size(19.dp),
            )
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(
                text = title,
                color = AirInk,
                fontSize = 14.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Spacer(Modifier.height(1.dp))
            Text(
                text = details,
                color = AirSub,
                fontSize = 11.sp,
                maxLines = 1,
            )
        }
    }
}

@Composable
private fun ViewerCircleButton(
    description: String,
    onClick: () -> Unit,
    content: @Composable () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    Box(
        modifier = Modifier
            .size(40.dp)
            .airPressScale(interaction, pressedScale = 0.92f)
            .shadow(
                elevation = 6.dp,
                shape = CircleShape,
                clip = false,
                ambientColor = Color(0x140F172A),
                spotColor = Color(0x220F172A),
            )
            .clip(CircleShape)
            .background(Color(0xF2FFFFFF))
            .border(1.dp, AirHairline, CircleShape)
            .clickable(
                interactionSource = interaction,
                indication = null,
                onClickLabel = description,
                onClick = onClick,
            ),
        contentAlignment = Alignment.Center,
    ) {
        content()
    }
}

/** 底部操作栏次级按钮（浅色白底）。 */
@Composable
internal fun ViewerActionButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    leading: @Composable () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    Row(
        modifier = modifier
            .height(46.dp)
            .airPressScale(interaction, pressedScale = 0.95f)
            .shadow(
                elevation = 4.dp,
                shape = RoundedCornerShape(14.dp),
                clip = false,
                ambientColor = Color(0x140F172A),
                spotColor = Color(0x1F0F172A),
            )
            .clip(RoundedCornerShape(14.dp))
            .background(AirCard)
            .border(1.dp, AirHairline, RoundedCornerShape(14.dp))
            .clickable(
                interactionSource = interaction,
                indication = null,
                onClick = onClick,
            )
            .padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.Center,
    ) {
        leading()
        Spacer(Modifier.width(6.dp))
        Text(
            text = text,
            color = AirInk,
            fontSize = 13.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** 底部操作栏蓝色主按钮。 */
@Composable
internal fun ViewerPrimaryButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    leading: @Composable () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val shape = RoundedCornerShape(14.dp)
    Row(
        modifier = modifier
            .height(46.dp)
            .airPressScale(interaction, pressedScale = 0.96f)
            .shadow(
                elevation = 6.dp,
                shape = shape,
                clip = false,
                ambientColor = Color(0x262563EB),
                spotColor = Color(0x402563EB),
            )
            .clip(shape)
            .background(AirBlue)
            .clickable(
                interactionSource = interaction,
                indication = null,
                onClick = onClick,
            )
            .padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.Center,
    ) {
        leading()
        Spacer(Modifier.width(7.dp))
        Text(
            text = text,
            color = Color.White,
            fontSize = 13.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

private fun readOriginalImage(context: Context, item: FeedItem): OriginalImage? {
    val path = item.path
    if (!path.isNullOrBlank()) {
        if (path.startsWith("content://") || path.startsWith("file://")) {
            val uri = Uri.parse(path)
            val bytes = runCatchingCancellable {
                context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
            }.getOrNull()
            if (bytes != null && bytes.isNotEmpty()) {
                val mime = runCatching { context.contentResolver.getType(uri).orEmpty() }
                    .getOrDefault("")
                val format = when {
                    mime.contains("jpeg", ignoreCase = true) || mime.contains("jpg", ignoreCase = true) -> "jpeg"
                    mime.contains("webp", ignoreCase = true) -> "webp"
                    mime.contains("gif", ignoreCase = true) -> "gif"
                    mime.contains("bmp", ignoreCase = true) -> "bmp"
                    else -> normalizePreviewImageFormat(
                        uri.lastPathSegment?.substringAfterLast('.', "")
                            ?.takeIf { it.isNotBlank() } ?: "png",
                    )
                }
                return OriginalImage(bytes, format)
            }
        } else {
            val file = File(path)
            if (file.exists() && file.isFile) {
                val bytes = runCatchingCancellable { file.readBytes() }.getOrNull()
                if (bytes != null && bytes.isNotEmpty()) {
                    return OriginalImage(
                        bytes,
                        normalizePreviewImageFormat(path.substringAfterLast('.', "png")),
                    )
                }
            }
        }
    }
    val dataUrl = item.preview
    if (!dataUrl.isNullOrBlank()) {
        val comma = dataUrl.indexOf(',')
        if (comma > 0) {
            val meta = dataUrl.substring(0, comma)
            val payload = dataUrl.substring(comma + 1)
            val bytes = runCatchingCancellable {
                if (meta.contains("base64", ignoreCase = true)) {
                    Base64.decode(payload, Base64.DEFAULT)
                } else {
                    Uri.decode(payload).toByteArray()
                }
            }.getOrNull()
            if (bytes != null && bytes.isNotEmpty()) {
                val mime = meta.substringAfter("data:", "").substringBefore(';')
                val format = when {
                    mime.contains("jpeg", true) || mime.contains("jpg", true) -> "jpeg"
                    mime.contains("webp", true) -> "webp"
                    mime.contains("gif", true) -> "gif"
                    mime.contains("bmp", true) -> "bmp"
                    else -> "png"
                }
                return OriginalImage(bytes, format)
            }
        }
    }
    return null
}

/**
 * Decodes the original image off the main thread with a memory-bounded sample
 * size. Huge images are downsampled by powers of two so they stay crisp while
 * staying within hardware texture limits and avoiding OOM.
 */
internal fun decodeViewerBitmap(bytes: ByteArray): Bitmap? = runCatchingCancellable {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    val width = bounds.outWidth
    val height = bounds.outHeight
    if (width <= 0 || height <= 0) return@runCatchingCancellable null
    val sample = viewerSampleSize(width, height)
    val options = BitmapFactory.Options().apply {
        inSampleSize = sample
        inPreferredConfig = Bitmap.Config.ARGB_8888
        inDither = false
    }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
}.getOrNull()

private fun viewerSampleSize(width: Int, height: Int): Int {
    val maxMemory = Runtime.getRuntime().maxMemory()
    val budgetBytes = (maxMemory / 4L)
        .coerceAtMost(48L * 1024L * 1024L)
        .coerceAtLeast(24L * 1024L * 1024L)
    val maxEdge = 4096
    var sample = 1
    while (sample < 64) {
        val sampledW = width / sample
        val sampledH = height / sample
        val w = sampledW.coerceAtLeast(1).toLong()
        val h = sampledH.coerceAtLeast(1).toLong()
        if (w * h * 4L <= budgetBytes && sampledW <= maxEdge && sampledH <= maxEdge) break
        sample *= 2
    }
    return sample
}

internal fun decodeImageFileForViewer(file: File): Bitmap? = runCatchingCancellable {
    if (!file.exists() || !file.isFile) return@runCatchingCancellable null
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(file.absolutePath, bounds)
    if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return@runCatchingCancellable null
    val options = BitmapFactory.Options().apply {
        inSampleSize = viewerSampleSize(bounds.outWidth, bounds.outHeight)
        inPreferredConfig = Bitmap.Config.ARGB_8888
        inDither = false
    }
    BitmapFactory.decodeFile(file.absolutePath, options)
}.getOrNull()

internal fun normalizePreviewImageFormat(ext: String): String = when (ext.lowercase()) {
    "jpg", "jpeg" -> "jpeg"
    "webp" -> "webp"
    "bmp" -> "bmp"
    "gif" -> "gif"
    else -> "png"
}
