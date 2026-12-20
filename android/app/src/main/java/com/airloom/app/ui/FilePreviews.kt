package com.airloom.app.ui

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Matrix
import android.graphics.pdf.PdfRenderer
import android.os.ParcelFileDescriptor
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Android
import androidx.compose.material.icons.filled.ArrowBack
import androidx.compose.material.icons.filled.Audiotrack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.FolderZip
import androidx.compose.material.icons.filled.InsertDriveFile
import androidx.compose.material.icons.filled.Movie
import androidx.compose.material.icons.filled.OpenInNew
import androidx.compose.material.icons.filled.PictureAsPdf
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.airloom.app.data.TransferHistoryItem
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirBlueSoft
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirFaint
import com.airloom.app.ui.theme.AirHairline
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.AirSub
import com.airloom.app.ui.theme.PillShape
import com.airloom.app.util.humanSize
import com.airloom.app.util.runCatchingCancellable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.airloom_core.FfiEntry
import uniffi.airloom_core.FfiImagePreview
import uniffi.airloom_core.FfiTextPreview
import java.io.File
import java.nio.ByteBuffer
import java.nio.charset.Charset
import java.nio.charset.CodingErrorAction
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.roundToInt

internal val PreviewCanvas = Color(0xFFF5F6F8)
private const val TEXT_PREVIEW_LIMIT = 256 * 1024
private const val IMAGE_PREVIEW_MAX_EDGE = 1600

internal data class RemotePreviewTarget(
    val rootId: String,
    val rel: String,
    val pathLabel: String,
    val entry: FfiEntry,
)

internal data class PendingDownloadRequest(
    val entry: FfiEntry,
    val openAfter: Boolean,
)

private sealed class PreviewLoad<out T> {
    data object Loading : PreviewLoad<Nothing>()
    data class Ready<T>(val value: T) : PreviewLoad<T>()
    data class Failed(val message: String) : PreviewLoad<Nothing>()
}

private val TextExtensions = setOf(
    "txt", "md", "markdown", "json", "xml", "log", "csv", "ini", "conf", "cfg",
    "yaml", "yml", "toml", "properties", "kt", "kts", "java", "rs", "py", "js",
    "jsx", "ts", "tsx", "html", "htm", "css", "scss", "less", "sh", "bash", "bat",
    "cmd", "ps1", "sql", "c", "cc", "cpp", "h", "hpp", "cs", "go", "php", "rb",
    "lua", "gradle", "env", "patch", "diff",
)

private val ImageExtensions = setOf("jpg", "jpeg", "png", "webp", "gif", "bmp")

private fun extensionOf(name: String): String =
    name.substringAfterLast('.', "").lowercase(Locale.getDefault())

internal fun isPreviewableTextFile(name: String): Boolean =
    extensionOf(name) in TextExtensions

internal fun isPreviewableImageFile(name: String): Boolean =
    extensionOf(name) in ImageExtensions

private fun isPdfFile(name: String): Boolean = extensionOf(name) == "pdf"

/**
 * 全屏文件预览骨架：不再使用 Dialog，而是作为根级覆盖层直接绘制在主窗口内，
 * 继承浅色 Edge-to-Edge 状态栏（深色图标）。正文区固定 weight(1f) + 裁剪，
 * 底栏固定在屏幕底部并自带 navigationBarsPadding，长内容滚动不会把操作栏挤出屏幕。
 */
@Composable
private fun LightPreviewScaffold(
    title: String,
    subtitle: String?,
    onClose: () -> Unit,
    headerActions: @Composable RowScope.() -> Unit = {},
    bottomBar: (@Composable () -> Unit)? = null,
    content: @Composable BoxScope.() -> Unit,
) {
    BackHandler(enabled = true) { onClose() }
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(PreviewCanvas)
            .consumeOverlayPointer(),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .statusBarsPadding()
                .height(56.dp)
                .padding(horizontal = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            LightCircleButton(
                icon = Icons.Filled.ArrowBack,
                description = "返回",
                onClick = onClose,
            )
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    text = title,
                    color = AirInk,
                    fontSize = 14.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (!subtitle.isNullOrBlank()) {
                    Text(
                        text = subtitle,
                        color = AirFaint,
                        fontSize = 11.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = 1.dp),
                    )
                }
            }
            headerActions()
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .clipToBounds()
                .then(
                    if (bottomBar == null) Modifier.navigationBarsPadding() else Modifier,
                ),
            content = content,
        )
        if (bottomBar != null) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(AirCard),
            ) {
                Box(
                    Modifier
                        .fillMaxWidth()
                        .height(0.75.dp)
                        .background(AirHairline),
                )
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .navigationBarsPadding()
                        .padding(horizontal = 16.dp, vertical = 12.dp),
                ) {
                    bottomBar()
                }
            }
        }
    }
}

@Composable
private fun PreviewBottomRow(content: @Composable RowScope.() -> Unit) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        content = content,
    )
}

