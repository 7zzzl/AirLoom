package com.airloom.app.sync

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import android.provider.Settings
import android.util.Log
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import com.airloom.app.NativeContext
import com.airloom.app.data.AppSettings
import com.airloom.app.data.FeedItem
import com.airloom.app.data.FeedStore
import com.airloom.app.data.TransferHistoryItem
import com.airloom.app.data.TransferHistoryStore
import com.airloom.app.util.humanSize
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import uniffi.airloom_core.AirLoomCallbacks
import uniffi.airloom_core.AirLoomClient
import uniffi.airloom_core.FfiConfig
import uniffi.airloom_core.FfiEntry
import uniffi.airloom_core.FfiImageTarget
import uniffi.airloom_core.FfiNotificationImage
import uniffi.airloom_core.FfiPairResult
import uniffi.airloom_core.FfiPairing
import uniffi.airloom_core.FfiPeer
import uniffi.airloom_core.FfiRemoteRoot
import uniffi.airloom_core.FfiRoot
import uniffi.airloom_core.FfiStatus
import uniffi.airloom_core.FfiTransfer
import uniffi.airloom_core.FfiTransferAction
import uniffi.airloom_core.FfiWifiDirectOffer
import java.io.File
import java.util.concurrent.ConcurrentHashMap

/**
 * Process-wide owner of the Rust core.
 *
 * One `AirLoomClient` per process; the foreground service and the Compose UI
 * share it. All callbacks land on background threads, so every side effect is
 * marshalled onto [scope].
 */
object CoreHolder {
    private const val TAG = "AirLoomCore"

    /** Shown when the core's zero-traffic refusal carries no detail text. */
    private const val ZERO_TRAFFIC_FALLBACK = "跨网直连未就绪，已暂停本次发送以避免消耗移动数据"
    private const val NOTIFY_BACKFILL_TTL_MS = 180_000L
    private const val NOTIFY_BACKFILL_CAP = 50

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val initMutex = Mutex()
    private var client: AirLoomClient? = null

    @Volatile lateinit var appContext: Context
        private set

    @Volatile private var trustedHint: String? = null

    private val _status = MutableStateFlow<FfiStatus?>(null)
    val status: StateFlow<FfiStatus?> = _status.asStateFlow()

    private val _trustedPeerName = MutableStateFlow<String?>(null)
    val trustedPeerName: StateFlow<String?> = _trustedPeerName.asStateFlow()

    private val _transfers = MutableStateFlow<List<FfiTransfer>>(emptyList())
    val transfers: StateFlow<List<FfiTransfer>> = _transfers.asStateFlow()

    private val _feed = MutableStateFlow<List<FeedItem>>(emptyList())
    val feed: StateFlow<List<FeedItem>> = _feed.asStateFlow()

    private val _transferHistory = MutableStateFlow<List<TransferHistoryItem>>(emptyList())
    val transferHistory: StateFlow<List<TransferHistoryItem>> = _transferHistory.asStateFlow()

    private val _pairing = MutableStateFlow<FfiPairing?>(null)
    val pairing: StateFlow<FfiPairing?> = _pairing.asStateFlow()

    private val _error = MutableStateFlow<String?>(null)
    val error: StateFlow<String?> = _error.asStateFlow()

    private val _started = MutableStateFlow(false)
    val started: StateFlow<Boolean> = _started.asStateFlow()

    private val _wfdWaiting = MutableStateFlow(false)
    val wfdWaiting: StateFlow<Boolean> = _wfdWaiting.asStateFlow()

    private val _relayTransferActive = MutableStateFlow(false)
    val relayTransferActive: StateFlow<Boolean> = _relayTransferActive.asStateFlow()

    private val transferDismissJobs = ConcurrentHashMap<String, Job>()
    private val cancelledTransferIds = ConcurrentHashMap.newKeySet<String>()
    private val pausedTransferIds = ConcurrentHashMap.newKeySet<String>()

    private data class QueuedNotification(
        val ts: Long,
        val packageName: String,
        val appName: String,
        val title: String,
        val body: String,
        val iconPng: ByteArray?,
        val images: List<FfiNotificationImage>,
        val postedMs: Long,
    )

    private val pendingNotifications = ArrayDeque<QueuedNotification>()
    private val notifyQueueLock = Any()

    @Volatile
    private var pendingInstallApkPath: String? = null

