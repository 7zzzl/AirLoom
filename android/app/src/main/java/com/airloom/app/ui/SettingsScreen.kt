package com.airloom.app.ui

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.content.pm.PackageManager
import android.provider.Settings
import androidx.compose.foundation.background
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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowBack
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import com.airloom.app.data.AppSettings
import com.airloom.app.data.ClipboardMode
import com.airloom.app.data.NotifyDiagStore
import com.airloom.app.BuildConfig
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.ShizukuBridge
import com.airloom.app.util.runCatchingCancellable
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirCharcoal
import com.airloom.app.ui.theme.AirDanger
import com.airloom.app.ui.theme.AirFaint
import com.airloom.app.ui.theme.AirGreen
import com.airloom.app.ui.theme.AirHairline
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.AirLine
import com.airloom.app.ui.theme.AirSub
import com.airloom.app.ui.theme.airCard
import kotlinx.coroutines.launch
import uniffi.airloom_core.FfiStatus
import uniffi.airloom_core.FfiTrustedPeer

private val Ink = AirInk
private val Muted = AirSub
private val Faint = AirFaint
private val Line = AirLine

@Composable
fun SettingsScreen(
    status: FfiStatus?,
    contentPadding: PaddingValues,
    onBack: () -> Unit,
    onToast: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val settings = AppSettings.get(context)
    var clipboardEnabled by remember { mutableStateOf(settings.clipboardEnabled) }
    var clipboardMode by remember { mutableStateOf(settings.clipboardMode) }
    var notificationForward by remember { mutableStateOf(settings.notificationForward) }
    var notifyAllApps by remember { mutableStateOf(settings.notifyAllApps) }
    var whitelist by remember { mutableStateOf(settings.notifyWhitelist) }
    var diagVersion by remember { mutableStateOf(0) }
    val diagnostics = remember(diagVersion) { NotifyDiagStore.list(context) }
    var confirmMobile by remember { mutableStateOf(settings.confirmMobileData) }
    var galleryRefresh by remember { mutableStateOf(settings.galleryRefresh) }
    var downloadRoot by remember { mutableStateOf(settings.downloadRoot) }
    var relayUrls by remember { mutableStateOf(settings.relayUrls) }
    var showAppPicker by remember { mutableStateOf(false) }
    var showDownloadDialog by remember { mutableStateOf(false) }
    var showRelayDialog by remember { mutableStateOf(false) }
    var showLogs by remember { mutableStateOf(false) }
    var logs by remember { mutableStateOf("") }
    var trusted by remember { mutableStateOf<List<FfiTrustedPeer>>(emptyList()) }

    LaunchedEffect(Unit) {
        runCatchingCancellable { CoreHolder.trustedPeers() }.onSuccess { trusted = it }
    }

    Column(
        Modifier
            .fillMaxSize()
            .padding(contentPadding)
            .padding(horizontal = 16.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .padding(top = 8.dp, bottom = 10.dp),
        ) {
            Box(
                Modifier
                    .size(40.dp)
                    .airCard(shape = androidx.compose.foundation.shape.CircleShape, elevation = 5.dp)
                    .clickable(onClick = onBack),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    Icons.Filled.ArrowBack,
                    contentDescription = "返回",
                    tint = Ink,
                    modifier = Modifier.size(18.dp),
                )
            }
            Spacer(Modifier.width(12.dp))
            Text("设置", color = Ink, fontSize = 20.sp, fontWeight = FontWeight.Bold)
        }
        LazyColumn(
            verticalArrangement = Arrangement.spacedBy(14.dp),
            contentPadding = PaddingValues(bottom = 40.dp),
        ) {
            item { PermissionsCard(context, clipboardMode, onToast) }
            item {
                SectionCard("后台剪贴板") {
                    Row(Modifier.fillMaxWidth().padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f)) {
                            Text("自动同步剪贴板", color = Ink, fontSize = 14.sp)
                            Text("手机复制内容自动送到电脑", color = Muted, fontSize = 11.sp)
                        }
                        Switch(checked = clipboardEnabled, onCheckedChange = {
                            clipboardEnabled = it
                            settings.clipboardEnabled = it
                        }, colors = airSwitchColors())
                    }
                    ClipboardMode.entries.forEach { mode ->
                        Row(
                            Modifier.fillMaxWidth().clickable {
                                clipboardMode = mode
                                settings.clipboardMode = mode
                                if (mode == ClipboardMode.SHIZUKU) {
                                    if (!ShizukuBridge.hasPermission()) ShizukuBridge.requestPermission()
                                    else ClipboardBridge.grantViaShizuku(context.packageName)
                                }
                            }.padding(vertical = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            RadioButton(selected = clipboardMode == mode, onClick = {
                                clipboardMode = mode
                                settings.clipboardMode = mode
                            })
                            Column(Modifier.weight(1f)) {
                                Text(
                                    when (mode) {
                                        ClipboardMode.SHIZUKU -> "Shizuku（推荐，Android 10+ 静默）"
                                        ClipboardMode.ADB -> "ADB 一次性授权"
                                        ClipboardMode.MANUAL -> "仅手动分享"
                                    },
                                    color = Ink,
                                    fontSize = 13.sp,
                                )
                                Text(
                                    when (mode) {
                                        ClipboardMode.SHIZUKU -> "首次使用请在 Shizuku 中授权本应用"
                                        ClipboardMode.ADB -> "电脑执行下方命令后重开 AirLoom"
                                        ClipboardMode.MANUAL -> "通过分享面板把内容发到电脑"
                                    },
                                    color = Muted,
                                    fontSize = 11.sp,
                                )
                            }
                        }
                    }
                    if (clipboardMode == ClipboardMode.ADB) {
                        val cmd = "adb shell appops set ${context.packageName} READ_CLIPBOARD allow"
                        Row(
                            Modifier
                                .fillMaxWidth()
                                .background(Color(0xFFF3F4F6), RoundedCornerShape(8.dp))
                                .padding(10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(cmd, color = Ink, fontSize = 11.sp, fontFamily = FontFamily.Monospace, modifier = Modifier.weight(1f))
                            IconButton(onClick = {
                                copyText(context, cmd)
                                onToast("命令已复制")
                            }) {
                                Icon(Icons.Filled.ContentCopy, contentDescription = "复制命令", tint = Muted, modifier = Modifier.size(16.dp))
                            }
                        }
                    }
                }
            }
            item {
                SectionCard("通知转发") {
                    Row(Modifier.fillMaxWidth().padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f)) {
                            Text("转发手机通知到电脑", color = Ink, fontSize = 14.sp)
                            Text("已过滤常驻/进度/分组摘要，不再丢普通通知", color = Muted, fontSize = 11.sp)
                        }
                        Switch(checked = notificationForward, onCheckedChange = {
                            notificationForward = it
                            settings.notificationForward = it
                        }, colors = airSwitchColors())
                    }
                    SettingSwitchRow(
                        "转发所有应用",
                        "关闭后仅转发下面白名单中的应用",
                        notifyAllApps,
                    ) {
                        notifyAllApps = it
                        settings.notifyAllApps = it
                    }
                    Row(
                        Modifier.fillMaxWidth().clickable { showAppPicker = true }.padding(vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(Modifier.weight(1f)) {
                            Text("转发白名单", color = Ink, fontSize = 13.sp)
                            Text(
                                if (notifyAllApps) "已选 ${whitelist.size} 个应用（当前未生效）" else "已选 ${whitelist.size} 个应用",
                                color = Muted,
                                fontSize = 11.sp,
                            )
                        }
                        Text("管理", color = Muted, fontSize = 12.sp)
                    }
                }
            }
            item {
                SectionCard("通知诊断") {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            if (diagnostics.isEmpty()) "最近没有被过滤的通知" else "最近 ${diagnostics.size} 条被过滤",
                            color = Muted,
                            fontSize = 11.sp,
                            modifier = Modifier.weight(1f),
                        )
                        TextButton(onClick = { diagVersion++ }) { Text("刷新", fontSize = 12.sp) }
                        if (diagnostics.isNotEmpty()) {
                            TextButton(onClick = {
                                NotifyDiagStore.clear(context)
                                diagVersion++
                            }) { Text("清空", fontSize = 12.sp) }
                        }
                    }
                    diagnostics.take(15).forEach { entry ->
                        Column(Modifier.fillMaxWidth().padding(vertical = 7.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(entry.appName, color = Ink, fontSize = 12.5.sp, fontWeight = FontWeight.Medium)
                                Spacer(Modifier.width(8.dp))
                                Text(entry.reason, color = AirDanger, fontSize = 10.5.sp)
                            }
                            if (entry.title.isNotBlank()) {
                                Text(entry.title, color = Muted, fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                            Text(entry.packageName, color = Faint, fontSize = 9.5.sp, fontFamily = FontFamily.Monospace)
                        }
                    }
                }
            }
            item {
                SectionCard("同步与文件") {
                    SettingSwitchRow("移动数据大文件确认", "蜂窝网络下传输大文件前询问", confirmMobile) {
                        confirmMobile = it
                        settings.confirmMobileData = it
                    }
                    SettingSwitchRow("保存后刷新系统相册", "从电脑保存的图片立即出现在相册", galleryRefresh) {
                        galleryRefresh = it
                        settings.galleryRefresh = it
                    }
                    SettingRow("默认下载目录", downloadRoot) { showDownloadDialog = true }
                    SettingRow(
                        "自定义中继地址",
                        if (relayUrls.isBlank()) "未设置（局域网/远程 P2P 直连）" else relayUrls.replace("\n", " "),
                    ) { showRelayDialog = true }
                }
            }
            item {
                SectionCard("已配对电脑") {
                    if (trusted.isEmpty()) {
                        Text("还没有配对的电脑", color = Faint, fontSize = 12.sp, modifier = Modifier.padding(vertical = 8.dp))
                    }
                    trusted.forEach { peer ->
                        Row(Modifier.fillMaxWidth().padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                            Column(Modifier.weight(1f)) {
                                Text(peer.deviceName, color = Ink, fontSize = 13.sp)
                                Text(peer.nodeId.take(18) + "…", color = Faint, fontSize = 10.sp, fontFamily = FontFamily.Monospace)
                            }
                            TextButton(onClick = {
                                scope.launch {
                                    runCatchingCancellable { CoreHolder.forgetPeer(peer.nodeId) }
                                        .onSuccess {
                                            trusted = trusted.filterNot { it.nodeId == peer.nodeId }
                                            onToast("已移除 ${peer.deviceName}")
                                        }
                                        .onFailure { onToast(CoreHolder.exceptionMessage(it)) }
                                }
                            }) { Text("移除", color = Muted, fontSize = 12.sp) }
                        }
                    }
                    Spacer(Modifier.height(4.dp))
                    Text(
                        "本机 ID ${status?.localId?.take(18).orEmpty()}…",
                        color = Faint,
                        fontSize = 10.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
            }
            item {
                SectionCard("诊断") {
                    SettingRow("导出连接日志", "排查配对与传输问题") {
                        scope.launch {
                            runCatchingCancellable { CoreHolder.exportLogs() }
                                .onSuccess {
                                    logs = it
                                    showLogs = true
                                }
                                .onFailure { onToast(CoreHolder.exceptionMessage(it)) }
                        }
                    }
                    Text(
                        "AirLoom ${BuildConfig.VERSION_NAME} · Android ${Build.VERSION.RELEASE}",
                        color = Faint,
                        fontSize = 10.sp,
                        modifier = Modifier.padding(top = 8.dp),
                    )
                }
            }
        }
    }

    if (showAppPicker) {
        AppPickerDialog(
            selected = whitelist,
            onDismiss = { showAppPicker = false },
            onSave = {
                whitelist = it
                settings.notifyWhitelist = it
                showAppPicker = false
            },
        )
    }
    if (showDownloadDialog) {
        TextInputDialog(
            title = "默认下载目录",
            initial = downloadRoot,
            onDismiss = { showDownloadDialog = false },
            onSave = {
                downloadRoot = it
                settings.downloadRoot = it
                showDownloadDialog = false
                onToast("保存目录将在下次重启生效")
            },
        )
    }
    if (showRelayDialog) {
        TextInputDialog(
            title = "自定义中继地址",
            initial = relayUrls,
            hint = "每行一个 https://…；留空使用默认",
            onDismiss = { showRelayDialog = false },
            onSave = {
                relayUrls = it
                settings.relayUrls = it
                showRelayDialog = false
                onToast("中继地址已保存，重启后生效")
            },
        )
    }
    if (showLogs) {
        AlertDialog(
            onDismissRequest = { showLogs = false },
            title = { Text("连接日志") },
            text = {
                Column {
                    Text(logs.take(4000), color = Ink, fontSize = 10.sp, fontFamily = FontFamily.Monospace)
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    copyText(context, logs)
                    onToast("日志已复制")
                    showLogs = false
                }) { Text("复制") }
            },
            dismissButton = { TextButton(onClick = {
                val intent = Intent(Intent.ACTION_SEND).apply {
                    type = "text/plain"
                    putExtra(Intent.EXTRA_TEXT, logs)
                }
                runCatchingCancellable { context.startActivity(Intent.createChooser(intent, "分享日志")) }
                showLogs = false
            }) { Text("分享") } },
        )
    }
}

