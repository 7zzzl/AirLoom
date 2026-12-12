package app.airloom.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

private val Ink = Color(0xFF111827)
private val Muted = Color(0xFF6B7280)
private val Line = Color(0xFFE5E7EB)
private val Green = Color(0xFF22C55E)

/** Top bar states are strictly three; standby never renders a channel chip. */
enum class LinkState { Unpaired, Online, Standby }

@Composable
fun AirLoomApp() {
    var link by remember { mutableStateOf(LinkState.Unpaired) }
    var fileExpanded by remember { mutableStateOf(false) }
    var settingsOpen by remember { mutableStateOf(false) }
    var pairDialogOpen by remember { mutableStateOf(false) }
    var transferring by remember { mutableStateOf(false) }

    Surface(color = MaterialTheme.colorScheme.background, modifier = Modifier.fillMaxSize()) {
        Box(Modifier.fillMaxSize()) {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .windowInsetsPadding(WindowInsets.safeDrawing)
                    .padding(horizontal = 16.dp),
            ) {
                TopBar(
                    link = link,
                    onPair = { pairDialogOpen = true },
                    onGear = { settingsOpen = true },
                    onReconnect = { if (link == LinkState.Standby) link = LinkState.Online },
                )
                Spacer(Modifier.height(14.dp))
                FileCard(
                    expanded = fileExpanded,
                    onToggle = { fileExpanded = !fileExpanded },
                    onFileClick = { transferring = true },
                )
                Spacer(Modifier.height(14.dp))
                Feed(Modifier.weight(1f))
            }

            AnimatedVisibility(
                visible = transferring,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(16.dp),
            ) {
                TransferBar()
            }
        }
    }

    if (settingsOpen) {
        SettingsDialog(onDismiss = { settingsOpen = false })
    }

    if (pairDialogOpen) {
        AlertDialog(
            onDismissRequest = { pairDialogOpen = false },
            title = { Text("配对") },
            text = { Text("扫码载荷（NodeID + 设备名 + 一次性配对码）将由 airloom-core 生成，随后在此展示二维码。") },
            confirmButton = {
                TextButton(onClick = {
                    pairDialogOpen = false
                    // Preview only; the real handshake arrives with the FFI bridge.
                    link = LinkState.Online
                }) { Text("知道了") }
            },
        )
    }
}

@Composable
private fun TopBar(
    link: LinkState,
    onPair: () -> Unit,
    onGear: () -> Unit,
    onReconnect: () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .height(52.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            modifier = Modifier
                .weight(1f)
                .clickable(enabled = link == LinkState.Standby) { onReconnect() },
            verticalAlignment = Alignment.CenterVertically,
        ) {
            PeerIndicator(link)
            Spacer(Modifier.width(9.dp))
            Text(
                text = when (link) {
                    LinkState.Unpaired -> "未配对"
                    LinkState.Online -> "我的 Surface"
                    LinkState.Standby -> "我的 Surface"
                },
                color = when (link) {
                    LinkState.Standby -> Muted
                    else -> Ink
                },
                fontSize = 15.sp,
                fontWeight = if (link == LinkState.Online) FontWeight.SemiBold else FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (link == LinkState.Online) {
                Spacer(Modifier.width(8.dp))
                ChannelChip("局域网")
            }
        }

        if (link == LinkState.Unpaired) {
            TextButton(onClick = onPair) { Text("配对", color = Ink) }
        }
        IconButton(onClick = onGear) {
            Icon(Icons.Filled.Settings, contentDescription = "设置", tint = Ink)
        }
    }
}

@Composable
private fun PeerIndicator(link: LinkState) {
    Canvas(Modifier.size(12.dp)) {
        when (link) {
            LinkState.Unpaired -> drawArc(
                color = Muted,
                startAngle = 0f,
                sweepAngle = 360f,
                useCenter = false,
                style = Stroke(
                    width = 1.5.dp.toPx(),
                    pathEffect = PathEffect.dashPathEffect(floatArrayOf(2.4f, 2.2f)),
                ),
            )
            LinkState.Online -> drawCircle(Green)
            LinkState.Standby -> drawCircle(Muted, style = Stroke(1.5.dp.toPx()))
        }
    }
}