    private val callbacks = object : AirLoomCallbacks {
        override fun onPeerState(peer: FfiPeer?) {
            scope.launch {
                val current = _status.value
                if (current != null) {
                    _status.value = current.copy(
                        peer = peer,
                        channel = peer?.channel ?: "standby",
                        channelLabel = peer?.channelLabel ?: "待命",
                        bleConnected = peer?.channel == "bluetooth",
                        wifiDirectActive = peer?.channel == "wifi_direct",
                    )
                }
                if (peer != null) {
                    BluetoothNearby.onPeerPaired()
                }
                refreshStatus()
                if (peer?.online == true) {
                    flushPendingNotifications()
                    if (!BluetoothNearby.isConnected()) {
                        BluetoothNearby.onIrohOnlineWake()
                    }
                }
            }
        }

        override fun onClipboardText(text: String) {
            scope.launch {
                ClipboardBridge.writeRemoteText(appContext, text)
                addFeed(FeedItem(kind = "clipboard", title = "来自电脑的剪贴板", text = text, source = "desktop"))
            }
        }

        override fun onNotification(
            packageName: String,
            appName: String,
            title: String,
            body: String,
            iconPng: ByteArray?,
            images: List<FfiNotificationImage>,
            postedMs: ULong,
        ) {
            scope.launch {
                val label = appName.ifBlank { packageName }
                val icon = iconPng?.takeIf { it.isNotEmpty() }?.let {
                    "data:image/png;base64," + android.util.Base64.encodeToString(it, android.util.Base64.NO_WRAP)
                }
                val imageUrls = images.map {
                    "data:${it.mime};base64," + android.util.Base64.encodeToString(it.data, android.util.Base64.NO_WRAP)
                }
                val latency = if (postedMs > 0uL) {
                    (System.currentTimeMillis() - postedMs.toLong()).coerceAtLeast(0)
                } else {
                    null
                }
                addFeed(
                    FeedItem(
                        kind = "notification",
                        title = title.ifBlank { label },
                        text = body,
                        source = "desktop",
                        appName = label,
                        packageName = packageName,
                        icon = icon,
                        images = imageUrls,
                        latencyMs = latency,
                    ),
                )
            }
        }

        override fun onImage(target: FfiImageTarget, format: String, bytes: ByteArray, savedPath: String?) {
            scope.launch {
                if (target == FfiImageTarget.CLIPBOARD) {
                    val savedUri = ClipboardBridge.writeRemoteImage(appContext, bytes, format, null)
                    addFeed(
                        FeedItem(
                            kind = "clipboard",
                            title = "来自电脑的原图",
                            text = "已写入手机剪贴板",
                            path = savedUri,
                            source = "desktop",
                        ),
                    )
                } else {
                    if (AppSettings.get(appContext).galleryRefresh) {
                        savedPath?.let { refreshMedia(it) }
                    }
                    recordTransferHistory(
                        TransferHistoryItem(
                            name = savedPath?.let { File(it).name } ?: "收到图片",
                            sizeBytes = bytes.size.toLong(),
                            direction = "receive",
                            channel = _status.value?.peer?.channelLabel?.takeIf { it.isNotBlank() } ?: "远程",
                            path = savedPath,
                        ),
                    )
                }
            }
        }

        override fun onNearbyChunk(data: ByteArray) {
            // GATT transport removed; the BLE link now only advertises the token.
        }

        override fun onBluetoothBytes(data: ByteArray) {
            BluetoothNearby.onCoreBytes(data)
        }

        override fun onBluetoothState(connected: Boolean) {
            BluetoothNearby.onCoreState(connected)
        }

        override fun onWifiDirectOffer(offer: FfiWifiDirectOffer) {
            NearbyLink.onWifiDirectOffer(offer)
        }

        override fun onWfdChunk(data: ByteArray) {
            NearbyLink.onWfdChunk(data)
        }

        override fun onWifiDirectPrepare() {
            NearbyLink.preflightCheckOrReject()
        }

        override fun onWfdWaiting(waiting: Boolean) {
            _wfdWaiting.value = waiting
        }

        override fun onTransfer(update: FfiTransfer) {
            scope.launch {
                val cancelled = update.state.equals("cancelled", ignoreCase = true) ||
                    cancelledTransferIds.contains(update.transferId) ||
                    isCancellationMessage(update.error)
                val normalized = if (cancelled) {
                    cancelledTransferIds.add(update.transferId)
                    update.copy(state = "cancelled", error = null)
                } else {
                    update
                }
                val current = _transfers.value.toMutableList()
                val existing = current.firstOrNull { it.transferId == normalized.transferId }
                if (existing?.state.equals("cancelled", ignoreCase = true) &&
                    normalized.state.equals("failed", ignoreCase = true)
                ) {
                    return@launch
                }
                if (pausedTransferIds.contains(normalized.transferId) &&
                    normalized.state.equals("active", ignoreCase = true)
                ) {
                    // Drop buffered in-flight progress emitted before core pause settled.
                    return@launch
                }
                val isActive = normalized.state == "active" || normalized.state == "paused"
                if (isActive) {
                    transferDismissJobs.remove(normalized.transferId)?.cancel()
                    val staleIds = current.filter {
                        it.transferId != normalized.transferId &&
                            it.name == normalized.name &&
                            it.state != "active" &&
                            it.state != "paused"
                    }.map { it.transferId }
                    if (staleIds.isNotEmpty()) {
                        staleIds.forEach { transferDismissJobs.remove(it)?.cancel() }
                        current.removeAll { it.transferId in staleIds }
                    }
                }
                val index = current.indexOfFirst { it.transferId == normalized.transferId }
                if (index >= 0) current[index] = normalized else current.add(normalized)
                val retained = current.filter {
                    it.state == "active" || it.state == "paused" ||
                        it.state == "completed" || it.state == "cancelled" || it.state == "failed"
                }
                _transfers.value = retained
                val terminal = normalized.state == "completed" ||
                    normalized.state == "failed" ||
                    normalized.state == "cancelled"
                if (terminal) {
                    pausedTransferIds.remove(normalized.transferId)
                    val stillRunning = retained.any { it.state == "active" || it.state == "paused" }
                    if (!stillRunning) {
                        if (normalized.state == "completed") {
                            NearbyLink.touchAfterTransfer()
                        } else {
                            NearbyLink.releaseAfterTransfer()
                        }
                    }
                    val autoHideMs = if (normalized.state == "failed") 5_000L else 3_000L
                    transferDismissJobs.remove(normalized.transferId)?.cancel()
                    transferDismissJobs[normalized.transferId] = scope.launch {
                        delay(autoHideMs)
                        transferDismissJobs.remove(normalized.transferId)
                        _transfers.value = _transfers.value.filterNot { it.transferId == normalized.transferId }
                        cancelledTransferIds.remove(normalized.transferId)
                    }
                }
                if (normalized.state == "completed") {
                    val resolvedChannel = normalized.channel?.takeIf { it.isNotBlank() }
                        ?: _status.value?.peer?.channelLabel?.takeIf { it.isNotBlank() }
                        ?: "远程"
                    recordTransferHistory(
                        TransferHistoryItem(
                            id = normalized.transferId,
                            name = normalized.name,
                            sizeBytes = normalized.total.toLong(),
                            direction = if (normalized.direction.equals("send", ignoreCase = true)) "send" else "receive",
                            channel = resolvedChannel,
                            path = normalized.savedPath,
                        ),
                    )
                }
            }
        }
    }