@Composable
private fun PermissionsCard(context: Context, mode: ClipboardMode, onToast: (String) -> Unit) {
    val notifications = NotificationManagerCompat.from(context).areNotificationsEnabled()
    val listener = NotificationManagerCompat.getEnabledListenerPackages(context).contains(context.packageName)
    val allFiles = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        Environment.isExternalStorageManager()
    } else {
        ContextCompat.checkSelfPermission(context, android.Manifest.permission.WRITE_EXTERNAL_STORAGE) ==
            android.content.pm.PackageManager.PERMISSION_GRANTED
    }
    val camera = ContextCompat.checkSelfPermission(context, android.Manifest.permission.CAMERA) ==
        PackageManager.PERMISSION_GRANTED
    val ble = Build.VERSION.SDK_INT < 31 ||
        (ContextCompat.checkSelfPermission(context, Manifest.permission.BLUETOOTH_SCAN) ==
            PackageManager.PERMISSION_GRANTED &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.BLUETOOTH_CONNECT) ==
            PackageManager.PERMISSION_GRANTED)
    val nearbyWifi = Build.VERSION.SDK_INT < 33 ||
        ContextCompat.checkSelfPermission(context, Manifest.permission.NEARBY_WIFI_DEVICES) ==
        PackageManager.PERMISSION_GRANTED
    val shizuku = mode != ClipboardMode.SHIZUKU || (ShizukuBridge.isReady() && ShizukuBridge.hasPermission())
    if (notifications && listener && allFiles && camera && ble && nearbyWifi && shizuku) return

    SectionCard("基础权限") {
        Text("全部授权后本卡片自动隐藏", color = Muted, fontSize = 11.sp)
        PermissionRow("通知权限", notifications) {
            context.startActivity(
                Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName),
            )
        }
        PermissionRow("通知使用权（转发必需）", listener) {
            context.startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS))
        }
        PermissionRow("所有文件访问（电脑互访）", allFiles) {
            runCatchingCancellable {
                context.startActivity(
                    Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:${context.packageName}")),
                )
            }.onFailure { onToast("请在系统设置中手动授予所有文件访问") }
        }
        PermissionRow("相机（扫码配对）", camera) {}
        PermissionRow("蓝牙近场（免配对连接）", ble) {
            (context as? Activity)?.let {
                ActivityCompat.requestPermissions(
                    it,
                    arrayOf(Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_CONNECT),
                    4201,
                )
            }
        }
        PermissionRow("附近设备（按需 Wi-Fi Direct）", nearbyWifi) {
            (context as? Activity)?.let {
                ActivityCompat.requestPermissions(
                    it,
                    arrayOf(Manifest.permission.NEARBY_WIFI_DEVICES),
                    4202,
                )
            }
        }
        if (mode == ClipboardMode.SHIZUKU) {
            PermissionRow("Shizuku 剪贴板权限", shizuku) {
                if (!ShizukuBridge.hasPermission()) ShizukuBridge.requestPermission()
                else ClipboardBridge.grantViaShizuku(context.packageName)
            }
        }
    }
}