@Composable
private fun LightCircleButton(
    icon: ImageVector,
    description: String,
    onClick: () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    Box(
        modifier = Modifier
            .size(38.dp)
            .shadow(
                elevation = 3.dp,
                shape = CircleShape,
                clip = false,
                ambientColor = Color(0x120F172A),
                spotColor = Color(0x1C0F172A),
            )
            .clip(CircleShape)
            .background(AirCard)
            .border(1.dp, AirHairline, CircleShape)
            .clickable(
                interactionSource = interaction,
                indication = null,
                onClickLabel = description,
                onClick = onClick,
            ),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            icon,
            contentDescription = description,
            tint = AirInk,
            modifier = Modifier.size(18.dp),
        )
    }
}

@Composable
private fun LightPillButton(
    text: String,
    onClick: () -> Unit,
    primary: Boolean,
    enabled: Boolean = true,
    modifier: Modifier = Modifier,
    leadingIcon: ImageVector? = null,
) {
    val interaction = remember { MutableInteractionSource() }
    val shape = RoundedCornerShape(14.dp)
    val background = when {
        !enabled -> Color(0xFFE8ECF2)
        primary -> AirBlue
        else -> AirCard
    }
    val contentColor = when {
        !enabled -> AirFaint
        primary -> Color.White
        else -> AirInk
    }
    Row(
        modifier = modifier
            .height(46.dp)
            .clip(shape)
            .background(background)
            .then(
                if (primary) Modifier else Modifier.border(1.dp, AirHairline, shape),
            )
            .clickable(
                enabled = enabled,
                interactionSource = interaction,
                indication = null,
                onClick = onClick,
            )
            .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.Center,
    ) {
        if (leadingIcon != null) {
            Icon(
                leadingIcon,
                contentDescription = null,
                tint = contentColor,
                modifier = Modifier.size(16.dp),
            )
            Spacer(Modifier.width(6.dp))
        }
        Text(
            text = text,
            color = contentColor,
            fontSize = 13.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun LightToggleChip(
    label: String,
    active: Boolean,
    onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(10.dp)
    Box(
        modifier = Modifier
            .clip(shape)
            .background(if (active) AirBlueSoft else AirCard)
            .border(1.dp, if (active) Color(0x332563EB) else AirHairline, shape)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick,
            )
            .padding(horizontal = 10.dp, vertical = 6.dp),
    ) {
        Text(
            text = label,
            color = if (active) AirBlue else AirSub,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
private fun PreviewLoading(message: String) {
    Column(
        modifier = Modifier.fillMaxSize(),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        CircularProgressIndicator(
            modifier = Modifier.size(22.dp),
            strokeWidth = 2.dp,
            color = AirSub,
        )
        Spacer(Modifier.height(12.dp))
        Text(message, color = AirSub, fontSize = 12.5.sp)
    }
}

@Composable
private fun PreviewError(message: String, onRetry: () -> Unit) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(horizontal = 32.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            Modifier
                .size(64.dp)
                .clip(RoundedCornerShape(20.dp))
                .background(AirCard),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                Icons.Filled.InsertDriveFile,
                contentDescription = null,
                tint = AirFaint,
                modifier = Modifier.size(28.dp),
            )
        }
        Spacer(Modifier.height(14.dp))
        Text(
            text = message,
            color = AirSub,
            fontSize = 13.sp,
            lineHeight = 20.sp,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(14.dp))
        LightPillButton(
            text = "重试",
            onClick = onRetry,
            primary = false,
            leadingIcon = Icons.Filled.Refresh,
        )
    }
}

private fun previewErrorMessage(failure: Throwable): String {
    val raw = failure.message.orEmpty()
    return if (raw.contains("no active peer session", ignoreCase = true)) {
        "文件通道尚未就绪，请稍后重试"
    } else {
        CoreHolder.exceptionMessage(failure)
    }
}

@Composable
internal fun RemoteFilePreviewOverlay(
    target: RemotePreviewTarget,
    onDismiss: () -> Unit,
    onDownload: (openAfter: Boolean) -> Unit,
    onCopyImage: (onResult: (Boolean) -> Unit) -> Unit = { it(false) },
) {
    val name = target.entry.name
    when {
        isPreviewableImageFile(name) -> RemoteImagePreview(target, onDismiss, onDownload, onCopyImage)
        isPreviewableTextFile(name) -> RemoteTextPreview(target, onDismiss, onDownload)
        else -> RemoteFileDetail(target, onDismiss, onDownload)
    }
}

@Composable
private fun RemoteTextPreview(
    target: RemotePreviewTarget,
    onDismiss: () -> Unit,
    onDownload: (openAfter: Boolean) -> Unit,
) {
    var attempt by remember(target.rootId, target.rel) { mutableIntStateOf(0) }
    val state by produceState<PreviewLoad<FfiTextPreview>>(
        initialValue = PreviewLoad.Loading,
        target.rootId,
        target.rel,
        attempt,
    ) {
        value = PreviewLoad.Loading
        value = try {
            val result = retryFileChannelCall {
                CoreHolder.readTextPreview(target.rootId, target.rel, TEXT_PREVIEW_LIMIT)
            }.getOrThrow()
            PreviewLoad.Ready(result)
        } catch (failure: Throwable) {
            if (CoreHolder.isCancellation(failure)) throw failure
            PreviewLoad.Failed(previewErrorMessage(failure))
        }
    }
    // 远程文件文本预览无论加载/失败/成功都固定显示底部蓝色「下载原文件」主按钮。
    val downloadBottomBar: @Composable () -> Unit = {
        PreviewBottomRow {
            LightPillButton(
                text = "下载原文件",
                onClick = { onDismiss(); onDownload(false) },
                primary = true,
                leadingIcon = Icons.Filled.Download,
                modifier = Modifier.weight(1f),
            )
        }
    }
    when (val current = state) {
        PreviewLoad.Loading -> LightPreviewScaffold(
            title = target.entry.name,
            subtitle = "文本预览",
            onClose = onDismiss,
            bottomBar = downloadBottomBar,
        ) { PreviewLoading("正在读取文本预览…") }
        is PreviewLoad.Failed -> LightPreviewScaffold(
            title = target.entry.name,
            subtitle = "文本预览",
            onClose = onDismiss,
            bottomBar = downloadBottomBar,
        ) { PreviewError(current.message) { attempt++ } }
        is PreviewLoad.Ready -> LightTextPreviewOverlay(
            title = target.entry.name,
            subtitle = "文本预览 · ${humanSize(current.value.totalSize.toLong())}",
            text = current.value.text,
            truncated = current.value.truncated,
            onClose = onDismiss,
            bottomActions = {
                LightPillButton(
                    text = "下载原文件",
                    onClick = { onDismiss(); onDownload(false) },
                    primary = true,
                    leadingIcon = Icons.Filled.Download,
                    modifier = Modifier.weight(1f),
                )
            },
        )
    }
}

@Composable
private fun RemoteImagePreview(
    target: RemotePreviewTarget,
    onDismiss: () -> Unit,
    onDownload: (openAfter: Boolean) -> Unit,
    onCopyImage: (onResult: (Boolean) -> Unit) -> Unit,
) {
    var attempt by remember(target.rootId, target.rel) { mutableIntStateOf(0) }
    val state by produceState<PreviewLoad<Pair<FfiImagePreview, Bitmap>>>(
        initialValue = PreviewLoad.Loading,
        target.rootId,
        target.rel,
        attempt,
    ) {
        value = PreviewLoad.Loading
        var bitmap: Bitmap? = null
        value = try {
            val preview = retryFileChannelCall {
                CoreHolder.readImagePreview(target.rootId, target.rel, IMAGE_PREVIEW_MAX_EDGE)
            }.getOrThrow()
            bitmap = withContext(Dispatchers.IO) { decodeViewerBitmap(preview.bytes) }
            val decoded = bitmap
            if (decoded != null) {
                PreviewLoad.Ready(preview to decoded)
            } else {
                PreviewLoad.Failed("无法解析图片预览")
            }
        } catch (failure: Throwable) {
            if (CoreHolder.isCancellation(failure)) throw failure
            PreviewLoad.Failed(previewErrorMessage(failure))
        }
        val owned = bitmap
        awaitDispose {
            owned?.let { if (!it.isRecycled) it.recycle() }
        }
    }
    val downloadBottomBar: @Composable () -> Unit = {
        PreviewBottomRow {
            LightPillButton(
                text = "下载原图",
                onClick = { onDismiss(); onDownload(false) },
                primary = true,
                leadingIcon = Icons.Filled.Download,
                modifier = Modifier.weight(1f),
            )
        }
    }
    when (val current = state) {
        PreviewLoad.Loading -> LightPreviewScaffold(
            title = target.entry.name,
            subtitle = "图片预览",
            onClose = onDismiss,
            bottomBar = downloadBottomBar,
        ) { PreviewLoading("正在加载图片预览…") }
        is PreviewLoad.Failed -> LightPreviewScaffold(
            title = target.entry.name,
            subtitle = "图片预览",
            onClose = onDismiss,
            bottomBar = downloadBottomBar,
        ) { PreviewError(current.message) { attempt++ } }
        is PreviewLoad.Ready -> {
            val (preview, bitmap) = current.value
            LightImageViewerOverlay(
                imageKey = "${target.rootId}/${target.rel}/$attempt",
                bitmap = bitmap,
                title = target.entry.name,
                details = if (preview.width > 0u && preview.height > 0u) {
                    "${preview.width} × ${preview.height}"
                } else {
                    ""
                },
                origin = PreviewOrigin(),
                internalMotion = false,
                onDismiss = onDismiss,
            ) { notify, closeThen ->
                ViewerActionButton(
                    text = "复制",
                    onClick = {
                        onCopyImage { ok -> notify(if (ok) "已复制到剪贴板" else "复制失败") }
                    },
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
                    text = "下载原图",
                    onClick = { closeThen { onDownload(false) } },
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
    }
}

@Composable
private fun RemoteFileDetail(
    target: RemotePreviewTarget,
    onDismiss: () -> Unit,
    onDownload: (openAfter: Boolean) -> Unit,
) {
    val entry = target.entry
    LightFileDetailPage(
        name = entry.name,
        sizeBytes = entry.size.toLong(),
        modifiedMs = entry.modifiedMs.toLong(),
        location = target.pathLabel,
        onClose = onDismiss,
        bottomActions = {
            LightPillButton(
                text = "下载到手机",
                onClick = { onDismiss(); onDownload(false) },
                primary = true,
                leadingIcon = Icons.Filled.Download,
                modifier = Modifier.weight(1f),
            )
        },
    )
}

private data class FileTypeStyle(
    val icon: ImageVector,
    val tint: Color,
    val background: Color,
)

private fun fileTypeStyle(name: String): FileTypeStyle {
    val ext = extensionOf(name)
    return when (ext) {
        "pdf" -> FileTypeStyle(Icons.Filled.PictureAsPdf, Color(0xFFDC2626), Color(0xFFFEF2F2))
        "mp3", "wav", "flac", "aac", "m4a", "ogg" ->
            FileTypeStyle(Icons.Filled.Audiotrack, Color(0xFF7C3AED), Color(0xFFF5F3FF))
        "mp4", "mkv", "mov", "avi", "webm", "flv", "m4v" ->
            FileTypeStyle(Icons.Filled.Movie, Color(0xFF0EA5E9), Color(0xFFF0F9FF))
        "doc", "docx", "xls", "xlsx", "ppt", "pptx", "rtf", "wps" ->
            FileTypeStyle(Icons.Filled.Description, Color(0xFF2563EB), AirBlueSoft)
        "zip", "rar", "7z", "tar", "gz", "bz2", "xz" ->
            FileTypeStyle(Icons.Filled.FolderZip, Color(0xFFD97706), Color(0xFFFFFBEB))
        "apk", "apks", "xapk" ->
            FileTypeStyle(Icons.Filled.Android, Color(0xFF16A34A), Color(0xFFF0FDF4))
        else -> FileTypeStyle(Icons.Filled.InsertDriveFile, AirSub, Color(0xFFF1F5F9))
    }
}

@Composable
private fun LightFileDetailPage(
    name: String,
    sizeBytes: Long,
    modifiedMs: Long,
    location: String,
    onClose: () -> Unit,
    bottomActions: @Composable RowScope.() -> Unit,
) {
    val style = fileTypeStyle(name)
    LightPreviewScaffold(
        title = "文件详情",
        subtitle = null,
        onClose = onClose,
        bottomBar = {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                content = bottomActions,
            )
        },
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 14.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(20.dp))
                    .background(AirCard)
                    .border(1.dp, AirHairline, RoundedCornerShape(20.dp))
                    .padding(horizontal = 22.dp, vertical = 26.dp),
                contentAlignment = Alignment.Center,
            ) {
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Box(
                        modifier = Modifier
                            .size(78.dp)
                            .clip(RoundedCornerShape(24.dp))
                            .background(style.background),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            style.icon,
                            contentDescription = null,
                            tint = style.tint,
                            modifier = Modifier.size(38.dp),
                        )
                    }
                    Spacer(Modifier.height(16.dp))
                    Text(
                        text = name,
                        color = AirInk,
                        fontSize = 16.sp,
                        lineHeight = 23.sp,
                        fontWeight = FontWeight.SemiBold,
                        textAlign = TextAlign.Center,
                    )
                }
            }
            Spacer(Modifier.height(12.dp))
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(18.dp))
                    .background(AirCard)
                    .border(1.dp, AirHairline, RoundedCornerShape(18.dp))
                    .padding(horizontal = 16.dp, vertical = 6.dp),
            ) {
                DetailRow("大小", humanSize(sizeBytes))
                DetailDivider()
                DetailRow(
                    "修改时间",
                    formatPreviewTime(modifiedMs),
                )
                DetailDivider()
                DetailRow("所在路径", location, maxLines = 4)
            }
            Spacer(Modifier.height(10.dp))
        }
    }
}