    fun isAttached(): Boolean = ::appContext.isInitialized

    fun attachIfNeeded(context: Context) {
        if (!::appContext.isInitialized) {
            attach(context)
        }
    }

    fun attach(context: Context) {
        appContext = context.applicationContext
        NotificationHelper.createChannels(appContext)
        // Load persisted state, clean orphaned staging files, and pre-warm app icons & whitelist off the main thread.
        scope.launch(Dispatchers.IO) {
            cleanTransferStaging(appContext)
            val feedItems = FeedStore.get(appContext).list().filterNot { it.kind == "file" }
            _feed.value = feedItems
            _transferHistory.value = TransferHistoryStore.get(appContext).list()
            val pkgs = buildSet {
                feedItems.mapNotNullTo(this) { it.packageName }
                addAll(AppSettings.get(appContext).notifyWhitelist)
            }
            AppIconCache.preloadPackages(appContext, pkgs)
            AppIconCache.warmUpWhitelistApps(appContext, scope)
        }
    }

    fun localId(): String = runCatching { client?.localId() }.getOrNull().orEmpty()

    fun clientOrNull(): AirLoomClient? = client

    fun trustedPeerHint(): String? = trustedHint

    fun trustedPeerNodeId(): String? = trustedHint

    suspend fun ensureClient(): AirLoomClient {
        client?.let { return it }
        return initMutex.withLock {
            client?.let { return@withLock it }
            withContext(Dispatchers.IO) {
                if (::appContext.isInitialized) NativeContext.initialize(appContext)
                val c = AirLoomClient(buildConfig())
                c.setCallbacks(callbacks)
                client = c
                _started.value = true
                _error.value = null
                runCatching {
                    val prefs = AppSettings.get(appContext)
                    // Always require explicit user confirmation before spending cellular data.
                    c.setAllowMobileDataTransfers(false)
                    c.setBluetoothLimitBytes(prefs.bluetoothLimitBytes.toULong())
                }.onFailure { Log.w(TAG, "transfer-prefs: ${it.message}") }
                refreshStatus()
                BluetoothNearby.start(appContext, scope)
                if (!trustedHint.isNullOrBlank()) {
                    BluetoothNearby.onPeerPaired()
                }
                c
            }
        }
    }

