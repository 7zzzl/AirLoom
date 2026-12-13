package com.airloom.app.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Base64
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.GridView
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.InsertDriveFile
import androidx.compose.material.icons.filled.List
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Upload
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.airloom.app.data.AppSettings
import com.airloom.app.data.FeedItem
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.NearbyLink
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirBlueBadge
import com.airloom.app.ui.theme.AirBlueSoft
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirCardTint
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
import com.airloom.app.ui.theme.CardShape
import com.airloom.app.ui.theme.Gutter
import com.airloom.app.ui.theme.HeroShape
import com.airloom.app.ui.theme.PillShape
import com.airloom.app.ui.theme.airCard
import com.airloom.app.util.humanSize
import com.airloom.app.util.runCatchingCancellable
import kotlinx.coroutines.Dispatchers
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
@Composable
fun HomeScreen(
    status: FfiStatus?,
    feed: List<FeedItem>,
    transfers: List<FfiTransfer>,
    contentPadding: PaddingValues,
    onOpenSettings: () -> Unit,
    onPair: () -> Unit,
    onReconnect: () -> Unit,
    onToast: (String) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var filter by remember { mutableStateOf("全部") }
    var pendingConfirm by remember { mutableStateOf<(() -> Unit)?>(null) }
    var pendingDelete by remember { mutableStateOf<FeedItem?>(null) }

    val shown = when (filter) {
        "剪贴板" -> feed.filter { it.kind == "clipboard" || it.kind == "file" }
        "通知" -> feed.filter { it.kind == "notification" }
        else -> feed
    }

    Box(Modifier.fillMaxSize()) {
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(contentPadding),
            contentPadding = PaddingValues(start = Gutter, end = Gutter, top = 14.dp, bottom = 120.dp),
            verticalArrangement = Arrangement.spacedBy(CardGap),
        ) {
            item { TopIsland(status, onPair, onReconnect, onOpenSettings) }
            item {
                FileHeroCard(
                    status = status,
                    onToast = onToast,
                    confirmLarge = { action -> pendingConfirm = action },
                )
            }
            item { FilterSegments(filter, onFilter = { filter = it }) }
            if (shown.isEmpty()) {
                item { EmptyFeed(categoryEmpty = feed.isNotEmpty()) }
            } else {
                items(shown, key = { it.id }) { item ->
                    FeedCard(
                        item = item,
                        onToast = onToast,
                        onRequestDelete = { pendingDelete = it },
                    )
                }
            }
        }

        if (transfers.isNotEmpty()) {
            TransferPill(
                transfers = transfers,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(
                        start = Gutter,
                        end = Gutter,
                        bottom = contentPadding.calculateBottomPadding() + 14.dp,
                    ),
                onAction = { id, action ->
                    scope.launch { runCatchingCancellable { CoreHolder.controlTransfer(id, action) } }
                },
            )
        }
    }

    pendingConfirm?.let { action ->
        AlertDialog(
            onDismissRequest = { pendingConfirm = null },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text("使用移动数据继续？", color = AirInk, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = { Text("当前处于移动数据网络，继续将消耗流量。", color = AirSub, fontSize = 13.sp) },
            confirmButton = {
                Button(
                    onClick = {
                        pendingConfirm = null
                        action()
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = AirCharcoal),
                ) { Text("继续") }
            },
            dismissButton = { TextButton(onClick = { pendingConfirm = null }) { Text("取消", color = AirSub) } },
        )
    }

    pendingDelete?.let { item ->
        AlertDialog(
            onDismissRequest = { pendingDelete = null },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text("删除这条记录？", color = AirInk, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
            text = {
                Text(
                    "只会从手机的活动流中移除，不会影响电脑上的文件。",
                    color = AirSub,
                    fontSize = 13.sp,
                )
            },
            confirmButton = {
                Button(
                    onClick = {
                        pendingDelete = null
                        CoreHolder.removeFeed(item.id)
                        onToast("已删除")
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = AirDanger),
                ) { Text("删除") }
            },
            dismissButton = { TextButton(onClick = { pendingDelete = null }) { Text("取消", color = AirSub) } },
        )
    }
}

// -- Top floating island -------------------------------------------------------------

@Composable
private fun TopIsland(
    status: FfiStatus?,
    onPair: () -> Unit,
    onReconnect: () -> Unit,
    onOpenSettings: () -> Unit,
) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        StatusCapsule(
            status = status,
            onPair = onPair,
            onReconnect = onReconnect,
            modifier = Modifier.weight(1f),
        )
        Spacer(Modifier.width(10.dp))
        Box(
            modifier = Modifier
                .size(44.dp)
                .airCard(shape = CircleShape, elevation = 6.dp)
                .clickable(onClick = onOpenSettings),
            contentAlignment = Alignment.Center,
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
    onPair: () -> Unit,
    onReconnect: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val peer = status?.peer
    val paired = (status?.trustedPeers ?: 0u) > 0u
    val online = peer?.online == true
    val name = when {
        online -> peer?.deviceName.orEmpty().ifBlank { "已连接的电脑" }
        paired -> peer?.deviceName.orEmpty().ifBlank { "已配对的电脑" }
        else -> "未配对"
    }
    val channel = peer?.channelLabel?.takeIf { it.isNotBlank() }
        ?: if (online) "局域网" else null

    Row(
        modifier = modifier
            .height(44.dp)
            .airCard(shape = PillShape, elevation = 6.dp)
            .clickable(enabled = !online) {
                if (paired) onReconnect() else onPair()
            }
            .padding(start = 14.dp, end = if (paired) 14.dp else 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        StateDot(online = online, paired = paired)
        Spacer(Modifier.width(10.dp))
        Text(
            text = name,
            color = when {
                online -> AirInk
                paired -> AirSub
                else -> AirInk
            },
            fontSize = 14.sp,
            fontWeight = if (online) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
        )
        if (online && channel != null) {
            Spacer(Modifier.width(8.dp))
            Box(
                Modifier
                    .clip(PillShape)
                    .background(AirBlueSoft)
                    .padding(horizontal = 8.dp, vertical = 3.dp),
            ) {
                Text(channel, color = AirBlue, fontSize = 10.5.sp, fontWeight = FontWeight.Medium)
            }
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
private fun StateDot(online: Boolean, paired: Boolean) {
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
private fun FilterSegments(filter: String, onFilter: (String) -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .airCard(shape = PillShape, elevation = 5.dp, color = Color(0xE6FFFFFF))
            .padding(4.dp),
    ) {
        listOf("全部", "剪贴板", "通知").forEach { name ->
            val selected = filter == name
            Box(
                Modifier
                    .weight(1f)
                    .then(
                        if (selected) {
                            Modifier.airCard(shape = PillShape, elevation = 3.dp)
                        } else {
                            Modifier.clip(PillShape)
                        },
                    )
                    .clickable { onFilter(name) }
                    .height(36.dp),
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

// -- Feed cards ----------------------------------------------------------------------

@Composable
private fun FeedCard(
    item: FeedItem,
    onToast: (String) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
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
        item.kind == "notification" -> NotificationFeedCard(item, onToast, onRequestDelete)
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
) {
    val context = LocalContext.current
    var menu by remember(item.id) { mutableStateOf(false) }
    var detail by remember(item.id) { mutableStateOf(false) }
    val label = item.appName?.takeIf { it.isNotBlank() } ?: cleanNotificationTitle(item.title)
    val title = cleanNotificationTitle(item.title)
    val (badgeBg, badgeFg) = appTint(label + " " + item.text.orEmpty())

    fun copyBody() {
        val body = item.text.orEmpty()
        if (body.isNotBlank()) {
            copyText(context, body)
            onToast("已复制通知内容")
        }
    }

    Box(
        Modifier
            .fillMaxWidth()
            .airCard()
            .combinedClickable(onClick = { detail = true }, onLongClick = { menu = true })
            .padding(14.dp),
    ) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
            AppIcon(item, fallbackBg = badgeBg, fallbackFg = badgeFg, fallbackSize = 42)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.Top) {
                    Text(
                        label,
                        color = AirInk,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Spacer(Modifier.width(4.dp))
                    MenuAnchor(expanded = menu, onToggle = { menu = it }) {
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
                Text(
                    "${sourceLabel(item)} · ${timeLabel(item.ts)}",
                    color = AirFaint,
                    fontSize = 10.sp,
                    modifier = Modifier.padding(top = 7.dp),
                )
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
    val bitmap = remember(item.icon) {
        runCatching {
            val raw = item.icon?.substringAfter("base64,", "")?.takeIf { it.isNotBlank() } ?: return@runCatching null
            val bytes = Base64.decode(raw, Base64.NO_WRAP)
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
        }.getOrNull()
    }
    if (bitmap != null) {
        Image(
            bitmap,
            contentDescription = null,
            contentScale = ContentScale.Crop,
            modifier = Modifier
                .size(fallbackSize.dp)
                .clip(RoundedCornerShape(13.dp)),
        )
    } else {
        Box(
            Modifier
                .size(fallbackSize.dp)
                .clip(RoundedCornerShape(13.dp))
                .background(fallbackBg),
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
                    copyText(context, item.text.orEmpty())
                    onToast("通知内容已复制")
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

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun TextFeedCard(
    item: FeedItem,
    onToast: (String) -> Unit,
    onRequestDelete: (FeedItem) -> Unit,
) {
    val context = LocalContext.current
    var menu by remember(item.id) { mutableStateOf(false) }
    val raw = item.text.orEmpty()
    val code = extractCode(raw)
    val link = if (code == null) singleUrl(raw) else null
    val plain = code == null && link == null

    fun copyAll() {
        if (raw.isNotBlank()) {
            copyText(context, raw)
            onToast("已复制")
        } else {
            onToast("没有可复制的内容")
        }
    }

    Column(
        Modifier
            .fillMaxWidth()
            .airCard()
            .combinedClickable(onClick = { copyAll() }, onLongClick = { menu = true })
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
                    copyLabel = if (raw.isBlank()) null else "复制文本",
                    onCopy = { copyAll() },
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
                                copyText(context, code)
                                onToast("验证码已复制")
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
                        Text(
                            raw,
                            color = AirInk,
                            fontSize = 13.sp,
                            lineHeight = 20.sp,
                            maxLines = 3,
                            overflow = TextOverflow.Ellipsis,
                        )
                        if (raw.length > 78) {
                            Box(
                                Modifier
                                    .align(Alignment.BottomStart)
                                    .fillMaxWidth()
                                    .height(16.dp)
                                    .background(
                                        Brush.verticalGradient(
                                            listOf(Color.Transparent, AirCard),
                                        ),
                                    ),
                            )
                        }
                    }
                }
            }
        }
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
    var menu by remember(item.id) { mutableStateOf(false) }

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
                .combinedClickable(onClick = { copyOriginal() }, onLongClick = { menu = true }),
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
                Text(
                    if (preview.width > 0 && preview.height > 0) {
                        "${preview.width} × ${preview.height}"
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
                        copyLabel = "复制原图",
                        onCopy = { copyOriginal() },
                        onDelete = { onRequestDelete(item) },
                    )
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

@Composable
private fun FileHeroCard(
    status: FfiStatus?,
    onToast: (String) -> Unit,
    confirmLarge: ((() -> Unit)?) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var expanded by remember { mutableStateOf(false) }
    val uploadLauncher = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        uri ?: return@rememberLauncherForActivityResult
        if (status?.peer?.online != true) {
            onToast("等待电脑上线")
            return@rememberLauncherForActivityResult
        }
        scope.launch {
            runCatchingCancellable {
                val name = displayName(context, uri) ?: "upload-${System.currentTimeMillis()}"
                val dir = File(context.cacheDir, "share").apply { mkdirs() }
                val target = File(dir, name.replace('/', '_'))
                context.contentResolver.openInputStream(uri)?.use { input ->
                    target.outputStream().use { input.copyTo(it) }
                }
                CoreHolder.upload("share", target.name)
                onToast("已发送 $name")
            }.onFailure { onToast(CoreHolder.exceptionMessage(it)) }
        }
    }

    Column(
        Modifier
            .fillMaxWidth()
            .airCard(shape = HeroShape, elevation = 9.dp, color = Color.Transparent)
            .background(
                Brush.linearGradient(listOf(AirCard, AirCardTint)),
                HeroShape,
            ),
    ) {
        Row(
            Modifier
                .fillMaxWidth()
                .clickable {
                    expanded = !expanded
                    if (expanded) NearbyLink.prepareHighSpeed()
                }
                .padding(15.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                Modifier
                    .size(44.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(AirBlueBadge)
                    .border(1.dp, Color(0x142563EB), RoundedCornerShape(14.dp)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.Folder,
                    contentDescription = null,
                    tint = AirBlue,
                    modifier = Modifier.size(22.dp),
                )
            }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    "文件浏览与传输",
                    color = AirInk,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    if (expanded) "点击收起" else "在电脑与手机之间收发文件",
                    color = AirSub,
                    fontSize = 11.5.sp,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
            Box(
                Modifier
                    .size(38.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(AirCard)
                    .border(1.dp, AirHairline, RoundedCornerShape(12.dp))
                    .clickable {
                        if (!expanded) {
                            expanded = true
                            NearbyLink.prepareHighSpeed()
                        }
                        uploadLauncher.launch(arrayOf("*/*"))
                    },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.Upload,
                    contentDescription = "上传文件",
                    tint = AirBlue,
                    modifier = Modifier.size(18.dp),
                )
            }
            Spacer(Modifier.width(8.dp))
            Icon(
                Icons.Filled.ArrowBack,
                contentDescription = if (expanded) "收起" else "展开",
                tint = AirFaint,
                modifier = Modifier
                    .size(17.dp)
                    .rotate(if (expanded) -90f else 180f),
            )
        }
        if (expanded) {
            Box(
                Modifier
                    .fillMaxWidth()
                    .height(1.dp)
                    .padding(horizontal = 15.dp)
                    .background(Color(0x0D0F172A)),
            )
            FileBrowser(
                modifier = Modifier.fillMaxWidth(),
                onToast = onToast,
                onPickUpload = { uploadLauncher.launch(arrayOf("*/*")) },
                confirmLarge = confirmLarge,
            )
        }
    }
}

@Composable
private fun FileBrowser(
    modifier: Modifier = Modifier,
    onToast: (String) -> Unit,
    onPickUpload: () -> Unit,
    confirmLarge: ((() -> Unit)?) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var roots by remember { mutableStateOf<List<FfiRemoteRoot>>(emptyList()) }
    var rootId by remember { mutableStateOf("download") }
    var path by remember { mutableStateOf<List<String>>(emptyList()) }
    var entries by remember { mutableStateOf<List<FfiEntry>>(emptyList()) }
    var loading by remember { mutableStateOf(false) }
    var grid by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var pendingDelete by remember { mutableStateOf<FfiEntry?>(null) }

    LaunchedEffect(Unit) {
        if (roots.isEmpty()) {
            runCatchingCancellable { CoreHolder.remoteRoots() }
                .onSuccess {
                    roots = it
                    if (it.isNotEmpty()) rootId = it.first().id
                }
                .onFailure { error = CoreHolder.exceptionMessage(it) }
        }
    }
    LaunchedEffect(rootId, path) {
        loading = true
        error = null
        runCatchingCancellable { CoreHolder.listDir(rootId, path.joinToString("/")) }
            .onSuccess { list ->
                entries = list.sortedWith(compareByDescending<FfiEntry> { it.isDir }.thenBy { it.name.lowercase() })
            }
            .onFailure { error = CoreHolder.exceptionMessage(it) }
        loading = false
    }

    fun download(entry: FfiEntry) {
        val action = {
            scope.launch {
                runCatchingCancellable {
                    val saved = CoreHolder.download(rootId, (path + entry.name).joinToString("/"), entry.name)
                    onToast("已保存: $saved")
                    FeedAdd.saved(entry.name, saved)
                }.onFailure { onToast(CoreHolder.exceptionMessage(it)) }
            }
        }
        val large = entry.size > (50L * 1024 * 1024).toULong()
        if (large && isMobileData(context) && AppSettings.get(context).confirmMobileData) {
            confirmLarge { action() }
        } else {
            action()
        }
    }
    fun copyImage(entry: FfiEntry) {
        scope.launch {
            runCatchingCancellable {
                val saved = CoreHolder.download(rootId, (path + entry.name).joinToString("/"), entry.name)
                val bytes = File(saved).readBytes()
                ClipboardBridge.writeRemoteImage(context, bytes)
                onToast("原图已复制到剪贴板")
            }.onFailure { onToast(CoreHolder.exceptionMessage(it)) }
        }
    }
    fun delete(entry: FfiEntry) {
        scope.launch {
            runCatchingCancellable {
                CoreHolder.deleteRemote(rootId, (path + entry.name).joinToString("/"))
                entries = entries.filterNot { it.name == entry.name }
                onToast("已删除 ${entry.name}")
            }.onFailure { onToast(CoreHolder.exceptionMessage(it)) }
        }
    }

    Column(modifier) {
        if (roots.size > 1) {
            LazyRow(
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 15.dp, vertical = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(roots, key = { it.id }) { root ->
                    val selected = root.id == rootId
                    Box(
                        Modifier
                            .clip(PillShape)
                            .then(
                                if (selected) Modifier.background(AirCharcoal)
                                else Modifier.background(Color(0xFFF1F5F9)),
                            )
                            .clickable {
                                rootId = root.id
                                path = emptyList()
                            }
                            .padding(horizontal = 12.dp, vertical = 6.dp),
                    ) {
                        Text(
                            root.label,
                            color = if (selected) Color.White else AirSub,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                }
            }
        }
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 6.dp, end = 6.dp, top = 2.dp, bottom = 2.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                Modifier
                    .size(36.dp)
                    .clip(CircleShape)
                    .clickable {
                        if (path.isEmpty()) {
                            val idx = roots.indexOfFirst { it.id == rootId }
                            if (idx > 0) rootId = roots[idx - 1].id
                        } else {
                            path = path.dropLast(1)
                        }
                    },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.ArrowBack,
                    contentDescription = "返回",
                    tint = AirSub,
                    modifier = Modifier.size(17.dp),
                )
            }
            LazyRow(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                item {
                    Text(
                        roots.firstOrNull { it.id == rootId }?.label ?: rootId,
                        color = AirInk,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clickable { path = emptyList() }
                            .padding(vertical = 4.dp),
                    )
                }
                items(path) { segment ->
                    Text(" / ", color = AirFaint, fontSize = 12.sp, modifier = Modifier.padding(vertical = 4.dp))
                    Text(
                        segment,
                        color = AirSub,
                        fontSize = 12.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(vertical = 4.dp),
                    )
                }
            }
            Box(
                Modifier
                    .size(36.dp)
                    .clip(CircleShape)
                    .clickable { grid = !grid },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    if (grid) Icons.Filled.List else Icons.Filled.GridView,
                    contentDescription = "切换视图",
                    tint = AirSub,
                    modifier = Modifier.size(17.dp),
                )
            }
            Box(
                Modifier
                    .size(36.dp)
                    .clip(CircleShape)
                    .clickable(onClick = onPickUpload),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.Upload,
                    contentDescription = "上传",
                    tint = AirSub,
                    modifier = Modifier.size(17.dp),
                )
            }
        }
        when {
            loading -> Box(
                Modifier
                    .fillMaxWidth()
                    .height(90.dp),
                contentAlignment = Alignment.Center,
            ) {
                CircularProgressIndicator(Modifier.size(22.dp), strokeWidth = 2.dp, color = AirSub)
            }

            error != null -> Box(
                Modifier
                    .fillMaxWidth()
                    .height(80.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(error ?: "", color = AirSub, fontSize = 12.sp)
            }

            entries.isEmpty() -> Box(
                Modifier
                    .fillMaxWidth()
                    .height(80.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text("空目录", color = AirFaint, fontSize = 12.sp)
            }

            grid -> LazyVerticalGrid(
                columns = GridCells.Fixed(3),
                modifier = Modifier
                    .fillMaxWidth()
                    .height(300.dp),
                contentPadding = PaddingValues(start = 10.dp, end = 10.dp, bottom = 10.dp),
            ) {
                items(entries, key = { it.name }) { entry ->
                    GridEntry(
                        entry = entry,
                        rootId = rootId,
                        rel = (path + entry.name).joinToString("/"),
                        onClick = {
                            if (entry.isDir) path = path + entry.name else download(entry)
                        },
                        onCopy = { copyImage(entry) },
                        onDelete = { pendingDelete = entry },
                    )
                }
            }

            else -> LazyColumn(
                Modifier
                    .fillMaxWidth()
                    .height(300.dp),
                contentPadding = PaddingValues(bottom = 8.dp),
            ) {
                items(entries, key = { it.name }) { entry ->
                    ListEntry(
                        entry = entry,
                        rootId = rootId,
                        rel = (path + entry.name).joinToString("/"),
                        onClick = {
                            if (entry.isDir) path = path + entry.name else download(entry)
                        },
                        onCopy = { copyImage(entry) },
                        onDelete = { pendingDelete = entry },
                    )
                }
            }
        }
    }

    pendingDelete?.let { entry ->
        AlertDialog(
            onDismissRequest = { pendingDelete = null },
            shape = RoundedCornerShape(20.dp),
            containerColor = AirCard,
            title = { Text("删除 ${entry.name}？", color = AirInk, fontSize = 15.sp, fontWeight = FontWeight.SemiBold) },
            text = { Text("将从电脑端移除该文件。", color = AirSub, fontSize = 13.sp) },
            confirmButton = {
                Button(
                    onClick = {
                        pendingDelete = null
                        delete(entry)
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = AirDanger),
                ) { Text("删除") }
            },
            dismissButton = { TextButton(onClick = { pendingDelete = null }) { Text("取消", color = AirSub) } },
        )
    }
}

private object FeedAdd {
    fun saved(name: String, path: String) {
        CoreHolder.addFeed(FeedItem(kind = "file", title = "已下载 $name", text = path, path = path, source = "desktop"))
    }
}

@Composable
private fun ListEntry(
    entry: FfiEntry,
    rootId: String,
    rel: String,
    onClick: () -> Unit,
    onCopy: () -> Unit,
    onDelete: () -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (entry.isImage) {
            Thumbnail(rootId, rel)
        } else {
            Box(
                Modifier
                    .size(40.dp)
                    .clip(RoundedCornerShape(11.dp))
                    .background(Color(0xFFF4F7FB)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    if (entry.isDir) Icons.Filled.Folder else Icons.Filled.InsertDriveFile,
                    contentDescription = null,
                    tint = if (entry.isDir) AirSub else AirFaint,
                    modifier = Modifier.size(19.dp),
                )
            }
        }
        Spacer(Modifier.width(11.dp))
        Column(Modifier.weight(1f)) {
            Text(entry.name, color = AirInk, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (!entry.isDir) {
                Text(humanSize(entry.size.toLong()), color = AirFaint, fontSize = 10.5.sp)
            }
        }
        if (entry.isImage) {
            Box(
                Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .clickable(onClick = onCopy),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.ContentCopy,
                    contentDescription = "复制原图",
                    tint = AirSub,
                    modifier = Modifier.size(15.dp),
                )
            }
        }
        Box {
            Box(
                Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .clickable { menu = true },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.MoreVert,
                    contentDescription = "更多",
                    tint = AirFaint,
                    modifier = Modifier.size(15.dp),
                )
            }
            DropdownMenu(
                expanded = menu,
                onDismissRequest = { menu = false },
                shape = RoundedCornerShape(14.dp),
                containerColor = AirCard,
            ) {
                DropdownMenuItem(
                    text = { Text("下载", fontSize = 13.sp, color = AirInk) },
                    onClick = { menu = false; onClick() },
                )
                if (entry.isImage) {
                    DropdownMenuItem(
                        text = { Text("复制原图", fontSize = 13.sp, color = AirInk) },
                        onClick = { menu = false; onCopy() },
                    )
                }
                DropdownMenuItem(
                    text = { Text("删除", fontSize = 13.sp, color = AirDanger) },
                    onClick = { menu = false; onDelete() },
                )
            }
        }
    }
}

@Composable
private fun GridEntry(
    entry: FfiEntry,
    rootId: String,
    rel: String,
    onClick: () -> Unit,
    onCopy: () -> Unit,
    onDelete: () -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    Column(
        modifier = Modifier
            .padding(4.dp)
            .clip(RoundedCornerShape(12.dp))
            .background(Color(0x66FFFFFF))
            .clickable(onClick = onClick)
            .padding(4.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            Modifier
                .fillMaxWidth()
                .height(84.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(Color(0xFFF4F7FB)),
            contentAlignment = Alignment.Center,
        ) {
            when {
                entry.isDir -> Icon(
                    Icons.Filled.Folder,
                    contentDescription = null,
                    tint = AirSub,
                    modifier = Modifier.size(28.dp),
                )

                entry.isImage -> Thumbnail(rootId, rel, Modifier.fillMaxSize())
                else -> Icon(
                    Icons.Filled.InsertDriveFile,
                    contentDescription = null,
                    tint = AirFaint,
                    modifier = Modifier.size(28.dp),
                )
            }
        }
        Text(
            entry.name,
            color = AirInk,
            fontSize = 11.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(top = 4.dp),
        )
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
                    text = { Text("下载", fontSize = 13.sp, color = AirInk) },
                    onClick = { menu = false; onClick() },
                )
                if (entry.isImage) {
                    DropdownMenuItem(
                        text = { Text("复制原图", fontSize = 13.sp, color = AirInk) },
                        onClick = { menu = false; onCopy() },
                    )
                }
                DropdownMenuItem(
                    text = { Text("删除", fontSize = 13.sp, color = AirDanger) },
                    onClick = { menu = false; onDelete() },
                )
            }
        }
    }
}

@Composable
private fun Thumbnail(rootId: String, rel: String, modifier: Modifier = Modifier.size(40.dp)) {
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
            modifier = modifier.clip(RoundedCornerShape(10.dp)),
        )
    } else {
        Box(
            modifier
                .clip(RoundedCornerShape(10.dp))
                .background(Color(0xFFF4F7FB)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(Icons.Filled.Image, contentDescription = null, tint = AirFaint, modifier = Modifier.size(17.dp))
        }
    }
}

/** Tiny in-memory thumbnail cache keyed by root/relative path. */
private object ThumbCache {
    private val map = mutableMapOf<String, Bitmap>()

    suspend fun thumbnail(rootId: String, rel: String): Bitmap? {
        val key = "$rootId/$rel"
        map[key]?.let { return it }
        return runCatchingCancellable {
            val bytes = CoreHolder.thumbnail(rootId, rel)
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.also { map[key] = it }
        }.getOrNull()
    }
}

// -- Transfer pill -------------------------------------------------------------------

@Composable
private fun TransferPill(
    transfers: List<FfiTransfer>,
    modifier: Modifier = Modifier,
    onAction: (String, FfiTransferAction) -> Unit,
) {
    Column(
        modifier = modifier
            .fillMaxWidth()
            .airCard(shape = RoundedCornerShape(20.dp), elevation = 12.dp)
            .padding(horizontal = 14.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        transfers.forEach { t ->
            val progress = if (t.total > 0uL) {
                (t.transferred.toFloat() / t.total.toFloat()).coerceIn(0f, 1f)
            } else {
                0f
            }
            val paused = t.state.contains("pause", ignoreCase = true)
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(
                    Modifier
                        .size(34.dp)
                        .clip(CircleShape)
                        .background(AirBlueSoft),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        if (t.direction == "send") Icons.Filled.Upload else Icons.Filled.Download,
                        contentDescription = null,
                        tint = AirBlue,
                        modifier = Modifier.size(16.dp),
                    )
                }
                Spacer(Modifier.width(10.dp))
                Column(Modifier.weight(1f)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            t.name,
                            color = AirInk,
                            fontSize = 12.5.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Spacer(Modifier.width(8.dp))
                        Text(
                            "${(progress * 100).toInt()}%",
                            color = AirBlue,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                    Spacer(Modifier.height(6.dp))
                    LinearProgressIndicator(
                        progress = { progress },
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(4.dp),
                        color = AirBlue,
                        trackColor = AirTrack,
                        strokeCap = StrokeCap.Round,
                    )
                    Spacer(Modifier.height(4.dp))
                    Text(
                        (if (t.direction == "send") "发送中" else "接收中") +
                            " · ${humanSize(t.transferred.toLong())} / ${humanSize(t.total.toLong())}",
                        color = AirFaint,
                        fontSize = 10.sp,
                    )
                }
                Spacer(Modifier.width(6.dp))
                Box(
                    Modifier
                        .size(34.dp)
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
                        .size(34.dp)
                        .clip(CircleShape)
                        .background(Color(0xFFF4F7FB))
                        .clickable { onAction(t.transferId, FfiTransferAction.CANCEL) },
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

private data class PreviewImage(val bitmap: Bitmap, val width: Int, val height: Int)

private val ImageExtensions = setOf("png", "jpg", "jpeg", "webp", "gif", "bmp", "heic", "heif")

private fun isImagePath(path: String): Boolean =
    path.substringAfterLast('.', "").lowercase(Locale.getDefault()) in ImageExtensions

private fun sampleSize(width: Int, height: Int, target: Int): Int {
    var sample = 1
    var w = width
    var h = height
    while (w / 2 >= target || h / 2 >= target) {
        w /= 2
        h /= 2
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

@Composable
private fun rememberPreviewImage(item: FeedItem): PreviewImage? {
    val state = produceState<PreviewImage?>(initialValue = null, item.id, item.preview, item.path) {
        val loaded = withContext(Dispatchers.IO) {
            when {
                !item.preview.isNullOrBlank() -> decodeDataUrlPreview(item.preview)
                item.path != null && isImagePath(item.path) && File(item.path).exists() ->
                    decodeFilePreview(item.path)
                else -> null
            }
        }
        value = loaded
    }
    return state.value
}

@Composable
private fun rememberNotificationImage(id: String, index: Int, url: String): PreviewImage? {
    val state = produceState<PreviewImage?>(initialValue = null, id, index, url) {
        value = withContext(Dispatchers.IO) { decodeDataUrlPreview(url) }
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
        if (path != null && File(path).exists()) {
            val bytes = File(path).readBytes()
            val format = normalizeImageFormat(path.substringAfterLast('.', "png"))
            ClipboardBridge.writeRemoteImage(context, bytes, format) != null
        } else {
            val bitmap = preview?.bitmap ?: return@runCatchingCancellable false
            val out = ByteArrayOutputStream()
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
            ClipboardBridge.writeRemoteImage(context, out.toByteArray(), "png") != null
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

private fun displayName(context: Context, uri: Uri): String? = runCatchingCancellable {
    context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
        if (c.moveToFirst()) c.getString(0) else null
    }
}.getOrNull()

private fun copyText(context: Context, text: String) {
    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    cm.setPrimaryClip(ClipData.newPlainText("AirLoom", text))
}

private fun openLocal(context: Context, path: String): Intent? = runCatchingCancellable {
    val file = File(path)
    val uri = androidx.core.content.FileProvider.getUriForFile(context, context.packageName + ".files", file)
    Intent(Intent.ACTION_VIEW).apply {
        setDataAndType(uri, context.contentResolver.getType(uri) ?: "*/*")
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
    }
}.getOrNull()

private fun isMobileData(context: Context): Boolean = runCatchingCancellable {
    val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
    caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) && !caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
}.getOrDefault(false)