@Composable
private fun DetailRow(label: String, value: String, maxLines: Int = 1) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 12.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Text(
            text = label,
            color = AirFaint,
            fontSize = 12.sp,
            modifier = Modifier.width(68.dp),
        )
        Text(
            text = value,
            color = AirInk,
            fontSize = 13.sp,
            lineHeight = 19.sp,
            maxLines = maxLines,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
private fun DetailDivider() {
    Box(
        Modifier
            .fillMaxWidth()
            .height(0.75.dp)
            .background(AirHairline),
    )
}

private fun formatPreviewTime(ms: Long): String {
    if (ms <= 0L) return "未知"
    return runCatching {
        SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.getDefault()).format(Date(ms))
    }.getOrDefault("未知")
}

@Composable
internal fun LightTextPreviewOverlay(
    title: String,
    subtitle: String?,
    text: String,
    truncated: Boolean,
    onClose: () -> Unit,
    bottomActions: @Composable RowScope.() -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var monospace by remember { mutableStateOf(false) }
    var wrap by remember { mutableStateOf(true) }
    var notice by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(notice) {
        if (notice != null) {
            delay(1_600L)
            notice = null
        }
    }
    fun copyAll() {
        scope.launch {
            when (val result = ClipboardBridge.copyLocalText(context, text)) {
                ClipboardBridge.LocalCopyResult.Success -> notice = "已复制全文"
                is ClipboardBridge.LocalCopyResult.Failure -> notice = result.message
            }
        }
    }
    LightPreviewScaffold(
        title = title,
        subtitle = subtitle,
        onClose = onClose,
        bottomBar = {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                content = bottomActions,
            )
        },
    ) {
        Box(Modifier.fillMaxSize()) {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(start = 16.dp, end = 16.dp, top = 6.dp, bottom = 10.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    LightToggleChip(
                        label = if (monospace) "等宽字体 · 开" else "等宽字体 · 关",
                        active = monospace,
                        onClick = { monospace = !monospace },
                    )
                    LightToggleChip(
                        label = if (wrap) "自动换行 · 开" else "自动换行 · 关",
                        active = wrap,
                        onClick = { wrap = !wrap },
                    )
                    Spacer(Modifier.weight(1f))
                    LightToggleChip(
                        label = "复制全文",
                        active = false,
                        onClick = { copyAll() },
                    )
                }
                Spacer(Modifier.height(10.dp))
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f)
                        .clip(RoundedCornerShape(16.dp))
                        .background(AirCard)
                        .border(1.dp, AirHairline, RoundedCornerShape(16.dp)),
                ) {
                    val fontFamily = if (monospace) FontFamily.Monospace else FontFamily.Default
                    val fontSize = if (monospace) 12.sp else 13.sp
                    val lineHeight = if (monospace) 18.sp else 20.sp
                    if (wrap) {
                        Box(
                            modifier = Modifier
                                .fillMaxSize()
                                .verticalScroll(rememberScrollState())
                                .padding(14.dp),
                        ) {
                            SelectionContainer {
                                Text(
                                    text = text.ifEmpty { "（文件内容为空）" },
                                    color = AirInk,
                                    fontSize = fontSize,
                                    lineHeight = lineHeight,
                                    fontFamily = fontFamily,
                                )
                            }
                        }
                    } else {
                        Box(
                            modifier = Modifier
                                .fillMaxSize()
                                .horizontalScroll(rememberScrollState())
                                .verticalScroll(rememberScrollState())
                                .padding(14.dp),
                        ) {
                            SelectionContainer {
                                Text(
                                    text = text.ifEmpty { "（文件内容为空）" },
                                    color = AirInk,
                                    fontSize = fontSize,
                                    lineHeight = lineHeight,
                                    fontFamily = fontFamily,
                                    softWrap = false,
                                )
                            }
                        }
                    }
                }
                if (truncated) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        text = "仅预览前段内容，下载可查看完整文件",
                        color = AirSub,
                        fontSize = 11.5.sp,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(Color(0xFFFFFBEB))
                            .border(1.dp, Color(0x33D97706), RoundedCornerShape(10.dp))
                            .padding(horizontal = 10.dp, vertical = 7.dp),
                    )
                }
            }
            notice?.let { message ->
                Box(
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .padding(bottom = 14.dp)
                        .clip(PillShape)
                        .background(Color(0xF2FFFFFF))
                        .border(1.dp, AirHairline, PillShape)
                        .padding(horizontal = 16.dp, vertical = 9.dp),
                ) {
                    Text(
                        text = message,
                        color = AirInk,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }
    }
}