    private fun buildConfig(): FfiConfig {
        val settings = AppSettings.get(appContext)
        val dataDir = File(appContext.filesDir, "airloom").apply { mkdirs() }
        val output = File(settings.downloadRoot).apply { mkdirs() }
        val outputDir = if (output.isDirectory) output else File(appContext.filesDir, "received").apply { mkdirs() }
        val roots = buildList {
            fun add(id: String, dir: File) {
                if (dir.isDirectory) add(FfiRoot(id, dir.absolutePath))
            }
            val ext = Environment.getExternalStorageDirectory()
            add("download", File(ext, "Download"))
            add("pictures", File(ext, "Pictures"))
            add("documents", File(ext, "Documents"))
            add("storage", ext)
            add("files", appContext.getExternalFilesDir(null) ?: appContext.filesDir)
            add("share", transferStagingDir(appContext))
        }.ifEmpty { listOf(FfiRoot("files", appContext.filesDir.absolutePath)) }

        val relay = settings.relayUrls
            .split('\n', ',', ' ')
            .map { it.trim() }
            .filter { it.startsWith("https://") || it.startsWith("http://") }
            .ifEmpty { null }

        return FfiConfig(
            dataDir = dataDir.absolutePath,
            deviceName = settings.deviceName,
            roots = roots,
            relayUrls = relay,
            outputDir = outputDir.absolutePath,
        )
    }

    fun refreshStatus() {
        val c = client ?: return
        runCatching { c.status() }.onSuccess { _status.value = it }.onFailure { Log.w(TAG, "status: ${it.message}") }
        runCatching { c.trustedPeers() }.onSuccess { peers ->
            trustedHint = peers.firstOrNull()?.nodeId
            _trustedPeerName.value = peers.firstOrNull()?.deviceName
        }
        runCatching { c.transfers() }.onSuccess { list ->
            _transfers.value = list.filter { it.state == "active" || it.state == "paused" || it.state == "failed" }
        }
    }

    fun transferStagingDir(context: Context): File =
        File(context.cacheDir, "transfer_staging").apply { mkdirs() }

    /** Clears orphaned staged files on cold start (never touches clipboard images). */
    fun cleanTransferStaging(context: Context) {
        runCatching {
            File(context.cacheDir, "transfer_staging").deleteRecursively()
            File(context.cacheDir, "share").deleteRecursively()
            transferStagingDir(context)
        }
    }

    fun deleteStagedFile(rel: String) {
        if (!::appContext.isInitialized || rel.isBlank()) return
        runCatching {
            val file = File(transferStagingDir(appContext), rel)
            if (file.exists()) file.delete()
        }
    }

    fun addFeed(item: FeedItem) {
        if (item.kind == "file") return
        val current = _feed.value
        _feed.value = listOf(item) + current.take(99)
        scope.launch(Dispatchers.IO) {
            FeedStore.get(appContext).add(item)
            _feed.value = FeedStore.get(appContext).list().filterNot { it.kind == "file" }
        }
    }

    fun recordTransferHistory(item: TransferHistoryItem) {
        if (!::appContext.isInitialized) return
        val optimistic = listOf(item) + _transferHistory.value.filterNot { it.id == item.id }.take(199)
        _transferHistory.value = optimistic
        scope.launch(Dispatchers.IO) {
            _transferHistory.value = TransferHistoryStore.get(appContext).upsert(item)
        }
    }

    fun clearTransferHistory() {
        _transferHistory.value = emptyList()
        if (!::appContext.isInitialized) return
        scope.launch(Dispatchers.IO) {
            TransferHistoryStore.get(appContext).clear()
        }
    }

    fun sendOrQueueNotification(
        packageName: String,
        appName: String,
        title: String,
        body: String,
        iconPng: ByteArray?,
        images: List<FfiNotificationImage>,
        postedMs: Long,
    ) {
        val item = QueuedNotification(
            ts = System.currentTimeMillis(),
            packageName = packageName,
            appName = appName,
            title = title,
            body = body,
            iconPng = iconPng,
            images = images,
            postedMs = postedMs,
        )
        if (!isOnline()) {
            enqueueNotification(item)
            return
        }
        scope.launch(Dispatchers.IO) {
            flushPendingNotificationsLocked()
            val sent = runCatching {
                ensureClient().sendNotification(
                    item.packageName,
                    item.appName,
                    item.title,
                    item.body,
                    item.iconPng,
                    item.images,
                    item.postedMs.toULong(),
                )
            }.isSuccess
            if (!sent) {
                enqueueNotification(item)
            }
        }
    }

    private fun enqueueNotification(item: QueuedNotification) {
        val now = System.currentTimeMillis()
        synchronized(notifyQueueLock) {
            while (pendingNotifications.isNotEmpty() &&
                now - pendingNotifications.first().ts > NOTIFY_BACKFILL_TTL_MS
            ) {
                pendingNotifications.removeFirst()
            }
            pendingNotifications.addLast(item)
            while (pendingNotifications.size > NOTIFY_BACKFILL_CAP) {
                pendingNotifications.removeFirst()
            }
        }
    }

    private fun flushPendingNotifications() {
        scope.launch(Dispatchers.IO) {
            flushPendingNotificationsLocked()
        }
    }