@Composable
private fun ChannelChip(label: String) {
    Text(
        text = label,
        color = Muted,
        fontSize = 11.sp,
        modifier = Modifier
            .padding(horizontal = 1.dp),
    )
}

@Composable
private fun FileCard(
    expanded: Boolean,
    onToggle: () -> Unit,
    onFileClick: () -> Unit,
) {
    Card(
        modifier = Modifier
            .fillMaxWidth()
            .animateContentSize(),
        shape = RoundedCornerShape(14.dp),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
    ) {
        Column {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable(onClick = onToggle)
                    .padding(14.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("文件浏览与传输", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = Ink)
                Spacer(Modifier.weight(1f))
                Text(
                    text = if (expanded) "点击收起" else "点击展开",
                    color = Muted,
                    fontSize = 12.sp,
                )
                Icon(
                    imageVector = if (expanded) Icons.Filled.KeyboardArrowUp else Icons.Filled.KeyboardArrowDown,
                    contentDescription = null,
                    tint = Muted,
                )
            }
            AnimatedVisibility(visible = expanded) {
                Column(Modifier.padding(start = 14.dp, end = 14.dp, bottom = 14.dp)) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.padding(bottom = 8.dp),
                    ) {
                        RootChip("共享目录", selected = true)
                        RootChip("图片", selected = false)
                        RootChip("下载", selected = false)
                    }
                    FileRow("airloom-spec.pdf", "2.4 MB", onFileClick)
                    FileRow("screenshot.png", "840 KB", onFileClick)
                    Text(
                        "目录内容由 airloom-core 提供",
                        color = Muted,
                        fontSize = 12.sp,
                        modifier = Modifier.padding(top = 8.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun RootChip(label: String, selected: Boolean) {
    Surface(
        shape = RoundedCornerShape(999.dp),
        color = Color.Transparent,
        border = androidx.compose.foundation.BorderStroke(1.dp, if (selected) Ink else Line),
    ) {
        Text(
            text = label,
            color = if (selected) Ink else Muted,
            fontSize = 12.sp,
            modifier = Modifier.padding(horizontal = 11.dp, vertical = 5.dp),
        )
    }
}

@Composable
private fun FileRow(name: String, size: String, onClick: () -> Unit) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .padding(vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(name, fontSize = 13.sp, color = Ink, maxLines = 1, overflow = TextOverflow.Ellipsis)
        Spacer(Modifier.weight(1f))
        Text(size, fontSize = 12.sp, color = Muted)
    }
}

@Composable
private fun Feed(modifier: Modifier = Modifier) {
    Column(modifier) {
        FeedItem("剪贴板", "在任一设备复制，内容会出现在这里。", color = Muted)
        Spacer(Modifier.height(10.dp))
        FeedItem("通知", "手机通知按包名 + 标题 + 正文去重后同步。", color = Green)
    }
}

@Composable
private fun FeedItem(kind: String, body: String, color: Color) {
    Card(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
    ) {
        Column(Modifier.padding(14.dp)) {
            Text(kind.uppercase(), color = color, fontSize = 11.sp, fontWeight = FontWeight.Medium)
            Spacer(Modifier.height(6.dp))
            Text(body, color = Muted, fontSize = 13.sp, lineHeight = 20.sp)
        }
    }
}

@Composable
private fun TransferBar() {
    Card(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
    ) {
        Row(
            modifier = Modifier.padding(12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text("file.bin", fontSize = 12.sp, color = Ink, maxLines = 1)
            LinearProgressIndicator(
                progress = { 0.42f },
                modifier = Modifier
                    .weight(1f)
                    .height(4.dp),
                color = Green,
                trackColor = Line,
            )
            Text("42%", fontSize = 12.sp, color = Muted)
        }
    }
}

@Composable
private fun SettingsDialog(onDismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("设置") },
        text = {
            Text(
                "骨架阶段：配对管理、诊断日志导出将在此接入。AirLoom 始终为浅色主题，不提供深色模式开关。",
                color = Muted,
                fontSize = 13.sp,
            )
        },
        confirmButton = {
            TextButton(onClick = onDismiss) { Text("关闭") }
        },
    )
}