/**
 * 本地传输记录文件预览入口：文本/图片/PDF 直接内置预览，其余展示详情并可调起系统应用。
 */
@Composable
internal fun LocalFilePreviewOverlay(
    item: TransferHistoryItem,
    onDismiss: () -> Unit,
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    val rawPath = item.path?.takeIf { it.isNotBlank() }
    val file = rawPath?.let(::File)
    val exists = file != null && file.exists() && file.isFile
    if (!exists) {
        LightMissingFileDialog(
            name = item.name,
            path = rawPath,
            onClose = onDismiss,
        )
        return
    }
    val targetFile = file ?: return
    val displayName = item.name.ifBlank { targetFile.name }
    when {
        isPreviewableImageFile(displayName) || isPreviewableImageFile(targetFile.name) ->
            LocalImagePreview(targetFile, displayName, item.id, onDismiss, onToast)
        isPreviewableTextFile(displayName) || isPreviewableTextFile(targetFile.name) ->
            LocalTextPreview(targetFile, displayName, onDismiss, onToast)
        isPdfFile(displayName) || isPdfFile(targetFile.name) ->
            PdfPreviewDialog(targetFile, displayName, onDismiss, onToast)
        else -> LocalFileDetail(targetFile, displayName, onDismiss, onToast)
    }
}