    private suspend fun flushPendingNotificationsLocked() {
        if (!isOnline()) return
        val client = runCatching { ensureClient() }.getOrNull() ?: return
        val batch = mutableListOf<QueuedNotification>()
        val now = System.currentTimeMillis()
        synchronized(notifyQueueLock) {
            while (pendingNotifications.isNotEmpty()) {
                val head = pendingNotifications.removeFirst()
                if (now - head.ts <= NOTIFY_BACKFILL_TTL_MS) {
                    batch.add(head)
                }
            }
        }
        if (batch.isEmpty()) return
        for (idx in batch.indices) {
            val item = batch[idx]
            val ok = runCatching {
                client.sendNotification(
                    item.packageName,
                    item.appName,
                    item.title,
                    item.body,
                    item.iconPng,
                    item.images,
                    item.postedMs.toULong(),
                )
            }.isSuccess
            if (!ok) {
                synchronized(notifyQueueLock) {
                    for (restIdx in (batch.size - 1) downTo idx) {
                        pendingNotifications.addFirst(batch[restIdx])
                    }
                }
                break
            }
        }
    }

    fun openReceivedFile(context: Context, item: TransferHistoryItem): String? {
        val rawPath = item.path?.takeIf { it.isNotBlank() }
        val file = rawPath?.let(::File)?.takeIf { it.exists() && it.isFile }
            ?: return "原文件已不存在或被移动"
        return launchFileWithSystem(context, file)
    }

    fun resumePendingApkInstall(context: Context): String? {
        val path = pendingInstallApkPath ?: return null
        if (!context.packageManager.canRequestPackageInstalls()) return null
        pendingInstallApkPath = null
        val file = File(path)
        if (!file.exists() || !file.isFile) return "原文件已不存在或被移动"
        return launchApkInstaller(context, file)
    }

    private fun launchFileWithSystem(context: Context, file: File): String? {
        if (file.extension.equals("apk", ignoreCase = true)) {
            if (!context.packageManager.canRequestPackageInstalls()) {
                pendingInstallApkPath = file.absolutePath
                val settingsIntent = Intent(
                    Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:${context.packageName}"),
                ).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                runCatching { context.startActivity(settingsIntent) }
                return "请先允许 AirLoom 安装未知应用，授权返回后将自动继续安装"
            }
            return launchApkInstaller(context, file)
        }

        val uri = runCatching {
            FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
        }.getOrElse {
            return "无法访问该文件：${it.message}"
        }
        val ext = file.extension.lowercase()
        val mime = ext.takeIf { it.isNotEmpty() }?.let {
            MimeTypeMap.getSingleton().getMimeTypeFromExtension(it)
        } ?: "*/*"

        val specificOk = startChooser(context, uri, mime)
        if (specificOk) return null
        if (mime != "*/*" && startChooser(context, uri, "*/*")) {
            return null
        }
        return "没有找到可打开此文件的应用"
    }

