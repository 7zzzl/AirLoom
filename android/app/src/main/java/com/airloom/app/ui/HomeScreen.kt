package com.airloom.app.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.provider.OpenableColumns
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowBack
import androidx.compose.material.icons.filled.Check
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
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Divider
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import com.airloom.app.data.AppSettings
import com.airloom.app.data.FeedItem
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.util.humanSize
import kotlinx.coroutines.launch
import uniffi.airloom_core.FfiEntry
import uniffi.airloom_core.FfiRemoteRoot
import uniffi.airloom_core.FfiStatus
import uniffi.airloom_core.FfiTransfer
import uniffi.airloom_core.FfiTransferAction
import java.io.File

private val Ink = Color(0xFF111827)
private val Muted = Color(0xFF6B7280)
private val Faint = Color(0xFF9CA3AF)
private val Line = Color(0xFFE5E7EB)
private val Green = Color(0xFF16A34A)
private val Blue = Color(0xFF2563EB)
private val BlueSoft = Color(0xFFEFF6FF)

/** Home: top status bar, file card, activity feed, floating transfer bar. */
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
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var filter by remember { mutableStateOf("全部") }
    var pendingConfirm by remember { mutableStateOf<(() -> Unit)?>(null) }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(contentPadding)
            .padding(horizontal = 14.dp),
    ) {
        Spacer(Modifier.height(8.dp))
        Row(verticalAlignment = Alignment.CenterVertically) {
            TopStatusBar(
                status = status,
                onPair = onPair,
                onReconnect = onReconnect,
                modifier = Modifier.weight(1f),
            )
            Spacer(Modifier.width(6.dp))
            IconButton(onClick = onOpenSettings) {
                Icon(Icons.Filled.Settings, contentDescription = "设置", tint = Ink)
            }
        }
        Spacer(Modifier.height(10.dp))
        FileCard(
            status = status,
            onToast = onToast,
            confirmLarge = { action -> pendingConfirm = action },
        )
        Spacer(Modifier.height(12.dp))
        FilterRow(filter = filter, onFilter = { filter = it })
        Spacer(Modifier.height(6.dp))
        val shown = when (filter) {
            "剪贴板" -> feed.filter { it.kind == "clipboard" }
            "通知" -> feed.filter { it.kind == "notification" }
            else -> feed
        }
        if (shown.isEmpty()) {
            Box(Modifier.fillMaxWidth().weight(1f), contentAlignment = Alignment.TopCenter) {
                Text(
                    if (feed.isEmpty()) "暂无同步记录" else "该分类暂无记录",
                    color = Faint,
                    fontSize = 13.sp,
                    modifier = Modifier.padding(top = 36.dp),
                )
            }
        } else {
            LazyColumn(Modifier.fillMaxWidth().weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                items(shown, key = { it.id }) { item ->
                    FeedRow(
                        item = item,
                        onClick = {
                            when {
                                item.path != null -> openLocal(context, item.path)?.let { intent ->
                                    runCatching { context.startActivity(intent) }
                                } ?: onToast("无法打开文件")
                                !item.text.isNullOrBlank() -> {
                                    copyText(context, item.text)
                                    onToast("已复制")
                                }
                                else -> Unit
                            }
                        },
                    )
                }
            }
        }
        if (transfers.isNotEmpty()) {
            Spacer(Modifier.height(6.dp))
            TransferBar(transfers) { id, action ->
                scope.launch { runCatching { CoreHolder.controlTransfer(id, action) } }
            }
            Spacer(Modifier.height(4.dp))
        }
    }

    pendingConfirm?.let { action ->
        AlertDialog(
            onDismissRequest = { pendingConfirm = null },
            title = { Text("使用移动数据继续？") },
            text = { Text("当前处于移动数据网络，继续将消耗流量。") },
            confirmButton = {
                Button(onClick = {
                    pendingConfirm = null
                    action()
                }) { Text("继续") }
            },
            dismissButton = { TextButton(onClick = { pendingConfirm = null }) { Text("取消") } },
        )
    }
}