@Composable
private fun airSwitchColors() = SwitchDefaults.colors(
    checkedThumbColor = Color.White,
    checkedTrackColor = AirCharcoal,
    uncheckedThumbColor = Color.White,
    uncheckedTrackColor = Color(0xFFE2E8F0),
    uncheckedBorderColor = Color(0xFFCBD5E1),
)

@Composable
private fun PermissionRow(title: String, granted: Boolean, action: () -> Unit) {
    Row(Modifier.fillMaxWidth().padding(vertical = 5.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(
            Icons.Filled.Check,
            contentDescription = null,
            tint = if (granted) AirGreen else Color(0xFFDCE3EC),
            modifier = Modifier.size(15.dp),
        )
        Spacer(Modifier.width(8.dp))
        Text(title, color = if (granted) Muted else Ink, fontSize = 12.sp, modifier = Modifier.weight(1f))
        if (!granted) {
            TextButton(onClick = action, contentPadding = PaddingValues(horizontal = 8.dp)) {
                Text("去授权", fontSize = 12.sp, color = Ink)
            }
        }
    }
}

@Composable
private fun SectionCard(title: String, content: @Composable () -> Unit) {
    Column(
        Modifier
            .fillMaxWidth()
            .airCard(
                shape = RoundedCornerShape(20.dp),
                elevation = 8.dp,
                color = AirCard,
                outline = AirHairline,
            )
            .padding(18.dp),
    ) {
        Text(
            title,
            color = AirSub,
            fontSize = 12.sp,
            fontWeight = FontWeight.SemiBold,
            letterSpacing = 0.4.sp,
        )
        Spacer(Modifier.height(10.dp))
        content()
    }
}

@Composable
private fun SettingSwitchRow(title: String, subtitle: String, checked: Boolean, onChange: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth().padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            Text(title, color = Ink, fontSize = 13.sp)
            Text(subtitle, color = Muted, fontSize = 11.sp)
        }
        Switch(checked = checked, onCheckedChange = onChange, colors = airSwitchColors())
    }
}

