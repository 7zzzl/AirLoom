package com.airloom.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import com.airloom.app.data.FeedItem
import com.airloom.app.data.TransferHistoryItem
import kotlinx.coroutines.launch

/** 共享容器动画起点：被点击卡片中图片区域在根坐标系下的精确位置与圆角。 */
internal data class PreviewOrigin(
    val rect: Rect = Rect.Zero,
    val topCornerPx: Float = 0f,
    val bottomCornerPx: Float = 0f,
) {
    val isValid: Boolean get() = rect.width > 1f && rect.height > 1f
}

/** 根级全屏预览状态：统一挂载在 MainActivity 最顶层覆盖层，沿用主窗口浅色状态栏。 */
internal sealed interface FullscreenPreview {
    val key: String

    data class ClipboardImage(
        val item: FeedItem,
        val preview: PreviewImage,
        val origin: PreviewOrigin,
    ) : FullscreenPreview {
        override val key: String get() = "clipboard:${item.id}"
    }

    data class RemoteFile(
        val target: RemotePreviewTarget,
        val onDownload: (openAfter: Boolean) -> Unit,
        val onCopyImage: (onResult: (Boolean) -> Unit) -> Unit = { it(false) },
    ) : FullscreenPreview {
        override val key: String get() = "remote:${target.rootId}/${target.rel}"
    }

    data class LocalFile(
        val item: TransferHistoryItem,
        val onToast: (String) -> Unit,
    ) : FullscreenPreview {
        override val key: String get() = "local:${item.id}"
    }
}

internal object FullscreenPreviewController {
    var current by mutableStateOf<FullscreenPreview?>(null)
        private set

    fun show(preview: FullscreenPreview) {
        current = preview
    }

    fun dismiss(key: String? = null) {
        if (key == null || current?.key == key) current = null
    }
}

/** 最顶层全屏预览宿主：位于主界面之上，同属 MainActivity 窗口，无独立 Dialog 暗幕。 */
@Composable
internal fun FullscreenPreviewHost() {
    val preview = FullscreenPreviewController.current ?: return
    key(preview.key) {
        when (preview) {
            is FullscreenPreview.ClipboardImage -> ImagePreviewOverlay(
                item = preview.item,
                preview = preview.preview,
                origin = preview.origin,
                onDismiss = { FullscreenPreviewController.dismiss(preview.key) },
            )
            is FullscreenPreview.RemoteFile -> PreviewMotionHost(
                onDismiss = { FullscreenPreviewController.dismiss(preview.key) },
            ) { requestClose ->
                RemoteFilePreviewOverlay(
                    target = preview.target,
                    onDismiss = { requestClose(null) },
                    onDownload = { openAfter ->
                        requestClose { preview.onDownload(openAfter) }
                    },
                    onCopyImage = preview.onCopyImage,
                )
            }
            is FullscreenPreview.LocalFile -> PreviewMotionHost(
                onDismiss = { FullscreenPreviewController.dismiss(preview.key) },
            ) { requestClose ->
                LocalFilePreviewOverlay(
                    item = preview.item,
                    onDismiss = { requestClose(null) },
                    onToast = preview.onToast,
                )
            }
        }
    }
}

/**
 * 文件预览统一动效壳：打开时从 0.94f 弹性放大至 1.0f 并淡入，
 * 背景使用纯浅色半透明柔光遮罩；关闭时反向微缩淡出后再卸载预览。
 */
@Composable
private fun PreviewMotionHost(
    onDismiss: () -> Unit,
    content: @Composable (requestClose: (after: (() -> Unit)?) -> Unit) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val progress = remember { Animatable(0f) }
    var closing by remember { mutableStateOf(false) }
    val queuedAfter = remember { mutableListOf<() -> Unit>() }
    val latestDismiss by rememberUpdatedState(onDismiss)
    LaunchedEffect(Unit) {
        progress.snapTo(0f)
        progress.animateTo(
            targetValue = 1f,
            animationSpec = spring(dampingRatio = 0.80f, stiffness = 360f),
        )
        progress.snapTo(1f)
    }
    val requestClose: ((() -> Unit)?) -> Unit = { after ->
        if (after != null) queuedAfter.add(after)
        if (!closing) {
            closing = true
            scope.launch {
                progress.animateTo(
                    targetValue = 0f,
                    animationSpec = tween(durationMillis = 170, easing = FastOutSlowInEasing),
                )
                val actions = queuedAfter.toList()
                queuedAfter.clear()
                latestDismiss()
                actions.forEach { it() }
            }
        }
    }
    Box(Modifier.fillMaxSize()) {
        Box(
            Modifier
                .fillMaxSize()
                .drawBehind {
                    val p = progress.value.coerceIn(0f, 1f)
                    drawRect(Color(0xFFF5F6F8).copy(alpha = 0.72f * p))
                },
        )
        Box(
            Modifier
                .fillMaxSize()
                .graphicsLayer {
                    val p = progress.value
                    val scale = 0.94f + 0.06f * p
                    scaleX = scale
                    scaleY = scale
                    alpha = p.coerceIn(0f, 1f)
                },
        ) {
            content(requestClose)
        }
    }
}

/** 覆盖层根节点拦截触摸：节点存在即阻挡下层界面命中，但不消费事件以免影响子手势。 */
internal fun Modifier.consumeOverlayPointer(): Modifier = this.pointerInput(Unit) {
    awaitPointerEventScope {
        while (true) {
            awaitPointerEvent()
        }
    }
}