@Composable
private fun TopStatusBar(status: FfiStatus?, onPair: () -> Unit, onReconnect: () -> Unit, modifier: Modifier = Modifier) {
    val peer = status?.peer
    val paired = (status?.trustedPeers ?: 0u) > 0u
    val online = peer?.online == true
    Card(
        modifier = modifier,
        colors = CardDefaults.cardColors(containerColor = Color.White),
        shape = RoundedCornerShape(12.dp),
        elevation = CardDefaults.cardElevation(defaultElevation = 0.dp),
        border = androidx.compose.foundation.BorderStroke(1.dp, Line),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clickable(enabled = !online) {
                    if (paired) onReconnect() else onPair()
                }
                .padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            when {
                peer?.online == true -> Box(Modifier.size(10.dp).clip(CircleShape).background(Green))
                paired -> Box(
                    Modifier
                        .size(10.dp)
                        .clip(CircleShape)
                        .border(1.5.dp, Faint, CircleShape),
                )
                else -> Canvas(Modifier.size(12.dp)) {
                    drawCircle(
                        color = Faint,
                        style = Stroke(
                            width = 1.2.dp.toPx(),
                            pathEffect = PathEffect.dashPathEffect(floatArrayOf(3f, 3f)),
                        ),
                    )
                }
            }
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    text = if (online) peer?.deviceName.orEmpty() else if (paired) (peer?.deviceName ?: "已配对设备") else "未配对",
                    color = if (online) Ink else if (paired) Faint else Ink,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (online) {
                    Text(
                        peer?.channelLabel ?: "局域网直连",
                        color = Muted,
                        fontSize = 11.sp,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
            }
            if (online && !peer?.channelLabel.isNullOrBlank()) {
                Box(
                    Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(BlueSoft)
                        .padding(horizontal = 8.dp, vertical = 3.dp),
                ) {
                    Text(peer?.channelLabel.orEmpty(), color = Blue, fontSize = 11.sp, fontWeight = FontWeight.Medium)
                }
            }
            if (!paired) {
                Spacer(Modifier.width(10.dp))
                Button(onClick = onPair, shape = RoundedCornerShape(8.dp), contentPadding = PaddingValues(horizontal = 14.dp, vertical = 4.dp)) {
                    Text("配对", fontSize = 13.sp)
                }
            }
        }
    }
}

@Composable
private fun FilterRow(filter: String, onFilter: (String) -> Unit) {
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        listOf("全部", "剪贴板", "通知").forEach { name ->
            FilterChip(
                selected = filter == name,
                onClick = { onFilter(name) },
                label = { Text(name, fontSize = 12.sp) },
                colors = FilterChipDefaults.filterChipColors(
                    containerColor = Color.Transparent,
                    selectedContainerColor = Ink,
                    selectedLabelColor = Color.White,
                    labelColor = Muted,
                ),
            )
        }
    }
}

@Composable
private fun FeedRow(item: FeedItem, onClick: () -> Unit) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(10.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 9.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Icon(
            when (item.kind) {
                "notification" -> Icons.Filled.Notifications
                "file" -> Icons.Filled.InsertDriveFile
                else -> Icons.Filled.ContentCopy
            },
            contentDescription = null,
            tint = if (item.kind == "notification") Blue else Muted,
            modifier = Modifier.size(16.dp).padding(top = 2.dp),
        )
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f)) {
            Text(item.title, color = Ink, fontSize = 13.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (!item.text.isNullOrBlank()) {
                Text(item.text, color = Muted, fontSize = 12.sp, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 2.dp))
            }
        }
        Text(
            if (item.source == "desktop") "电脑" else "手机",
            color = Faint,
            fontSize = 10.sp,
            modifier = Modifier.padding(start = 8.dp, top = 2.dp),
        )
    }
}