@Composable
private fun LightMissingFileDialog(name: String, path: String?, onClose: () -> Unit) {
    LightPreviewScaffold(
        title = "文件预览",
        subtitle = name,
        onClose = onClose,
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(horizontal = 28.dp),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Box(
                modifier = Modifier
                    .size(80.dp)
                    .clip(RoundedCornerShape(24.dp))
                    .background(AirCard),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.InsertDriveFile,
                    contentDescription = null,
                    tint = AirFaint,
                    modifier = Modifier.size(36.dp),
                )
            }
            Spacer(Modifier.height(16.dp))
            Text(
                "原文件已不存在或被移动",
                color = AirInk,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Spacer(Modifier.height(6.dp))
            Text(
                "记录仅保留文件信息，删除记录不会影响其他已保存文件。",
                color = AirSub,
                fontSize = 12.5.sp,
                lineHeight = 19.sp,
                textAlign = TextAlign.Center,
            )
            if (!path.isNullOrBlank()) {
                Spacer(Modifier.height(10.dp))
                Text(
                    path,
                    color = AirFaint,
                    fontSize = 11.sp,
                    lineHeight = 16.sp,
                    textAlign = TextAlign.Center,
                    maxLines = 3,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Spacer(Modifier.height(20.dp))
            LightPillButton(text = "知道了", onClick = onClose, primary = true)
        }
    }
}

@Composable
private fun LocalTextPreview(
    file: File,
    displayName: String,
    onDismiss: () -> Unit,
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    var attempt by remember(file.absolutePath) { mutableIntStateOf(0) }
    val state by produceState<PreviewLoad<Triple<String, Boolean, Long>>>(
        initialValue = PreviewLoad.Loading,
        file.absolutePath,
        attempt,
    ) {
        value = PreviewLoad.Loading
        value = try {
            val loaded = withContext(Dispatchers.IO) { readLocalTextPreview(file) }
            PreviewLoad.Ready(loaded)
        } catch (failure: Throwable) {
            PreviewLoad.Failed("读取文本文件失败：${failure.message ?: "未知错误"}")
        }
    }
    val openWithSystem = {
        val message = CoreHolder.openLocalFile(context, file)
        if (message == null) onDismiss() else onToast(message)
    }
    val openBottomBar: @Composable () -> Unit = {
        PreviewBottomRow {
            LightPillButton(
                text = "用系统应用打开",
                onClick = openWithSystem,
                primary = true,
                leadingIcon = Icons.Filled.OpenInNew,
                modifier = Modifier.weight(1f),
            )
        }
    }
    when (val current = state) {
        PreviewLoad.Loading -> LightPreviewScaffold(
            title = displayName,
            subtitle = "文本预览",
            onClose = onDismiss,
            bottomBar = openBottomBar,
        ) { PreviewLoading("正在读取文本预览…") }
        is PreviewLoad.Failed -> LightPreviewScaffold(
            title = displayName,
            subtitle = "文本预览",
            onClose = onDismiss,
            bottomBar = openBottomBar,
        ) { PreviewError(current.message) { attempt++ } }
        is PreviewLoad.Ready -> {
            val (text, truncated, totalSize) = current.value
            LightTextPreviewOverlay(
                title = displayName,
                subtitle = "文本预览 · ${humanSize(totalSize)}",
                text = text,
                truncated = truncated,
                onClose = onDismiss,
                bottomActions = {
                    LightPillButton(
                        text = "用系统应用打开",
                        onClick = openWithSystem,
                        primary = true,
                        leadingIcon = Icons.Filled.OpenInNew,
                        modifier = Modifier.weight(1f),
                    )
                },
            )
        }
    }
}

@Composable
private fun LocalImagePreview(
    file: File,
    displayName: String,
    itemId: String,
    onDismiss: () -> Unit,
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var attempt by remember(file.absolutePath) { mutableIntStateOf(0) }
    val state by produceState<PreviewLoad<Bitmap>>(
        initialValue = PreviewLoad.Loading,
        file.absolutePath,
        attempt,
    ) {
        value = PreviewLoad.Loading
        var bitmap: Bitmap? = null
        value = try {
            bitmap = withContext(Dispatchers.IO) { decodeImageFileForViewer(file) }
            val decoded = bitmap
            if (decoded != null) PreviewLoad.Ready(decoded) else PreviewLoad.Failed("无法解析图片文件")
        } catch (failure: Throwable) {
            PreviewLoad.Failed("读取图片失败：${failure.message ?: "未知错误"}")
        }
        val owned = bitmap
        awaitDispose {
            owned?.let { if (!it.isRecycled) it.recycle() }
        }
    }
    fun copyLocal(notify: (String) -> Unit) {
        scope.launch {
            val ok = withContext(Dispatchers.IO) {
                runCatchingCancellable {
                    val bytes = file.readBytes()
                    val format = ClipboardBridge.normalizeImageFormat(
                        format = file.extension,
                        fileName = file.name,
                        bytes = bytes,
                    )
                    ClipboardBridge.writeRemoteImage(context, bytes, format) != null
                }.getOrDefault(false)
            }
            notify(if (ok) "已复制到剪贴板" else "复制失败")
        }
    }
    when (val current = state) {
        PreviewLoad.Loading -> LightPreviewScaffold(
            title = displayName,
            subtitle = "图片预览",
            onClose = onDismiss,
        ) { PreviewLoading("正在加载图片…") }
        is PreviewLoad.Failed -> LightPreviewScaffold(
            title = displayName,
            subtitle = "图片预览",
            onClose = onDismiss,
        ) { PreviewError(current.message) { attempt++ } }
        is PreviewLoad.Ready -> {
            val bitmap = current.value
            LightImageViewerOverlay(
                imageKey = "$itemId:${file.absolutePath}",
                bitmap = bitmap,
                title = displayName,
                details = "${bitmap.width} × ${bitmap.height}",
                origin = PreviewOrigin(),
                internalMotion = false,
                onDismiss = onDismiss,
            ) { notify, closeThen ->
                ViewerActionButton(
                    text = "复制",
                    onClick = { copyLocal(notify) },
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
                    text = "用系统应用打开",
                    onClick = {
                        closeThen {
                            val message = CoreHolder.openLocalFile(context, file)
                            if (message != null) onToast(message)
                        }
                    },
                    modifier = Modifier.weight(1f),
                ) {
                    Icon(
                        Icons.Filled.OpenInNew,
                        contentDescription = null,
                        tint = Color.White,
                        modifier = Modifier.size(17.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun LocalFileDetail(
    file: File,
    displayName: String,
    onDismiss: () -> Unit,
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    LightFileDetailPage(
        name = displayName,
        sizeBytes = file.length(),
        modifiedMs = file.lastModified(),
        location = file.absolutePath,
        onClose = onDismiss,
        bottomActions = {
            LightPillButton(
                text = "用系统应用打开",
                onClick = {
                    val message = CoreHolder.openLocalFile(context, file)
                    if (message == null) onDismiss() else onToast(message)
                },
                primary = true,
                leadingIcon = Icons.Filled.OpenInNew,
                modifier = Modifier.weight(1f),
            )
        },
    )
}

@Composable
private fun PdfPreviewDialog(
    file: File,
    displayName: String,
    onDismiss: () -> Unit,
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    var pageCount by remember(file.absolutePath) { mutableStateOf<Int?>(null) }
    var infoError by remember(file.absolutePath) { mutableStateOf<String?>(null) }
    var infoAttempt by remember(file.absolutePath) { mutableIntStateOf(0) }
    var pageIndex by remember(file.absolutePath) { mutableIntStateOf(0) }
    var pageAttempt by remember(file.absolutePath) { mutableIntStateOf(0) }

    LaunchedEffect(file.absolutePath, infoAttempt) {
        infoError = null
        pageCount = null
        runCatching { withContext(Dispatchers.IO) { pdfPageCount(file) } }
            .onSuccess { count ->
                pageCount = count
                if (pageIndex >= count) pageIndex = 0
            }
            .onFailure { infoError = it.message ?: "无法打开 PDF" }
    }

    val pageState by produceState<PreviewLoad<Bitmap>>(
        initialValue = PreviewLoad.Loading,
        file.absolutePath,
        pageCount,
        pageIndex,
        pageAttempt,
    ) {
        val count = pageCount
        if (count == null || count <= 0) return@produceState
        val index = pageIndex.coerceIn(0, count - 1)
        value = PreviewLoad.Loading
        var bitmap: Bitmap? = null
        value = try {
            bitmap = withContext(Dispatchers.IO) { renderPdfPage(file, index) }
            val rendered = bitmap
            if (rendered != null) PreviewLoad.Ready(rendered) else PreviewLoad.Failed("渲染 PDF 页面失败")
        } catch (failure: Throwable) {
            PreviewLoad.Failed("无法预览此 PDF：${failure.message ?: "文件可能已损坏或加密"}")
        }
        val owned = bitmap
        awaitDispose {
            owned?.let { if (!it.isRecycled) it.recycle() }
        }
    }

    val count = pageCount
    val subtitle = when {
        infoError != null -> "PDF 预览"
        count != null && count > 0 -> "第 ${pageIndex.coerceIn(0, count - 1) + 1} / $count 页"
        else -> "PDF 预览"
    }
    LightPreviewScaffold(
        title = displayName,
        subtitle = subtitle,
        onClose = onDismiss,
        bottomBar = {
            Column {
                if (count != null && count > 0) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.Center,
                    ) {
                        LightPillButton(
                            text = "上一页",
                            onClick = { if (pageIndex > 0) pageIndex-- },
                            primary = false,
                            enabled = pageIndex > 0,
                            modifier = Modifier.widthIn(min = 96.dp),
                        )
                        Spacer(Modifier.width(14.dp))
                        Text(
                            "${pageIndex + 1} / $count",
                            color = AirSub,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Spacer(Modifier.width(14.dp))
                        LightPillButton(
                            text = "下一页",
                            onClick = { if (pageIndex < count - 1) pageIndex++ },
                            primary = false,
                            enabled = pageIndex < count - 1,
                            modifier = Modifier.widthIn(min = 96.dp),
                        )
                    }
                    Spacer(Modifier.height(10.dp))
                }
                LightPillButton(
                    text = "用系统应用打开",
                    onClick = {
                        val message = CoreHolder.openLocalFile(context, file)
                        if (message == null) onDismiss() else onToast(message)
                    },
                    primary = true,
                    leadingIcon = Icons.Filled.OpenInNew,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        },
    ) {
        when {
            infoError != null -> PreviewError("无法打开此 PDF：$infoError") { infoAttempt++ }
            count == null -> PreviewLoading("正在打开 PDF…")
            count <= 0 -> PreviewError("此 PDF 没有可预览的页面") { infoAttempt++ }
            else -> when (val current = pageState) {
                PreviewLoad.Loading -> PreviewLoading("正在渲染第 ${pageIndex + 1} 页…")
                is PreviewLoad.Failed -> PreviewError(current.message) { pageAttempt++ }
                is PreviewLoad.Ready -> Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .verticalScroll(rememberScrollState())
                        .padding(horizontal = 16.dp, vertical = 12.dp),
                    contentAlignment = Alignment.TopCenter,
                ) {
                    Image(
                        bitmap = current.value.asImageBitmap(),
                        contentDescription = "PDF 第 ${pageIndex + 1} 页",
                        contentScale = ContentScale.Fit,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(Color.White)
                            .border(1.dp, AirHairline, RoundedCornerShape(10.dp)),
                    )
                }
            }
        }
    }
}

private fun readLocalTextPreview(file: File): Triple<String, Boolean, Long> {
    val total = file.length()
    val limit = TEXT_PREVIEW_LIMIT
    val bytes = file.inputStream().use { input ->
        val buffer = ByteArray(limit + 1)
        var read = 0
        while (read < buffer.size) {
            val n = input.read(buffer, read, buffer.size - read)
            if (n <= 0) break
            read += n
        }
        buffer.copyOf(read)
    }
    val truncated = bytes.size > limit
    val content = if (truncated) bytes.copyOf(limit) else bytes
    return Triple(decodePreviewText(content, truncated), truncated, total)
}

private fun decodePreviewText(bytes: ByteArray, truncated: Boolean): String {
    val data = if (bytes.size >= 3 && bytes[0] == 0xEF.toByte() &&
        bytes[1] == 0xBB.toByte() && bytes[2] == 0xBF.toByte()
    ) {
        bytes.copyOfRange(3, bytes.size)
    } else {
        bytes
    }
    decodeStrictUtf8(data)?.let { return it }
    if (truncated) {
        for (trim in 1..minOf(3, data.size)) {
            decodeStrictUtf8(data.copyOf(data.size - trim))?.let { return it }
        }
    }
    return runCatching {
        val decoder = Charset.forName("GBK").newDecoder()
            .onMalformedInput(CodingErrorAction.REPLACE)
            .onUnmappableCharacter(CodingErrorAction.REPLACE)
        decoder.decode(ByteBuffer.wrap(data)).toString()
    }.getOrElse { String(data, Charsets.UTF_8) }
}

private fun decodeStrictUtf8(bytes: ByteArray): String? = runCatching {
    val decoder = Charsets.UTF_8.newDecoder()
        .onMalformedInput(CodingErrorAction.REPORT)
        .onUnmappableCharacter(CodingErrorAction.REPORT)
    decoder.decode(ByteBuffer.wrap(bytes)).toString()
}.getOrNull()

private fun pdfPageCount(file: File): Int {
    ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY).use { descriptor ->
        val renderer = PdfRenderer(descriptor)
        try {
            return renderer.pageCount
        } finally {
            renderer.close()
        }
    }
}

private fun renderPdfPage(file: File, index: Int): Bitmap? {
    ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY).use { descriptor ->
        val renderer = PdfRenderer(descriptor)
        try {
            if (index < 0 || index >= renderer.pageCount) return null
            val page = renderer.openPage(index)
            try {
                val pageW = page.width.coerceAtLeast(1)
                val pageH = page.height.coerceAtLeast(1)
                val scale = (1600f / maxOf(pageW, pageH)).coerceIn(0.4f, 4f)
                val targetW = (pageW * scale).roundToInt().coerceIn(1, 4096)
                val targetH = (pageH * scale).roundToInt().coerceIn(1, 4096)
                val bitmap = Bitmap.createBitmap(targetW, targetH, Bitmap.Config.ARGB_8888)
                bitmap.eraseColor(android.graphics.Color.WHITE)
                val matrix = Matrix().apply { setScale(scale, scale) }
                page.render(bitmap, null, matrix, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                return bitmap
            } finally {
                page.close()
            }
        } finally {
            renderer.close()
        }
    }
}