    private fun launchApkInstaller(context: Context, file: File): String? {
        val uri = runCatching {
            FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
        }.getOrElse {
            return "无法读取安装包：${it.message}"
        }
        val intent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, "application/vnd.android.package-archive")
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        return runCatching {
            context.startActivity(intent)
            null
        }.getOrElse {
            "拉起系统安装器失败，请手动到下载目录安装"
        }
    }

    private fun startChooser(context: Context, uri: Uri, mime: String): Boolean = runCatching {
        val viewIntent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, mime)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        val chooser = Intent.createChooser(viewIntent, "打开方式").apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(chooser)
        true
    }.getOrDefault(false)

    fun togglePinFeed(id: String): Boolean {
        var nextPinned = false
        val current = _feed.value.map { item ->
            if (item.id == id) {
                nextPinned = !item.pinned
                item.copy(
                    pinned = nextPinned,
                    pinnedAt = if (nextPinned) System.currentTimeMillis() else 0L,
                )
            } else {
                item
            }
        }
        _feed.value = current.sortedWith(
            compareByDescending<FeedItem> { it.pinned }
                .thenByDescending { if (it.pinned) it.pinnedAt else it.ts },
        )
        if (::appContext.isInitialized) {
            scope.launch(Dispatchers.IO) {
                FeedStore.get(appContext).togglePin(id)
                _feed.value = FeedStore.get(appContext).list().filterNot { it.kind == "file" }
            }
        }
        return nextPinned
    }

    /** Drops one feed row and deletes its underlying local/MediaStore image when swiped away. */
    fun removeFeed(id: String) {
        val target = _feed.value.firstOrNull { it.id == id }
        _feed.value = _feed.value.filterNot { it.id == id }
        scope.launch(Dispatchers.IO) {
            val resolved = target ?: FeedStore.get(appContext).list().firstOrNull { it.id == id }
            FeedStore.get(appContext).remove(id)
            val mediaPath = resolved?.path?.takeIf { it.isNotBlank() } ?: return@launch
            val isImageFeed = resolved.kind == "clipboard" || resolved.title == "收到图片"
            if (!isImageFeed) return@launch
            runCatching {
                if (mediaPath.startsWith("content://")) {
                    appContext.contentResolver.delete(Uri.parse(mediaPath), null, null)
                } else {
                    val file = File(mediaPath)
                    if (file.isFile) file.delete()
                }
            }
        }
    }

    fun clearFeed() {
        _feed.value = emptyList()
        scope.launch(Dispatchers.IO) {
            FeedStore.get(appContext).clear()
        }
    }

    private fun refreshMedia(path: String) {
        runCatching {
            val file = File(path)
            if (file.exists()) {
                android.media.MediaScannerConnection.scanFile(
                    appContext,
                    arrayOf(path),
                    null,
                    null,
                )
            }
        }
    }

    // -- Core operations (suspend wrappers) ------------------------------------------------

    suspend fun pairing(): FfiPairing {
        val p = ensureClient().pairing()
        _pairing.value = p
        return p
    }

    suspend fun refreshPairing(): FfiPairing {
        val p = ensureClient().refreshPairing()
        _pairing.value = p
        return p
    }

    suspend fun pairWithText(text: String): FfiPairResult {
        val result = ensureClient().pairWithText(text)
        refreshStatus()
        return result
    }

    /** Live device name update: pushes the new name to the core and peers at once. */
    suspend fun renameDevice(name: String): Result<Unit> = runCatching {
        ensureClient().setDeviceName(name.trim())
        refreshStatus()
    }

    /** One-time pairing code expected from the PC's bootstrap frame. */
    suspend fun setPairingCode(code: String) {
        ensureClient().setPairingCode(code.trim())
    }

    fun clearPairingCode() {
        runCatching { clientOrNull()?.clearPairingCode() }
    }

    /** Current 10-byte BLE pairing marker, or null when no code is active. */
    fun pairingMarkerNow(): ByteArray? =
        runCatching { clientOrNull()?.pairingMarkerNow() }.getOrNull()

    suspend fun reconnect(): Boolean {
        val result = ensureClient().reconnect()
        refreshStatus()
        return result
    }

    suspend fun manualReconnect(): Boolean {
        val c = ensureClient()
        val result = c.reconnect()
        refreshStatus()
        return result
    }

    fun triggerFastReconnect() {
        scope.launch {
            runCatching { clientOrNull()?.triggerReconnect() }
            BluetoothNearby.onAppForeground()
        }
    }

    suspend fun forgetPeer(nodeId: String): Boolean {
        val removed = ensureClient().forgetPeer(nodeId)
        refreshStatus()
        return removed
    }

    suspend fun trustedPeers() = ensureClient().trustedPeers()

    suspend fun remoteRoots(): List<FfiRemoteRoot> = ensureClient().remoteRoots()

    suspend fun listDir(root: String, rel: String): List<FfiEntry> = ensureClient().listRemoteDir(root, rel)

    suspend fun thumbnail(root: String, rel: String): ByteArray = ensureClient().requestThumbnail(root, rel)

    suspend fun download(root: String, rel: String, destRel: String): String =
        withContext(Dispatchers.IO) { ensureClient().fetchFile(root, rel, destRel) }

    suspend fun downloadOverRelay(root: String, rel: String, destRel: String): String =
        withContext(Dispatchers.IO) {
            _relayTransferActive.value = true
            try {
                ensureClient().fetchFileOverRelay(root, rel, destRel)
            } finally {
                _relayTransferActive.value = false
            }
        }

    suspend fun notifyNetworkChange() {
        runCatching {
            val c = ensureClient()
            c.triggerReconnect()
            c.notifyNetworkChange()
        }
        refreshStatus()
    }

    suspend fun onNetworkAvailable() {
        runCatching {
            val c = ensureClient()
            c.triggerReconnect()
            c.notifyNetworkChange()
        }
        refreshStatus()
    }

    suspend fun onNetworkLost() {
        runCatching { ensureClient().disconnectIroh() }
        refreshStatus()
    }

    fun cancelWfdWait() {
        _wfdWaiting.value = false
        runCatching { clientOrNull()?.cancelWfdWait() }
        NearbyLink.cancelWait()
    }

    fun sendBtWake() {
        scope.launch {
            runCatching { ensureClient().sendBtWake() }
        }
    }

    suspend fun deleteRemote(root: String, rel: String) {
        ensureClient().deleteRemote(root, rel)
    }

    suspend fun upload(root: String, rel: String): String =
        withContext(Dispatchers.IO) { ensureClient().pushFile(root, rel) }

    /** Explicit metered-relay retry after the zero-traffic valve refused a send. */
    suspend fun uploadOverRelay(root: String, rel: String): String =
        withContext(Dispatchers.IO) {
            _relayTransferActive.value = true
            try {
                ensureClient().pushFileOverRelay(root, rel)
            } finally {
                _relayTransferActive.value = false
            }
        }

    fun setBluetoothLimitMb(mb: Int) {
        val clamped = mb.coerceIn(0, 10)
        if (::appContext.isInitialized) {
            AppSettings.get(appContext).bluetoothLimitMb = clamped
        }
        runCatching { clientOrNull()?.setBluetoothLimitBytes((clamped.toLong() * 1024L * 1024L).toULong()) }
    }

    fun bluetoothLimitBytes(): Long =
        if (::appContext.isInitialized) AppSettings.get(appContext).bluetoothLimitBytes else 5L * 1024L * 1024L

    suspend fun controlTransfer(transferId: String, action: FfiTransferAction) {
        when (action) {
            FfiTransferAction.PAUSE -> {
                pausedTransferIds.add(transferId)
                _transfers.value = _transfers.value.map {
                    if (it.transferId == transferId && it.state == "active") it.copy(state = "paused") else it
                }
            }
            FfiTransferAction.RESUME -> {
                pausedTransferIds.remove(transferId)
                _transfers.value = _transfers.value.map {
                    if (it.transferId == transferId && it.state == "paused") it.copy(state = "active") else it
                }
            }
            FfiTransferAction.CANCEL -> {
                pausedTransferIds.remove(transferId)
                cancelledTransferIds.add(transferId)
            }
        }
        withContext(Dispatchers.IO) { ensureClient().controlTransfer(transferId, action) }
    }

    /** Removes a finished/failed row without touching the core transfer. */
    fun dismissTransfer(transferId: String) {
        transferDismissJobs.remove(transferId)?.cancel()
        cancelledTransferIds.remove(transferId)
        _transfers.value = _transfers.value.filterNot { it.transferId == transferId }
    }

    /** Clears stale terminal transfer cards matching the same file name before re-transferring. */
    fun clearTerminalTransfersFor(name: String) {
        val removed = _transfers.value.filter {
            it.name == name && it.state != "active" && it.state != "paused"
        }.map { it.transferId }
        if (removed.isEmpty()) return
        removed.forEach { id ->
            transferDismissJobs.remove(id)?.cancel()
            cancelledTransferIds.remove(id)
        }
        _transfers.value = _transfers.value.filterNot { it.transferId in removed }
    }

    private fun isCancellationMessage(rawMessage: String?): Boolean {
        val raw = rawMessage.orEmpty()
        return raw.contains("operation cancelled", ignoreCase = true) ||
            raw.contains("已取消", ignoreCase = true)
    }

    fun isCancellation(failure: Throwable): Boolean =
        isCancellationMessage(failure.message)

    /** True when the core's zero-traffic valve refused a large send. */
    fun isZeroTrafficBlock(failure: Throwable): Boolean {
        val raw = failure.message.orEmpty()
        return raw.contains("WFD_ZERO_TRAFFIC_TIMEOUT", ignoreCase = true) ||
            raw.contains("WFD_UNSUPPORTED", ignoreCase = true)
    }

    /** Human text after the valve code, localized to Chinese. */
    fun zeroTrafficReason(failure: Throwable): String {
        val raw = failure.message.orEmpty().trim().removePrefix("msg=").trim()
        if (raw.isNotEmpty()) Log.w(TAG, "zero-traffic valve detail: $raw")
        return zeroTrafficDetail(raw)
    }

    /**
     * Detail that follows the valve code. Translates internal English reasons
     * to natural Chinese while preserving explicit Chinese prompts.
     */
    private fun zeroTrafficDetail(raw: String): String {
        val code = when {
            raw.contains("WFD_ZERO_TRAFFIC_TIMEOUT", ignoreCase = true) -> "WFD_ZERO_TRAFFIC_TIMEOUT"
            raw.contains("WFD_UNSUPPORTED", ignoreCase = true) -> "WFD_UNSUPPORTED"
            else -> return ZERO_TRAFFIC_FALLBACK
        }
        val at = raw.indexOf(code, ignoreCase = true)
        val detail = raw.substring(at + code.length)
            .trim()
            .removePrefix(":")
            .trim()
        if (detail.isBlank()) return ZERO_TRAFFIC_FALLBACK
        return translateKnownDetail(detail)
            ?: if (containsCjk(detail)) detail else ZERO_TRAFFIC_FALLBACK
    }

    fun transferErrorMessage(transfer: FfiTransfer): String {
        if (transfer.state.equals("cancelled", ignoreCase = true)) return "已取消"
        val raw = transfer.error
        if (raw.isNullOrBlank()) return "传输中断，请重试"
        return if (isCancellationMessage(raw)) {
            "已取消"
        } else {
            friendlyMessage(raw, log = false)
        }
    }

    suspend fun exportLogs(): String = ensureClient().exportLogs()

    suspend fun shutdown() {
        BluetoothNearby.stop()
        runCatching { client?.shutdown() }
        client = null
        _started.value = false
    }

    // -- Local clipboard ingress ------------------------------------------------------------

    fun sendLocalClipboardText(text: String) {
        scope.launch {
            runCatching {
                val c = ensureClient()
                if (c.status().peer?.online == true) c.sendClipboardText(text)
            }.onFailure { Log.d(TAG, "clipboard text not sent: ${it.message}") }
        }
    }

    fun sendLocalClipboardImage(bytes: ByteArray, format: String) {
        scope.launch {
            runCatching {
                val c = ensureClient()
                if (c.status().peer?.online == true) {
                    c.sendClipboardImage(bytes, format, FfiImageTarget.CLIPBOARD, null)
                }
            }.onFailure { Log.d(TAG, "clipboard image not sent: ${it.message}") }
        }
    }

    fun isOnline(): Boolean = _status.value?.peer?.online == true

    fun exceptionMessage(t: Throwable): String =
        friendlyMessage(t.message)

    private fun containsCjk(text: String): Boolean =
        text.any { ch -> ch in '\u4e00'..'\u9fff' }

    private fun translateKnownDetail(raw: String): String? = when {
        raw.contains("operation cancelled", ignoreCase = true) -> "已取消"
        raw.contains("Wi-Fi Direct dropped mid-transfer", ignoreCase = true) ||
            raw.contains("Wi-Fi Direct dropped mid-download", ignoreCase = true) ||
            raw.contains("Wi-Fi Direct transfer interrupted", ignoreCase = true) ||
            raw.contains("Wi-Fi Direct download interrupted", ignoreCase = true) ||
            raw.contains("Wi-Fi Direct request interrupted", ignoreCase = true) ->
            "直连通道意外中断"
        raw.contains("idle timeout", ignoreCase = true) -> "连接等待超时"
        raw.contains("Wi-Fi Direct join timeout", ignoreCase = true) ->
            "手机加入 P2P 组超时，请确认手机 Wi-Fi 已开启"
        raw.contains("nearby Wi-Fi permission missing", ignoreCase = true) ->
            "缺少附近设备权限，无法建立直连"
        raw.contains("Wi-Fi Direct service unavailable", ignoreCase = true) ->
            "当前设备不支持 Wi-Fi Direct"
        raw.contains("no direct network", ignoreCase = true) -> "未找到直连网络"
        raw.contains("Wi-Fi Direct", ignoreCase = true) && !containsCjk(raw) -> "直连通道意外中断"
        raw.contains("file not found", ignoreCase = true) ||
            raw.contains("whitelisted root", ignoreCase = true) ->
            "文件已被移动或不在可访问目录"
        raw.contains("source ended early", ignoreCase = true) ||
            raw.contains("chunk hash mismatch", ignoreCase = true) ||
            raw.contains("incomplete transfer", ignoreCase = true) ||
            raw.contains("chunk exceeds", ignoreCase = true) ->
            "文件传输不完整，请重试"
        raw.contains("no active peer session", ignoreCase = true) -> "当前未连接电脑"
        raw.contains("peer rejected", ignoreCase = true) ||
            raw.contains("rejected file", ignoreCase = true) -> "对方拒绝接收该文件"
        raw.contains("connection lost", ignoreCase = true) ||
            raw.contains("connection closed", ignoreCase = true) ||
            raw.contains("connection reset", ignoreCase = true) ||
            raw.contains("broken pipe", ignoreCase = true) ||
            raw.contains("stream closed", ignoreCase = true) ||
            raw.contains("channel closed", ignoreCase = true) ||
            raw.contains("unexpected eof", ignoreCase = true) -> "传输连接意外中断"
        raw.contains("network is unreachable", ignoreCase = true) ||
            raw.contains("host unreachable", ignoreCase = true) -> "网络不可达，请检查网络连接"
        raw.contains("unauthorized peer", ignoreCase = true) -> "设备未配对或权限校验失败"
        raw.contains("timed out", ignoreCase = true) ||
            raw.contains("timeout", ignoreCase = true) ->
            "连接等待超时"
        else -> null
    }

    private fun friendlyMessage(rawMessage: String?, log: Boolean = true): String {
        val raw = rawMessage
            ?.trim()
            ?.removePrefix("msg=")
            ?.trim()
            .orEmpty()
        if (log && raw.isNotEmpty()) Log.w(TAG, "core error: $raw")
        if (raw.contains("WFD_ZERO_TRAFFIC_TIMEOUT", ignoreCase = true) ||
            raw.contains("WFD_UNSUPPORTED", ignoreCase = true)
        ) {
            return zeroTrafficDetail(raw)
        }
        return translateKnownDetail(raw) ?: if (containsCjk(raw)) raw else "操作失败，请重试"
    }
}