@Composable
private fun FileCard(status: FfiStatus?, onToast: (String) -> Unit, confirmLarge: ((() -> Unit)?) -> Unit) {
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
            runCatching {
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
    Card(
        colors = CardDefaults.cardColors(containerColor = Color.White),
        shape = RoundedCornerShape(12.dp),
        border = androidx.compose.foundation.BorderStroke(1.dp, Line),
        elevation = CardDefaults.cardElevation(0.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clickable { expanded = !expanded }
                .padding(horizontal = 14.dp, vertical = 13.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(Icons.Filled.Folder, contentDescription = null, tint = Ink, modifier = Modifier.size(18.dp))
            Spacer(Modifier.width(10.dp))
            Text("文件浏览与传输", color = Ink, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
            if (!expanded) {
                Text(
                    "点击展开 · 快捷上传",
                    color = Faint,
                    fontSize = 11.sp,
                )
            } else {
                Text("收起", color = Faint, fontSize = 11.sp)
            }
            IconButton(onClick = { if (!expanded) expanded = true; uploadLauncher.launch(arrayOf("*/*")) }) {
                Icon(Icons.Filled.Upload, contentDescription = "上传文件", tint = Muted, modifier = Modifier.size(18.dp))
            }
        }
        if (expanded) {
            Divider(color = Line)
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
            runCatching { CoreHolder.remoteRoots() }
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
        runCatching { CoreHolder.listDir(rootId, path.joinToString("/")) }
            .onSuccess { list ->
                entries = list.sortedWith(compareByDescending<FfiEntry> { it.isDir }.thenBy { it.name.lowercase() })
            }
            .onFailure { error = CoreHolder.exceptionMessage(it) }
        loading = false
    }

    fun download(entry: FfiEntry) {
        val action = {
            scope.launch {
                runCatching {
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
            runCatching {
                val saved = CoreHolder.download(rootId, (path + entry.name).joinToString("/"), entry.name)
                val bytes = File(saved).readBytes()
                ClipboardBridge.writeRemoteImage(context, bytes)
                onToast("原图已复制到剪贴板")
            }.onFailure { onToast(CoreHolder.exceptionMessage(it)) }
        }
    }
    fun delete(entry: FfiEntry) {
        scope.launch {
            runCatching {
                CoreHolder.deleteRemote(rootId, (path + entry.name).joinToString("/"))
                entries = entries.filterNot { it.name == entry.name }
                onToast("已删除 ${entry.name}")
            }.onFailure { onToast(CoreHolder.exceptionMessage(it)) }
        }
    }

    Column(modifier) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconButton(onClick = {
                if (path.isEmpty()) {
                    val idx = roots.indexOfFirst { it.id == rootId }
                    if (idx > 0) rootId = roots[idx - 1].id
                } else {
                    path = path.dropLast(1)
                }
            }) {
                Icon(Icons.Filled.ArrowBack, contentDescription = "返回", tint = Muted, modifier = Modifier.size(18.dp))
            }
            LazyRow(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                item {
                    Text(
                        roots.firstOrNull { it.id == rootId }?.label ?: rootId,
                        color = Ink,
                        fontSize = 12.sp,
                        modifier = Modifier.clickable { path = emptyList() }.padding(vertical = 4.dp),
                    )
                }
                items(path) { segment ->
                    Text(" / ", color = Faint, fontSize = 12.sp, modifier = Modifier.padding(vertical = 4.dp))
                    Text(
                        segment,
                        color = Muted,
                        fontSize = 12.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(vertical = 4.dp),
                    )
                }
            }
            IconButton(onClick = { grid = !grid }) {
                Icon(if (grid) Icons.Filled.List else Icons.Filled.GridView, contentDescription = "切换视图", tint = Muted, modifier = Modifier.size(18.dp))
            }
            IconButton(onClick = onPickUpload) {
                Icon(Icons.Filled.Upload, contentDescription = "上传", tint = Muted, modifier = Modifier.size(18.dp))
            }
        }
        when {
            loading -> Box(Modifier.fillMaxWidth().height(90.dp), contentAlignment = Alignment.Center) {
                CircularProgressIndicator(Modifier.size(22.dp), strokeWidth = 2.dp, color = Muted)
            }
            error != null -> Box(Modifier.fillMaxWidth().height(80.dp), contentAlignment = Alignment.Center) {
                Text(error ?: "", color = Muted, fontSize = 12.sp)
            }
            entries.isEmpty() -> Box(Modifier.fillMaxWidth().height(80.dp), contentAlignment = Alignment.Center) {
                Text("空目录", color = Faint, fontSize = 12.sp)
            }
            grid -> LazyVerticalGrid(
                columns = GridCells.Fixed(3),
                modifier = Modifier.fillMaxWidth().height(300.dp),
                contentPadding = PaddingValues(8.dp),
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
            else -> LazyColumn(Modifier.fillMaxWidth().height(300.dp)) {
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
            title = { Text("删除 ${entry.name}？") },
            text = { Text("将从电脑端移除该文件。") },
            confirmButton = {
                Button(onClick = {
                    pendingDelete = null
                    delete(entry)
                }) { Text("删除") }
            },
            dismissButton = { TextButton(onClick = { pendingDelete = null }) { Text("取消") } },
        )
    }
}

private object FeedAdd {
    fun saved(name: String, path: String) {
        CoreHolder.addFeed(FeedItem(kind = "file", title = "已下载 $name", text = path, path = path, source = "desktop"))
    }
}

@Composable
private fun ListEntry(entry: FfiEntry, rootId: String, rel: String, onClick: () -> Unit, onCopy: () -> Unit, onDelete: () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    Row(
        modifier = Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 12.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (entry.isImage) {
            Thumbnail(rootId, rel)
        } else {
            Icon(
                if (entry.isDir) Icons.Filled.Folder else Icons.Filled.InsertDriveFile,
                contentDescription = null,
                tint = if (entry.isDir) Muted else Faint,
                modifier = Modifier.size(20.dp),
            )
        }
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f)) {
            Text(entry.name, color = Ink, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (!entry.isDir) {
                Text(humanSize(entry.size.toLong()), color = Faint, fontSize = 11.sp)
            }
        }
        if (entry.isImage) {
            IconButton(onClick = onCopy) {
                Icon(Icons.Filled.ContentCopy, contentDescription = "复制原图", tint = Muted, modifier = Modifier.size(16.dp))
            }
        }
        Box {
            IconButton(onClick = { menu = true }) {
                Icon(Icons.Filled.MoreVert, contentDescription = "更多", tint = Faint, modifier = Modifier.size(16.dp))
            }
            DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                DropdownMenuItem(text = { Text("下载") }, onClick = { menu = false; onClick() })
                DropdownMenuItem(text = { Text("删除") }, onClick = { menu = false; onDelete() })
            }
        }
    }
}

@Composable
private fun GridEntry(entry: FfiEntry, rootId: String, rel: String, onClick: () -> Unit, onCopy: () -> Unit, onDelete: () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    Column(
        modifier = Modifier.padding(4.dp).clickable(onClick = onClick),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            Modifier
                .fillMaxWidth()
                .height(84.dp)
                .clip(RoundedCornerShape(8.dp))
                .background(Color(0xFFF3F4F6)),
            contentAlignment = Alignment.Center,
        ) {
            when {
                entry.isDir -> Icon(Icons.Filled.Folder, contentDescription = null, tint = Muted, modifier = Modifier.size(30.dp))
                entry.isImage -> Thumbnail(rootId, rel, Modifier.fillMaxSize())
                else -> Icon(Icons.Filled.InsertDriveFile, contentDescription = null, tint = Faint, modifier = Modifier.size(30.dp))
            }
        }
        Text(
            entry.name,
            color = Ink,
            fontSize = 11.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(top = 4.dp),
        )
        Box {
            TextButton(onClick = { menu = true }, contentPadding = PaddingValues(0.dp)) {
                Text("操作", fontSize = 10.sp, color = Muted)
            }
            DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                DropdownMenuItem(text = { Text("下载") }, onClick = { menu = false; onClick() })
                if (entry.isImage) DropdownMenuItem(text = { Text("复制原图") }, onClick = { menu = false; onCopy() })
                DropdownMenuItem(text = { Text("删除") }, onClick = { menu = false; onDelete() })
            }
        }
    }
}

@Composable
private fun Thumbnail(rootId: String, rel: String, modifier: Modifier = Modifier.size(44.dp)) {
    // Remote thumbnails are cached by root/relative path for this session.
    var bitmap by remember(rootId, rel) { mutableStateOf<android.graphics.Bitmap?>(null) }
    LaunchedEffect(rootId, rel) {
        runCatching { ThumbCache.thumbnail(rootId, rel) }.onSuccess { bitmap = it }
    }
    val bmp = bitmap
    if (bmp != null) {
        androidx.compose.foundation.Image(
            bitmap = bmp.asImageBitmap(),
            contentDescription = null,
            contentScale = ContentScale.Crop,
            modifier = modifier.clip(RoundedCornerShape(6.dp)),
        )
    } else {
        Box(
            modifier
                .clip(RoundedCornerShape(6.dp))
                .background(Color(0xFFF3F4F6)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(Icons.Filled.Image, contentDescription = null, tint = Faint, modifier = Modifier.size(18.dp))
        }
    }
}

/** Tiny in-memory thumbnail cache keyed by root/relative path. */
private object ThumbCache {
    private val map = mutableMapOf<String, android.graphics.Bitmap>()

    suspend fun thumbnail(rootId: String, rel: String): android.graphics.Bitmap? {
        val key = "$rootId/$rel"
        map[key]?.let { return it }
        return runCatching {
            val bytes = CoreHolder.thumbnail(rootId, rel)
            android.graphics.BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.also { map[key] = it }
        }.getOrNull()
    }
}

@Composable
private fun TransferBar(transfers: List<FfiTransfer>, onAction: (String, FfiTransferAction) -> Unit) {
    Surface(
        color = Color.White,
        shape = RoundedCornerShape(12.dp),
        border = androidx.compose.foundation.BorderStroke(1.dp, Line),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(Modifier.padding(12.dp)) {
            transfers.forEach { t ->
                val progress = if (t.total > 0uL) (t.transferred.toFloat() / t.total.toFloat()).coerceIn(0f, 1f) else 0f
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            (if (t.direction == "send") "发送 " else "接收 ") + t.name,
                            color = Ink,
                            fontSize = 12.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text("${humanSize(t.transferred.toLong())} / ${humanSize(t.total.toLong())}", color = Faint, fontSize = 10.sp)
                    }
                    val paused = t.state.contains("pause", ignoreCase = true)
                    IconButton(onClick = {
                        if (paused) onAction(t.transferId, FfiTransferAction.RESUME) else onAction(t.transferId, FfiTransferAction.PAUSE)
                    }) {
                        Icon(if (paused) Icons.Filled.PlayArrow else Icons.Filled.Pause, contentDescription = null, tint = Muted, modifier = Modifier.size(16.dp))
                    }
                    IconButton(onClick = { onAction(t.transferId, FfiTransferAction.CANCEL) }) {
                        Icon(Icons.Filled.Close, contentDescription = "取消", tint = Muted, modifier = Modifier.size(16.dp))
                    }
                }
                LinearProgressIndicator(
                    progress = { progress },
                    modifier = Modifier.fillMaxWidth().padding(top = 4.dp).height(3.dp),
                    color = Blue,
                    trackColor = Color(0xFFE5E7EB),
                )
                Spacer(Modifier.height(8.dp))
            }
        }
    }
}

private fun displayName(context: Context, uri: Uri): String? = runCatching {
    context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
        if (c.moveToFirst()) c.getString(0) else null
    }
}.getOrNull()

private fun copyText(context: Context, text: String) {
    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    cm.setPrimaryClip(ClipData.newPlainText("AirLoom", text))
}

private fun openLocal(context: Context, path: String): Intent? = runCatching {
    val file = File(path)
    val uri = androidx.core.content.FileProvider.getUriForFile(context, context.packageName + ".files", file)
    Intent(Intent.ACTION_VIEW).apply {
        setDataAndType(uri, context.contentResolver.getType(uri) ?: "*/*")
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
    }
}.getOrNull()

private fun isMobileData(context: Context): Boolean = runCatching {
    val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
    caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) && !caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
}.getOrDefault(false)