@Composable
private fun SettingRow(title: String, value: String, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).padding(vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(title, color = Ink, fontSize = 13.sp, modifier = Modifier.weight(1f))
        Text(value, color = Muted, fontSize = 11.sp, maxLines = 1, modifier = Modifier.width(180.dp))
    }
}

@Composable
private fun TextInputDialog(title: String, initial: String, hint: String = "", onDismiss: () -> Unit, onSave: (String) -> Unit) {
    var text by remember { mutableStateOf(initial) }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = {
            OutlinedTextField(
                value = text,
                onValueChange = { text = it },
                label = { if (hint.isNotBlank()) Text(hint, fontSize = 11.sp) },
                singleLine = false,
                modifier = Modifier.fillMaxWidth(),
            )
        },
        confirmButton = { Button(onClick = { onSave(text.trim()) }) { Text("保存") } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("取消") } },
    )
}

@Composable
private fun AppPickerDialog(selected: Set<String>, onDismiss: () -> Unit, onSave: (Set<String>) -> Unit) {
    val context = LocalContext.current
    var query by remember { mutableStateOf("") }
    var chosen by remember { mutableStateOf(selected) }
    val apps = remember {
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val pm = context.packageManager
        pm.queryIntentActivities(intent, 0)
            .map { it.activityInfo.applicationInfo }
            .distinctBy { it.packageName }
            .map { info -> info.packageName to runCatchingCancellable { pm.getApplicationLabel(info).toString() }.getOrDefault(info.packageName) }
            .sortedBy { it.second.lowercase() }
    }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("通知转发白名单") },
        text = {
            Column {
                OutlinedTextField(
                    value = query,
                    onValueChange = { query = it },
                    label = { Text("搜索应用", fontSize = 11.sp) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(8.dp))
                LazyColumn(Modifier.height(360.dp)) {
                    items(apps.filter { query.isBlank() || it.second.contains(query, ignoreCase = true) }) { (pkg, label) ->
                        Row(
                            Modifier.fillMaxWidth().clickable {
                                chosen = if (pkg in chosen) chosen - pkg else chosen + pkg
                            }.padding(vertical = 2.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Checkbox(checked = pkg in chosen, onCheckedChange = {
                                chosen = if (it) chosen + pkg else chosen - pkg
                            })
                            Column(Modifier.weight(1f)) {
                                Text(label, color = Ink, fontSize = 13.sp)
                                Text(pkg, color = Faint, fontSize = 10.sp)
                            }
                        }
                    }
                }
            }
        },
        confirmButton = { Button(onClick = { onSave(chosen) }) { Text("保存") } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("取消") } },
    )
}

private fun copyText(context: Context, text: String) {
    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    cm.setPrimaryClip(ClipData.newPlainText("AirLoom", text))
}
