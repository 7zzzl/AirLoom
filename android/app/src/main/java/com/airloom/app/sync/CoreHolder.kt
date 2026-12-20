package com.airloom.app.sync

import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.util.Base64
import android.provider.MediaStore
import android.util.Log
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import com.airloom.app.NativeContext
import com.airloom.app.data.AppSettings
import com.airloom.app.data.FeedItem
import com.airloom.app.data.FeedStore
import com.airloom.app.data.TransferHistoryItem
import com.airloom.app.data.TransferHistoryStore
import com.airloom.app.util.SystemSettingsNavigator
import com.airloom.app.util.humanSize
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import uniffi.airloom_core.AirLoomCallbacks
import uniffi.airloom_core.AirLoomClient
import uniffi.airloom_core.FfiClipboardItem
import uniffi.airloom_core.FfiConfig
import uniffi.airloom_core.FfiEntry
import uniffi.airloom_core.FfiImagePreview
import uniffi.airloom_core.FfiImageTarget
import uniffi.airloom_core.FfiTextPreview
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
import java.io.ByteArrayOutputStream
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

/**
 * Process-wide owner of the Rust core.
 *
 * One `AirLoomClient` per process; the background bootstrap, quick settings
 * proxies and the Compose UI share it. All callbacks land on background
 * threads, so every side effect is marshalled onto [scope].
 */
data class ExternalClipboardReceipt(val sentImmediately: Boolean, val msgId: String)

object CoreHolder {
    private const val TAG = "AirLoomCore"

    /** Shown when the core's zero-traffic refusal carries no detail text. */
    private const val ZERO_TRAFFIC_FALLBACK = "跨网直连未就绪，已暂停本次发送以避免消耗移动数据"
    private const val CLIPBOARD_IMAGE_PREVIEW_MAX_EDGE = 1600
    private const val CLIPBOARD_IMAGE_PREVIEW_QUALITY = 86

    // Core callbacks and fire-and-forget FFI work may block on native locks or
    // disk I/O, so keep them on the IO pool instead of the CPU/default pool.
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val initMutex = Mutex()
    private val foregroundMutex = Mutex()
    private val queueFlushMutex = Mutex()
    private var client: AirLoomClient? = null
    @Volatile private var appForegroundRequested: Boolean = false
    @Volatile private var backgroundServiceActive: Boolean = false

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
    /** Local UI token for a user-chosen Wi-Fi Direct wait before the core wait begins. */
    private val wfdWaitEpoch = AtomicLong(0L)

    private val _relayTransferActive = MutableStateFlow(false)
    val relayTransferActive: StateFlow<Boolean> = _relayTransferActive.asStateFlow()

    // Link-facing UI consumes only this snapshot. Its immutable link copy is
    // derived once, so the top capsule, card title and relay hint cannot come
    // from different callback moments or from different guessing rules.
    val uiState: StateFlow<UiState> = combine(
        _status,
        _transfers,
        _wfdWaiting,
        _relayTransferActive,
    ) { status, transfers, waiting, relayActive ->
        UiState(
            status = status,
            transfers = transfers,
            wfdWaiting = waiting,
            relayTransferActive = relayActive,
        )
    }.stateIn(scope, SharingStarted.Eagerly, UiState())

    private val statusSampleLock = Any()

    private val transferDismissJobs = ConcurrentHashMap<String, Job>()
    private val cancelledTransferIds = ConcurrentHashMap.newKeySet<String>()
    private val pausedTransferIds = ConcurrentHashMap.newKeySet<String>()
    // 所有传输状态变更都在这把锁内完成，回调与状态刷新不再互相覆盖。
    private val transferLock = Any()
    // 回调线程只负责入队；单一消费者按到达顺序处理，避免并发乱序回滚进度。
    private val transferUpdates = Channel<FfiTransfer>(Channel.UNLIMITED)
    private val clipboardFeedLock = Any()

    private val notifyFlushMutex = Mutex()
    // B25: at most one notification-flush coroutine is alive. Requests that
    // arrive while a pass is running only set a single follow-up pass, so a
    // notification storm cannot pile up coroutines behind notifyFlushMutex.
    private val notifyFlushLock = Any()
    private var notifyFlushJob: Job? = null
    private var notifyFlushAgain = false
    private var notifyFlushAgainAllowForeground = false
    private val tempClipboardLock = Any()
    private val tempClipboardIds = mutableSetOf<String>()
    @Volatile private var tempClipboardDeadline: Long = 0L
    private var tempClipboardJob: Job? = null

    @Volatile
    private var pendingInstallApkPath: String? = null

    init {
        scope.launch {
            for (update in transferUpdates) {
                try {
                    processTransferUpdate(update)
                } catch (failure: Throwable) {
                    Log.w(TAG, "transfer update: ${failure.message}")
                }
            }
        }
    }

    private val callbacks = object : AirLoomCallbacks {
        override fun onPeerState(peer: FfiPeer?) {
            scope.launch {
                if (peer != null) {
                    BluetoothNearby.onPeerPaired()
                }
                // Never patch only peer/channel fields onto an older FfiStatus:
                // router flags and peer.online would belong to different locks.
                // Re-sample the whole atomic Rust snapshot instead.
                refreshStatus()
                if (peer?.online == true) {
                    // Notifications replay on near-field reconnect or while the
                    // user has the app open. Clipboard backlog may also replay
                    // while the app is foreground.
                    if (isNearFieldOnline() || appForegroundRequested) {
                        flushPendingNotifications(allowForeground = true)
                    }
                    if (!BluetoothNearby.isConnected()) {
                        BluetoothNearby.onIrohOnlineWake()
                    }
                    if (isNearFieldOnline() || appForegroundRequested) {
                        flushOfflineQueue()
                    }
                }
            }
        }

        override fun onClipboardText(text: String) {
            scope.launch {
                ClipboardBridge.writeRemoteText(appContext, text)
                addClipboardFeed(
                    FeedItem(
                        kind = "clipboard",
                        title = "来自电脑的剪贴板",
                        text = text,
                        source = "desktop",
                    ),
                    clipboardContentKey(text, null),
                )
            }
        }

        override fun onClipboardBatch(texts: List<String>, finalChunk: Boolean) {
            if (texts.isEmpty()) return
            scope.launch {
                for (text in texts) {
                    if (text.isEmpty()) continue
                    ClipboardBridge.writeRemoteText(appContext, text)
                    addClipboardFeed(
                        FeedItem(
                            kind = "clipboard",
                            title = "来自电脑的剪贴板",
                            text = text,
                            source = "desktop",
                        ),
                        clipboardContentKey(text, null),
                    )
                }
            }
        }

        override fun onClipboardAck(msgIds: List<String>) {
            if (msgIds.isEmpty()) return
            scope.launch {
                if (::appContext.isInitialized) {
                    OfflineClipboardQueue.removeAcked(appContext, msgIds)
                }
                synchronized(tempClipboardLock) {
                    tempClipboardIds.removeAll(msgIds.toSet())
                }
                flushOfflineQueue()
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
                    val dims = imageDimensions(bytes)
                    addClipboardFeed(
                        FeedItem(
                            kind = "clipboard",
                            title = "来自电脑的原图",
                            text = null,
                            path = savedUri,
                            source = "desktop",
                            preview = imagePreviewDataUrl(bytes),
                            width = dims.first,
                            height = dims.second,
                        ),
                        clipboardContentKey(null, bytes),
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
            if (connected) {
                flushPendingNotifications()
                flushOfflineQueue()
            }
        }

        override fun onWifiDirectOffer(offer: FfiWifiDirectOffer) {
            NearbyLink.onWifiDirectOffer(offer)
        }

        override fun onWfdChunk(data: ByteArray) {
            NearbyLink.onWfdChunk(data)
        }

        override fun onWifiDirectPrepare() {
            // Never block the Rust callback thread: the whole P2P setup runs on IO.
            NearbyLink.onWifiDirectPrepare()
        }

        override fun onWifiDirectStop(reason: String) {
            NearbyLink.onWifiDirectStop(reason)
        }

        override fun onWifiDirectPeerAbort(reason: String) {
            NearbyLink.onWifiDirectPeerAbort(reason)
        }

        override fun onWfdWaiting(waiting: Boolean) {
            _wfdWaiting.value = waiting
        }

        override fun onWfdHashActivity() {
            // Runs only while hash_file_with_progress had real forward progress.
            // The Kotlin timer still tears down a quiet/abandoned tunnel normally.
            NearbyLink.touchWfdForCore()
        }

        override fun onTransfer(update: FfiTransfer) {
            transferUpdates.trySend(update)
        }
    }

    private fun isActiveTransferState(state: String?): Boolean =
        state.equals("active", ignoreCase = true) || state.equals("paused", ignoreCase = true)

    private fun isTerminalTransferState(state: String?): Boolean =
        state.equals("completed", ignoreCase = true) ||
            state.equals("failed", ignoreCase = true) ||
            state.equals("cancelled", ignoreCase = true)

    private fun isTrackedTransferState(state: String?): Boolean =
        isActiveTransferState(state) || isTerminalTransferState(state)

    private fun processTransferUpdate(update: FfiTransfer) {
        var completedTransfer: FfiTransfer? = null
        var touchAfterTransfer = false
        var releaseAfterTransfer = false
        synchronized(transferLock) {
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
            // 终态已落定后，忽略迟到的 active/paused 进度，避免完成提示被回滚成进行中。
            if (existing != null && isTerminalTransferState(existing.state) &&
                isActiveTransferState(normalized.state)
            ) {
                return
            }
            if (existing?.state.equals("cancelled", ignoreCase = true) &&
                normalized.state.equals("failed", ignoreCase = true)
            ) {
                return
            }
            if (pausedTransferIds.contains(normalized.transferId) &&
                normalized.state.equals("active", ignoreCase = true)
            ) {
                // 丢弃 core 暂停生效前缓冲的进度回调。
                return
            }
            // 同状态进度不允许回退，防止不同线程回调乱序导致进度条跳动。
            val effective = if (existing != null && !isTerminalTransferState(existing.state) &&
                normalized.state.equals(existing.state, ignoreCase = true) &&
                normalized.transferred.toLong() < existing.transferred.toLong()
            ) {
                existing
            } else {
                normalized
            }
            if (isActiveTransferState(effective.state)) {
                transferDismissJobs.remove(effective.transferId)?.cancel()
                val staleIds = current.filter {
                    it.transferId != effective.transferId &&
                        it.name == effective.name &&
                        !isActiveTransferState(it.state)
                }.map { it.transferId }
                if (staleIds.isNotEmpty()) {
                    staleIds.forEach { transferDismissJobs.remove(it)?.cancel() }
                    current.removeAll { it.transferId in staleIds }
                }
            }
            val index = current.indexOfFirst { it.transferId == effective.transferId }
            if (index >= 0) current[index] = effective else current.add(effective)
            val retained = current.filter { isTrackedTransferState(it.state) }
            _transfers.value = retained.toList()
            if (isTerminalTransferState(effective.state)) {
                pausedTransferIds.remove(effective.transferId)
                val stillRunning = retained.any { isActiveTransferState(it.state) }
                if (!stillRunning) {
                    if (effective.state == "completed") touchAfterTransfer = true else releaseAfterTransfer = true
                }
                val autoHideMs = if (effective.state == "failed") 5_000L else 3_000L
                val transferId = effective.transferId
                transferDismissJobs.remove(transferId)?.cancel()
                transferDismissJobs[transferId] = scope.launch {
                    delay(autoHideMs)
                    transferDismissJobs.remove(transferId)
                    synchronized(transferLock) {
                        _transfers.value = _transfers.value.filterNot { it.transferId == transferId }
                        cancelledTransferIds.remove(transferId)
                    }
                }
            }
            if (effective.state == "completed") completedTransfer = effective
        }
        if (touchAfterTransfer) NearbyLink.touchAfterTransfer()
        if (releaseAfterTransfer) NearbyLink.releaseAfterTransfer()
        completedTransfer?.let { normalized ->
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

    /** Called by [BluetoothNearby] when an RFCOMM socket write fails. */
    fun reportBluetoothIoFailure() {
        runCatching { clientOrNull()?.btNoteIoFailure() }
    }

    fun isAttached(): Boolean = ::appContext.isInitialized

    fun attachIfNeeded(context: Context) {
        if (!::appContext.isInitialized) {
            attach(context)
        }
    }

    fun attach(context: Context) {
        appContext = context.applicationContext
        NotificationHelper.cleanupLegacyChannels(appContext)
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

    /** Android hosts the P2P group so it can request the 5 GHz band. */
    fun createWifiDirectOffer(hostIp: String, port: Int): FfiWifiDirectOffer? =
        runCatching { clientOrNull()?.createWifiDirectOffer(hostIp, port.toUShort()) }.getOrNull()

    fun updateWifiDirectOffer(offer: FfiWifiDirectOffer) {
        runCatching { clientOrNull()?.updateWifiDirectOffer(offer) }
            .onFailure { Log.w(TAG, "wfd offer update: ${it.message}") }
    }

    fun publishWifiDirectOffer(offer: FfiWifiDirectOffer): Boolean =
        runCatching { clientOrNull()?.publishWifiDirectOffer(offer) ?: false }.getOrDefault(false)

    fun clearWifiDirectOffer() {
        runCatching { clientOrNull()?.clearWifiDirectOffer() }
    }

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
                // Android always hosts the P2P group (5 GHz preference lives here).
                runCatching { c.setWifiDirectHostMode(true) }
                    .onFailure { Log.w(TAG, "wifi-direct host mode: ${it.message}") }
                client = c
                _started.value = true
                _error.value = null
                runCatching { c.setAppForeground(appForegroundRequested) }
                    .onFailure { Log.w(TAG, "foreground-policy: ${it.message}") }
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
        // Serialize sample+publication. Status callbacks may run on several IO
        // threads; without this lock an older sample could overwrite a newer one.
        synchronized(statusSampleLock) {
            runCatching { c.status() }
                .onSuccess { _status.value = it }
                .onFailure { Log.w(TAG, "status: ${it.message}") }
        }
        runCatching { c.trustedPeers() }.onSuccess { peers ->
            trustedHint = peers.firstOrNull()?.nodeId
            _trustedPeerName.value = peers.firstOrNull()?.deviceName
        }
        runCatching { c.transfers() }.onSuccess { list ->
            // 只合并 core 正在进行的传输，绝不整表覆盖或删除本地已有条目：
            // 状态采样可能落后于进度回调，直接替换会把活跃传输短暂刷空导致悬浮条闪烁。
            synchronized(transferLock) {
                val merged = _transfers.value.toMutableList()
                for (snapshot in list) {
                    if (!isActiveTransferState(snapshot.state)) continue
                    val index = merged.indexOfFirst { it.transferId == snapshot.transferId }
                    if (index < 0) {
                        merged.add(snapshot)
                        continue
                    }
                    val local = merged[index]
                    if (isTerminalTransferState(local.state)) continue
                    val state = if (pausedTransferIds.contains(snapshot.transferId) &&
                        snapshot.state.equals("active", ignoreCase = true)
                    ) {
                        "paused"
                    } else {
                        snapshot.state
                    }
                    merged[index] = if (snapshot.transferred.toLong() < local.transferred.toLong()) {
                        local.copy(
                            state = state,
                            phase = snapshot.phase?.takeIf { it.isNotBlank() } ?: local.phase,
                        )
                    } else {
                        snapshot.copy(state = state)
                    }
                }
                _transfers.value = merged.toList()
            }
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
        val normalized = item.copy(pinned = false, pinnedAt = 0L)
        val current = _feed.value.filterNot { it.id == normalized.id }
        _feed.value = (listOf(normalized) + current).sortedByDescending { it.ts }.take(99)
        scope.launch(Dispatchers.IO) {
            FeedStore.get(appContext).add(normalized)
            _feed.value = FeedStore.get(appContext).list().filterNot { it.kind == "file" }
        }
    }

    private fun addClipboardFeed(item: FeedItem, contentKey: String) {
        if (!::appContext.isInitialized) return
        val normalized = item.copy(pinned = false, pinnedAt = 0L, contentKey = contentKey)
        synchronized(clipboardFeedLock) {
            // Identical clipboard content updates the existing row's timestamp
            // instead of adding a second card; the newest timestamp moves it up.
            val merged = FeedStore.get(appContext).mergeClipboard(normalized)
            _feed.value = merged.filterNot { it.kind == "file" }
        }
    }

    private fun clipboardContentKey(text: String?, bytes: ByteArray?): String =
        if (bytes != null) {
            "img:${sha256Hex(bytes)}"
        } else {
            "text:${sha256Hex((text ?: "").toByteArray(Charsets.UTF_8))}"
        }

    private fun sha256Hex(bytes: ByteArray): String = runCatching {
        MessageDigest.getInstance("SHA-256").digest(bytes)
            .joinToString("") { "%02x".format(it) }
    }.getOrElse { bytes.contentHashCode().toString() }

    /** Reads only image dimensions without keeping decoded pixels in memory. */
    fun imageDimensions(bytes: ByteArray): Pair<Int, Int> = runCatching {
        if (bytes.isEmpty()) return@runCatching 0 to 0
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        if (bounds.outWidth > 0 && bounds.outHeight > 0) {
            bounds.outWidth to bounds.outHeight
        } else {
            0 to 0
        }
    }.getOrDefault(0 to 0)

    /** High-quality JPEG data URL used by image clipboard cards; never the original bytes. */
    fun imagePreviewDataUrl(bytes: ByteArray): String? = runCatching {
        if (bytes.isEmpty()) return@runCatching null
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        val width = bounds.outWidth
        val height = bounds.outHeight
        if (width <= 0 || height <= 0) return@runCatching null

        var sample = 1
        var sampleWidth = width
        var sampleHeight = height
        while (sampleWidth / 2 >= CLIPBOARD_IMAGE_PREVIEW_MAX_EDGE ||
            sampleHeight / 2 >= CLIPBOARD_IMAGE_PREVIEW_MAX_EDGE
        ) {
            sampleWidth /= 2
            sampleHeight /= 2
            sample *= 2
        }
        val options = BitmapFactory.Options().apply { inSampleSize = sample }
        val decoded = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
            ?: return@runCatching null
        val maxEdge = maxOf(decoded.width, decoded.height)
        val scaled = if (maxEdge > CLIPBOARD_IMAGE_PREVIEW_MAX_EDGE) {
            val scale = CLIPBOARD_IMAGE_PREVIEW_MAX_EDGE.toFloat() / maxEdge
            Bitmap.createScaledBitmap(
                decoded,
                (decoded.width * scale).toInt().coerceAtLeast(1),
                (decoded.height * scale).toInt().coerceAtLeast(1),
                true,
            )
        } else {
            decoded
        }
        val out = ByteArrayOutputStream()
        scaled.compress(Bitmap.CompressFormat.JPEG, CLIPBOARD_IMAGE_PREVIEW_QUALITY, out)
        if (scaled !== decoded) decoded.recycle()
        scaled.recycle()
        "data:image/jpeg;base64," + Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
    }.getOrNull()

    fun recordTransferHistory(item: TransferHistoryItem) {
        if (!::appContext.isInitialized) return
        val optimistic = listOf(item) + _transferHistory.value.filterNot { it.id == item.id }.take(199)
        _transferHistory.value = optimistic
        scope.launch(Dispatchers.IO) {
            _transferHistory.value = TransferHistoryStore.get(appContext).upsert(item)
        }
    }

    fun removeTransferHistory(id: String) {
        _transferHistory.value = _transferHistory.value.filterNot { it.id == id }
        if (!::appContext.isInitialized) return
        scope.launch(Dispatchers.IO) {
            _transferHistory.value = TransferHistoryStore.get(appContext).remove(id)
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
        if (!::appContext.isInitialized) return
        val item = OfflineNotificationQueue.Item(
            localId = OfflineNotificationQueue.nextLocalId(),
            ts = System.currentTimeMillis(),
            packageName = packageName,
            appName = appName,
            title = title,
            body = body,
            iconPng = iconPng,
            images = images.map {
                OfflineNotificationQueue.NotificationImage(
                    mime = it.mime,
                    width = it.width.toLong(),
                    height = it.height.toLong(),
                    data = it.data,
                )
            },
            postedMs = postedMs,
        )
        OfflineNotificationQueue.enqueue(appContext, item)
        if (isNearFieldOnline() || appForegroundRequested) {
            flushPendingNotifications(allowForeground = true)
        }
    }

    private fun isNearFieldStatus(client: AirLoomClient? = null): Boolean {
        val status = runCatching { client?.status() }.getOrNull() ?: _status.value ?: return false
        val peer = status.peer ?: return false
        if (!peer.online) return false
        val channel = peer.channel.ifBlank { status.channel }
        if (channel == "lan" || channel == "bluetooth" || channel == "wifi_direct") return true
        if (status.bleConnected || status.wifiDirectActive || status.localLanOnline) return true
        return false
    }

    fun isNearFieldOnline(): Boolean = isNearFieldStatus()

    private fun flushPendingNotifications(allowForeground: Boolean = false) {
        synchronized(notifyFlushLock) {
            val running = notifyFlushJob
            if (running != null && running.isActive) {
                // Coalesce every request during the current pass into one
                // follow-up pass after it finishes (queued items are re-read
                // from OfflineNotificationQueue, so nothing is lost).
                notifyFlushAgain = true
                notifyFlushAgainAllowForeground = notifyFlushAgainAllowForeground || allowForeground
                return
            }
            val job = scope.launch(Dispatchers.IO, start = CoroutineStart.LAZY) {
                var allow = allowForeground
                try {
                    while (true) {
                        runCatching { flushPendingNotificationsLocked(allow) }
                            .onFailure { err ->
                                if (err is CancellationException) throw err
                                Log.w(TAG, "notification flush failed: ${err.message}")
                            }
                        val nextAllow = synchronized(notifyFlushLock) {
                            if (!notifyFlushAgain) {
                                if (notifyFlushJob === coroutineContext[Job]) notifyFlushJob = null
                                return@launch
                            }
                            notifyFlushAgain = false
                            val pendingAllow = notifyFlushAgainAllowForeground
                            notifyFlushAgainAllowForeground = false
                            pendingAllow
                        }
                        allow = nextAllow
                    }
                } finally {
                    synchronized(notifyFlushLock) {
                        if (notifyFlushJob === coroutineContext[Job]) notifyFlushJob = null
                    }
                }
            }
            notifyFlushJob = job
            job.start()
        }
    }

    private suspend fun flushPendingNotificationsLocked(allowForeground: Boolean = false) {
        if (!::appContext.isInitialized) return
        withContext(Dispatchers.IO) {
            notifyFlushMutex.withLock {
                val allowed = isNearFieldStatus() || (allowForeground && appForegroundRequested)
                if (!allowed) return@withLock
                val client = runCatching { ensureClient() }.getOrNull() ?: return@withLock
                if (!isNearFieldStatus(client) && !(allowForeground && appForegroundRequested)) {
                    return@withLock
                }
                val pending = OfflineNotificationQueue.all(appContext)
                if (pending.isEmpty()) return@withLock
                val done = mutableListOf<String>()
                for (item in pending) {
                    val ok = runCatching {
                        client.sendNotification(
                            item.packageName,
                            item.appName,
                            item.title,
                            item.body,
                            item.iconPng,
                            item.images.map {
                                FfiNotificationImage(
                                    mime = it.mime,
                                    width = it.width.coerceIn(0L, UInt.MAX_VALUE.toLong()).toUInt(),
                                    height = it.height.coerceIn(0L, UInt.MAX_VALUE.toLong()).toUInt(),
                                    data = it.data,
                                )
                            },
                            item.postedMs.toULong(),
                        )
                    }.getOrDefault(false)
                    if (!ok) break
                    done.add(item.localId)
                }
                if (done.isNotEmpty()) OfflineNotificationQueue.remove(appContext, done)
            }
        }
    }

    /**
     * Text explicitly handed to AirLoom by the text-selection menu or the Quick
     * Settings tile. Returns null when there is nothing to send. The receipt
     * distinguishes immediate acknowledgement from an item that remains in the
     * persistent queue; in the latter case the quick proxy schedules a
     * notification-free WorkManager fallback and, when needed, a short
     * temporary Iroh window is opened for this item only.
     */
    suspend fun sendClipboardFromExternal(text: String): ExternalClipboardReceipt? =
        withContext(Dispatchers.IO) {
            if (text.isBlank() || !::appContext.isInitialized) return@withContext null
            val client = ensureClient()
            val item = OfflineClipboardQueue.enqueue(appContext, text)
            publishLocalClipboardText(text)
            val immediate = isNearFieldStatus(client) || appForegroundRequested
            if (immediate && sendOneClipboard(client, item)) {
                return@withContext ExternalClipboardReceipt(sentImmediately = true, msgId = item.msgId)
            }
            // 显式菜单/磁贴发送失败（含蓝牙假在线、写入失败或前台自动通道失效）时，
            // 始终清理陈旧近场状态并打开临时 Iroh 窗口重试该条目，绝不静默丢弃。
            startTempClipboardFallback(client, listOf(item.msgId))
            ExternalClipboardReceipt(sentImmediately = false, msgId = item.msgId)
        }

    /** Opens a short Iroh fallback window for clipboard items that were not acknowledged. */
    private fun startTempClipboardFallback(client: AirLoomClient, ids: Collection<String>) {
        if (ids.isEmpty()) return
        runCatching { client.resetNearFieldLinks() }
        runCatching { client.beginTempIroh() }
        synchronized(tempClipboardLock) {
            tempClipboardIds.addAll(ids)
            tempClipboardDeadline = maxOf(
                tempClipboardDeadline,
                SystemClock.elapsedRealtime() + 65_000L,
            )
        }
        startTempClipboardJob()
    }

    /**
     * Outbox recovery used by WorkManager when a quick-proxy process is torn
     * down before the in-process Iroh window finishes. The in-process job and
     * this loop may overlap; sendClipboardBatch acknowledgements are idempotent
     * and keyed by msg_id, so whichever removes the item first wins.
     */
    suspend fun deliverQueuedClipboard(msgId: String, timeoutMs: Long = 65_000L): Boolean =
        withContext(Dispatchers.IO) {
        if (msgId.isBlank() || !::appContext.isInitialized) return@withContext false
        fun pendingItem(): OfflineClipboardQueue.Item? =
            OfflineClipboardQueue.all(appContext).firstOrNull { it.msgId == msgId }

        var item = pendingItem() ?: return@withContext true
        val client = ensureClient()
        if (sendOneClipboard(client, item)) return@withContext true

        var tempOpened = false
        val deadline = SystemClock.elapsedRealtime() + timeoutMs.coerceAtLeast(1_000L)
        while (SystemClock.elapsedRealtime() < deadline) {
            item = pendingItem() ?: return@withContext true
            if (!appForegroundRequested && !tempOpened) {
                runCatching { client.resetNearFieldLinks() }
                runCatching { client.beginTempIroh() }
                tempOpened = true
            }
            val current = ensureClient()
            if ((isOnline() || isNearFieldStatus(current)) && sendOneClipboard(current, item)) return@withContext true
            delay(300L)
        }
        pendingItem() == null
    }

    private suspend fun sendOneClipboard(client: AirLoomClient, item: OfflineClipboardQueue.Item): Boolean =
        withContext(Dispatchers.IO) {
        val acked = runCatching {
            client.sendClipboardBatch(listOf(FfiClipboardItem(item.msgId, item.text)))
        }.getOrNull() ?: return@withContext false
        if (acked.isEmpty()) return@withContext false
        OfflineClipboardQueue.removeAcked(appContext, acked)
        synchronized(tempClipboardLock) { tempClipboardIds.removeAll(acked.toSet()) }
        acked.contains(item.msgId)
    }

    private fun startTempClipboardJob() {
        synchronized(tempClipboardLock) {
            if (tempClipboardJob?.isActive == true) return
            tempClipboardJob = scope.launch {
                try {
                    while (isActive && SystemClock.elapsedRealtime() < tempClipboardDeadline) {
                        val ids = synchronized(tempClipboardLock) { tempClipboardIds.toSet() }
                        if (ids.isEmpty()) break
                        if (isOnline()) {
                            val client = runCatching { ensureClient() }.getOrNull()
                            if (client != null) {
                                val items = OfflineClipboardQueue.all(appContext)
                                    .filter { it.msgId in ids }
                                if (items.isNotEmpty()) {
                                    val acked = runCatching {
                                        client.sendClipboardBatch(items.map {
                                            FfiClipboardItem(it.msgId, it.text)
                                        })
                                    }.getOrNull()
                                    if (!acked.isNullOrEmpty()) {
                                        OfflineClipboardQueue.removeAcked(appContext, acked)
                                        synchronized(tempClipboardLock) {
                                            tempClipboardIds.removeAll(acked.toSet())
                                        }
                                    }
                                }
                            }
                        }
                        delay(300)
                    }
                } finally {
                    synchronized(tempClipboardLock) { tempClipboardJob = null }
                }
            }
        }
    }

    fun openReceivedFile(context: Context, item: TransferHistoryItem): String? {
        val rawPath = item.path?.takeIf { it.isNotBlank() }
        val file = rawPath?.let(::File)?.takeIf { it.exists() && it.isFile }
            ?: return "原文件已不存在或被移动"
        return launchFileWithSystem(context, file)
    }

    /** Opens a local file with the system chooser / APK installer. */
    fun openLocalFile(context: Context, file: File): String? {
        if (!file.exists() || !file.isFile) return "原文件已不存在或被移动"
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
                SystemSettingsNavigator.openUnknownAppSources(context)
                return "请先允许轻络安装未知应用，授权返回后将自动继续安装"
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

    suspend fun pairing(): FfiPairing = withContext(Dispatchers.IO) {
        val p = ensureClient().pairing()
        _pairing.value = p
        p
    }

    suspend fun refreshPairing(): FfiPairing = withContext(Dispatchers.IO) {
        val p = ensureClient().refreshPairing()
        _pairing.value = p
        p
    }

    suspend fun pairWithText(text: String): FfiPairResult = withContext(Dispatchers.IO) {
        val result = ensureClient().pairWithText(text)
        refreshStatus()
        result
    }

    /** Live device name update: pushes the new name to the core and peers at once. */
    suspend fun renameDevice(name: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            ensureClient().setDeviceName(name.trim())
            refreshStatus()
        }
    }

    /** Stage-1 phone identity sent over LAN/iroh before the PC starts Bluetooth pairing. */
    suspend fun setLocalBtIdentity(btMac: String?, bleId: String?) {
        withContext(Dispatchers.IO) { ensureClient().setLocalBtIdentity(btMac, bleId) }
    }

    /** One-time pairing code expected from the PC's bootstrap frame. */
    suspend fun setPairingCode(code: String) {
        withContext(Dispatchers.IO) { ensureClient().setPairingCode(code.trim()) }
    }

    fun clearPairingCode() {
        runCatching { clientOrNull()?.clearPairingCode() }
    }

    /** Current 10-byte BLE pairing marker, or null when no code is active. */
    fun pairingMarkerNow(): ByteArray? =
        runCatching { clientOrNull()?.pairingMarkerNow() }.getOrNull()

    suspend fun reconnect(): Boolean = withContext(Dispatchers.IO) {
        val result = ensureClient().reconnect()
        refreshStatus()
        result
    }

    suspend fun manualReconnect(): Boolean = withContext(Dispatchers.IO) {
        val c = ensureClient()
        val result = c.reconnect()
        refreshStatus()
        result
    }

    /**
     * 前台常驻服务存活期间持续保持核心处于前台模式，避免划掉最近任务后
     * Iroh / 蓝牙 / 剪贴板转发被后台休眠策略断开。
     */
    fun setBackgroundServiceActive(active: Boolean) {
        if (backgroundServiceActive == active) return
        backgroundServiceActive = active
        setAppForeground(active)
    }

    /**
     * Lifecycle hook for the Android host. Foreground starts iroh and near-field
     * probes in parallel; background enables the hard five-minute iroh deadline.
     */
    fun setAppForeground(foreground: Boolean) {
        val effective = foreground || backgroundServiceActive
        appForegroundRequested = effective
        scope.launch {
            var applied = false
            foregroundMutex.withLock {
                if (appForegroundRequested != effective) return@withLock
                runCatching {
                    val c = ensureClient()
                    if (appForegroundRequested != effective) return@withLock
                    c.setAppForeground(effective)
                    applied = true
                }.onFailure {
                    Log.w(TAG, "setAppForeground($effective): ${it.message}")
                    _error.value = "同步应用前后台状态失败：${it.message ?: "未知错误"}"
                }
            }
            if (!applied || appForegroundRequested != effective) return@launch
            _error.value = null
            if (effective) {
                synchronized(tempClipboardLock) {
                    tempClipboardJob?.cancel()
                    tempClipboardJob = null
                    tempClipboardIds.clear()
                }
                runCatching { clientOrNull()?.triggerReconnect() }
                BluetoothNearby.onAppForeground()
                flushOfflineQueueNow()
                flushPendingNotifications(allowForeground = true)
            }
        }
    }

    /**
     * Explicit foreground entry (screen on, share sheet, or a reused UI intent)
     * that must clear the Android deep-sleep gate. It does not by itself mark
     * the app foreground for notification routing, so queued notifications are
     * still not sent through a temporary Iroh connection.
     */
    fun wakeIrohForForeground() {
        scope.launch {
            var ok = false
            foregroundMutex.withLock {
                runCatching {
                    val c = ensureClient()
                    c.wakeIrohForForeground()
                    ok = true
                }.onFailure {
                    Log.w(TAG, "wakeIrohForForeground: ${it.message}")
                    _error.value = "唤醒跨网连接失败：${it.message ?: "未知错误"}"
                }
            }
            if (ok) _error.value = null
            if (appForegroundRequested) {
                BluetoothNearby.onAppForeground()
                flushOfflineQueueNow()
                flushPendingNotifications(allowForeground = true)
            }
        }
    }

    /**
     * Opens the existing 60-second temporary Iroh window for the file card.
     * Android normally releases Iroh while a near-field link (for example a
     * Bluetooth tunnel) is online. Browsing or sending files needs the LAN /
     * relay data path as well, so wake it on demand without changing the
     * always-on policy or the zero-traffic guard.
     */
    fun wakeFileChannel() {
        scope.launch {
            foregroundMutex.withLock {
                runCatching {
                    val c = ensureClient()
                    c.beginTempIroh()
                }.onFailure { Log.w(TAG, "wakeFileChannel: ${it.message}") }
            }
            refreshStatus()
        }
    }

    fun triggerFastReconnect() {
        scope.launch {
            runCatching { clientOrNull()?.triggerReconnect() }
            BluetoothNearby.onAppForeground()
            flushOfflineQueueNow()
            flushPendingNotifications(allowForeground = true)
        }
    }

    suspend fun forgetPeer(nodeId: String): Boolean = withContext(Dispatchers.IO) {
        val removed = ensureClient().forgetPeer(nodeId)
        refreshStatus()
        removed
    }

    suspend fun trustedPeers() = withContext(Dispatchers.IO) { ensureClient().trustedPeers() }

    suspend fun remoteRoots(): List<FfiRemoteRoot> = withContext(Dispatchers.IO) {
        ensureClient().remoteRoots()
    }

    suspend fun listDir(root: String, rel: String): List<FfiEntry> = withContext(Dispatchers.IO) {
        ensureClient().listRemoteDir(root, rel)
    }

    suspend fun thumbnail(root: String, rel: String): ByteArray = withContext(Dispatchers.IO) {
        ensureClient().requestThumbnail(root, rel)
    }

    suspend fun readTextPreview(
        root: String,
        rel: String,
        maxBytes: Int = 256 * 1024,
    ): FfiTextPreview = withContext(Dispatchers.IO) {
        ensureClient().readTextPreview(root, rel, maxBytes.coerceIn(1, 256 * 1024).toUInt())
    }

    suspend fun readImagePreview(
        root: String,
        rel: String,
        maxEdge: Int = 1600,
    ): FfiImagePreview = withContext(Dispatchers.IO) {
        ensureClient().readImagePreview(root, rel, maxEdge.coerceIn(64, 4096).toUInt())
    }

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
        withContext(Dispatchers.IO) {
            runCatching {
                val c = ensureClient()
                // 不再强制 resetNearFieldLinks()：网络回调会因热点地址重复
                // 广播而频繁触发，健康 LAN 连接应保持不动，由核心按心跳判定。
                c.notifyNetworkChange()
            }
            refreshStatus()
            flushOfflineQueueNow()
        }
    }

    /**
     * 个人热点开关、移动热点或本地 Wi-Fi/以太网接口地址变化：
     * 仅重置旧的 LAN 连接、刷新地址并通过蓝牙/信令通告对端，
     * 不触碰 Wi-Fi Direct 隧道。
     */
    fun onLocalLanNetworkChanged() {
        scope.launch(Dispatchers.IO) {
            runCatching {
                val c = clientOrNull() ?: ensureClient()
                c.refreshLanReachability()
            }.onFailure {
                Log.w(TAG, "local LAN refresh failed: ${it.message}")
            }
            refreshStatus()
            flushOfflineQueueNow()
        }
    }

    suspend fun onNetworkAvailable() {
        withContext(Dispatchers.IO) {
            runCatching {
                val c = ensureClient()
                // 与 notifyNetworkChange 一致：网络重新可用时保留健康 LAN
                // 连接，只刷新地址并评估策略。
                c.notifyNetworkChange()
            }
            refreshStatus()
            flushOfflineQueueNow()
        }
    }

    suspend fun onNetworkLost() {
        withContext(Dispatchers.IO) {
            runCatching {
                val c = ensureClient()
                c.resetNearFieldLinks()
                c.disconnectIroh()
            }
            refreshStatus()
        }
    }

    fun cancelWfdWait() {
        wfdWaitEpoch.incrementAndGet()
        _wfdWaiting.value = false
        scope.launch(Dispatchers.IO) {
            runCatching { clientOrNull()?.cancelWfdWait() }
        }
        NearbyLink.cancelWait()
    }

    /** Shows the WFD preparing dialog immediately after the user chooses Wi-Fi Direct. */
    fun beginLocalWfdWait(): Long {
        val token = wfdWaitEpoch.incrementAndGet()
        _wfdWaiting.value = true
        return token
    }

    fun isLocalWfdWaitCurrent(token: Long): Boolean = wfdWaitEpoch.get() == token

    /** Clears the local preparing dialog only if it still belongs to [token]. */
    fun endLocalWfdWait(token: Long) {
        if (wfdWaitEpoch.compareAndSet(token, token + 1L)) {
            _wfdWaiting.value = false
        }
    }

    fun sendBtWake() {
        scope.launch {
            runCatching { ensureClient().sendBtWake() }
        }
    }

    suspend fun renameEntry(root: String, rel: String, newName: String): FfiEntry =
        withContext(Dispatchers.IO) { ensureClient().renameEntry(root, rel, newName) }

    suspend fun deleteEntry(root: String, rel: String) {
        withContext(Dispatchers.IO) { ensureClient().deleteEntry(root, rel) }
    }

    /** Explicit clipboard-image send with automatic near-field/iroh selection. */
    suspend fun sendClipboardImage(
        bytes: ByteArray,
        format: String,
        target: FfiImageTarget = FfiImageTarget.CLIPBOARD,
        suggestedName: String? = null,
    ) {
        withContext(Dispatchers.IO) {
            ensureClient().sendClipboardImage(bytes, format, target, suggestedName)
        }
    }

    suspend fun upload(root: String, rel: String): String =
        withContext(Dispatchers.IO) { ensureClient().pushFile(root, rel) }

    /**
     * Streams a content:// URI straight from its file descriptor to the peer.
     * No cache staging copy is made before the transfer starts.
     */
    suspend fun uploadContentUri(
        context: Context,
        uri: Uri,
        name: String,
        sizeBytes: Long,
        route: String = "auto",
    ): String = withContext(Dispatchers.IO) {
        val client = ensureClient()
        val descriptor = context.contentResolver.openFileDescriptor(uri, "r")
            ?: throw java.io.IOException("无法读取所选文件")
        val fd = descriptor.detachFd()
        pushDescriptor(client, fd, name, sizeBytes, route)
    }

    /** Streams a private local file (share outbox) without a second staging copy. */
    suspend fun uploadFileSource(
        file: File,
        name: String,
        route: String = "auto",
    ): String = withContext(Dispatchers.IO) {
        val client = ensureClient()
        val descriptor = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
        val fd = descriptor.detachFd()
        pushDescriptor(client, fd, name, file.length(), route)
    }

    private suspend fun pushDescriptor(
        client: AirLoomClient,
        fd: Int,
        name: String,
        sizeBytes: Long,
        route: String,
    ): String {
        val relay = route.equals("iroh", ignoreCase = true)
        if (relay) _relayTransferActive.value = true
        return try {
            client.pushFileFd(fd, name, sizeBytes.coerceAtLeast(0L).toULong(), route)
        } finally {
            if (relay) _relayTransferActive.value = false
        }
    }

    /** Explicit local-LAN share route (no dialog, no fallback). */
    suspend fun uploadLanOnly(root: String, rel: String): String =
        withContext(Dispatchers.IO) { ensureClient().pushFileLanOnly(root, rel) }

    /** Explicit Wi-Fi Direct share route (near-field, zero-traffic, no fallback). */
    suspend fun uploadWifiDirect(root: String, rel: String): String =
        withContext(Dispatchers.IO) { ensureClient().pushFileWifiDirect(root, rel) }

    suspend fun sendClipboardImageWifiDirect(
        bytes: ByteArray,
        format: String,
        target: FfiImageTarget = FfiImageTarget.CLIPBOARD,
        suggestedName: String? = null,
    ) = withContext(Dispatchers.IO) {
        ensureClient().sendClipboardImageWifiDirect(bytes, format, target, suggestedName)
    }

    suspend fun sendClipboardImageIroh(
        bytes: ByteArray,
        format: String,
        target: FfiImageTarget = FfiImageTarget.CLIPBOARD,
        suggestedName: String? = null,
    ) = withContext(Dispatchers.IO) {
        ensureClient().sendClipboardImageIroh(bytes, format, target, suggestedName)
    }

    suspend fun sendClipboardImageLanOnly(
        bytes: ByteArray,
        format: String,
        target: FfiImageTarget = FfiImageTarget.CLIPBOARD,
        suggestedName: String? = null,
    ) = withContext(Dispatchers.IO) {
        ensureClient().sendClipboardImageLanOnly(bytes, format, target, suggestedName)
    }

    /** Waits until a peer session (LAN, Bluetooth or iroh) is online. */
    suspend fun awaitPeerOnline(timeoutMs: Long = 12_000L): Boolean {
        val deadline = SystemClock.elapsedRealtime() + timeoutMs
        while (SystemClock.elapsedRealtime() < deadline) {
            if (isOnline()) return true
            delay(200)
        }
        return isOnline()
    }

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
        synchronized(transferLock) {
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
        }
        withContext(Dispatchers.IO) { ensureClient().controlTransfer(transferId, action) }
    }

    /** Removes a finished/failed row without touching the core transfer. */
    fun dismissTransfer(transferId: String) {
        synchronized(transferLock) {
            transferDismissJobs.remove(transferId)?.cancel()
            cancelledTransferIds.remove(transferId)
            _transfers.value = _transfers.value.filterNot { it.transferId == transferId }
        }
    }

    /** Clears stale terminal transfer cards matching the same file name before re-transferring. */
    fun clearTerminalTransfersFor(name: String) {
        synchronized(transferLock) {
            val removed = _transfers.value.filter {
                it.name == name && !isActiveTransferState(it.state)
            }.map { it.transferId }
            if (removed.isEmpty()) return
            removed.forEach { id ->
                transferDismissJobs.remove(id)?.cancel()
                cancelledTransferIds.remove(id)
            }
            _transfers.value = _transfers.value.filterNot { it.transferId in removed }
        }
    }

    private fun isCancellationMessage(rawMessage: String?): Boolean {
        val raw = rawMessage.orEmpty()
        return raw.contains("operation cancelled", ignoreCase = true) ||
            raw.contains("已取消", ignoreCase = true)
    }

    fun isCancellation(failure: Throwable): Boolean =
        isCancellationMessage(failure.message)

    private fun isWfdZeroTrafficText(raw: String): Boolean =
        raw.contains("WFD_ZERO_TRAFFIC_TIMEOUT", ignoreCase = true) ||
            raw.contains("WFD_UNSUPPORTED", ignoreCase = true) ||
            raw.contains("WFD_CREATE_FAILED", ignoreCase = true) ||
            raw.contains("WFD_UNAVAILABLE", ignoreCase = true)

    /** True when the core's zero-traffic valve refused a large send. */
    fun isZeroTrafficBlock(failure: Throwable): Boolean =
        isWfdZeroTrafficText(failure.message.orEmpty())

    /** Human text after the valve code, localized to Chinese. */
    fun zeroTrafficReason(failure: Throwable): String {
        val raw = failure.message.orEmpty().trim().removePrefix("msg=").trim()
        if (raw.isNotEmpty()) Log.w(TAG, "zero-traffic valve detail: $raw")
        return zeroTrafficDetail(raw)
    }

    /** Original valve code and platform failure detail, shown only on request. */
    fun zeroTrafficDiagnostic(failure: Throwable): String {
        val raw = failure.message.orEmpty().trim().removePrefix("msg=").trim()
        val base = raw.ifBlank { "WFD_ZERO_TRAFFIC_TIMEOUT: 未返回底层详情" }
            .take(1100)
        if (base.contains("bytes_sent=")) return base.take(1600)
        val snapshot = NearbyLink.lastWfdDiagnostic() ?: return base.take(1600)
        return "$base\nWFD_LINK_STATS: $snapshot".take(1600)
    }

    /**
     * Detail that follows the valve code. Translates internal English reasons
     * to natural Chinese while preserving explicit Chinese prompts.
     */
    private fun zeroTrafficDetail(raw: String): String {
        val code = when {
            raw.contains("WFD_ZERO_TRAFFIC_TIMEOUT", ignoreCase = true) -> "WFD_ZERO_TRAFFIC_TIMEOUT"
            raw.contains("WFD_UNSUPPORTED", ignoreCase = true) -> "WFD_UNSUPPORTED"
            raw.contains("WFD_CREATE_FAILED", ignoreCase = true) -> "WFD_CREATE_FAILED"
            else -> return ZERO_TRAFFIC_FALLBACK
        }
        val at = raw.indexOf(code, ignoreCase = true)
        val detail = raw.substring(at + code.length)
            .trim()
            .removePrefix(":")
            .trim()
        if (detail.isBlank()) return ZERO_TRAFFIC_FALLBACK
        translateKnownDetail(detail)?.let { return it }
        // Native/platform failures must never leak codes such as
        // "WFD_UNSUPPORTED", "ERROR" or "5GHz 失败" into the user dialog.
        return when {
            detail.contains("权限") || detail.contains("NEARBY_WIFI") ||
                detail.contains("ACCESS_FINE_LOCATION") ->
                "缺少“附近设备”或定位权限，请到系统设置授权后重试"
            detail.contains("定位服务") || detail.contains("定位已关闭") ->
                "近场直连启动失败，可能是系统定位已关闭；请开启定位后重试，或保持同一 Wi-Fi 使用局域网/中继"
            detail.contains("Wi-Fi 开关") || detail.contains("Wi-Fi 已关闭") ->
                "请先打开 Wi-Fi 开关后重试"
            code == "WFD_UNSUPPORTED" || detail.contains("不支持") || detail.contains("无法读取") ->
                "当前系统或设备不支持近场直连，请保持同一 Wi-Fi 或改用中继"
            else -> "近场直连启动失败，可能受当前系统或 Wi-Fi 限制；请保持同一 Wi-Fi 或改用中继"
        }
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

    suspend fun exportLogs(): String = withContext(Dispatchers.IO) { ensureClient().exportLogs() }

    suspend fun shutdown() {
        withContext(Dispatchers.IO) {
            BluetoothNearby.stop()
            runCatching { client?.shutdown() }
            client = null
            _started.value = false
        }
    }

    // -- Local clipboard ingress ------------------------------------------------------------

    fun sendLocalClipboardText(text: String) {
        if (text.isBlank()) return
        scope.launch {
            runCatching {
                ensureClient()
                if (::appContext.isInitialized) {
                    OfflineClipboardQueue.enqueue(appContext, text)
                }
                publishLocalClipboardText(text)
                if (isNearFieldStatus() || appForegroundRequested) flushOfflineQueueNow()
            }.onFailure { Log.w(TAG, "clipboard text queue failed: ${it.message}") }
        }
    }

    /**
     * @param background true when the clipboard copy happened while AirLoom was
     * not in the foreground. Background images are LAN-only and never fall back
     * to iroh, Bluetooth or Wi-Fi Direct.
     */
    fun sendLocalClipboardImage(bytes: ByteArray, format: String, background: Boolean = false) {
        if (bytes.isEmpty()) return
        scope.launch {
            runCatching {
                val c = ensureClient()
                if (background) {
                    c.sendClipboardImageLanOnly(bytes, format, FfiImageTarget.CLIPBOARD, null)
                    Log.i(TAG, "background clipboard image sent over LAN: ${bytes.size} bytes $format")
                } else {
                    c.sendClipboardImage(bytes, format, FfiImageTarget.CLIPBOARD, null)
                    Log.i(TAG, "clipboard image sent: ${bytes.size} bytes $format")
                }
                publishLocalClipboardImage(bytes)
            }.onFailure {
                if (background) {
                    Log.i(TAG, "background clipboard image not sent (LAN unavailable): ${it.message}")
                } else {
                    Log.w(TAG, "clipboard image not sent: ${it.message}")
                }
            }
        }
    }

    /** Schedules a replay of the persistent queue when a channel is online. */
    fun flushOfflineQueue() {
        scope.launch { flushOfflineQueueNow() }
    }

    private suspend fun flushOfflineQueueNow() {
        if (!::appContext.isInitialized) return
        withContext(Dispatchers.IO) {
        queueFlushMutex.withLock {
            val c = ensureClient()
            if (c.status().peer?.online != true) return@withLock
            if (!isNearFieldStatus(c) && !appForegroundRequested) return@withLock
            val items = OfflineClipboardQueue.all(appContext)
            if (items.isEmpty()) return@withLock
            val payload = items.map { FfiClipboardItem(it.msgId, it.text) }
            val acked = c.sendClipboardBatch(payload)
            if (acked.isNotEmpty()) {
                OfflineClipboardQueue.removeAcked(appContext, acked)
                Log.i(TAG, "offline clipboard queue replayed: ${acked.size}/${items.size}")
            } else {
                Log.i(TAG, "offline clipboard queue replay produced no ack")
            }
            val ackedSet = acked.toSet()
            val remainingIds = items.map { it.msgId }.filterNot { it in ackedSet }
            if (remainingIds.isNotEmpty() && appForegroundRequested) {
                // 前台自动同步遇到蓝牙假在线或写入失败：保留未确认队列项并降级到临时 Iroh。
                startTempClipboardFallback(c, remainingIds)
            }
        }
        }
    }

    /** Adds a real local clipboard text row to both 剪贴板 and 全部 immediately. */
    fun publishLocalClipboardText(text: String, title: String = "发往电脑的剪贴板") {
        if (text.isBlank()) return
        addClipboardFeed(
            FeedItem(
                kind = "clipboard",
                title = title,
                text = text,
                source = "phone",
            ),
            clipboardContentKey(text, null),
        )
    }

    /** Adds a real local clipboard image row with a small preview, never a status body. */
    fun publishLocalClipboardImage(bytes: ByteArray, title: String = "发往电脑的图片") {
        if (bytes.isEmpty()) return
        val dims = imageDimensions(bytes)
        addClipboardFeed(
            FeedItem(
                kind = "clipboard",
                title = title,
                text = null,
                source = "phone",
                preview = imagePreviewDataUrl(bytes),
                width = dims.first,
                height = dims.second,
            ),
            clipboardContentKey(null, bytes),
        )
    }

    fun isOnline(): Boolean = _status.value?.peer?.online == true

    /** True only while the dedicated local-LAN channel is carrying the session. */
    fun isLanOnline(): Boolean = _status.value?.localLanOnline == true

    /** Foreground state requested by the last lifecycle hook. */
    fun wasAppForeground(): Boolean = appForegroundRequested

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
        // Pairing rejections carry concrete reasons from the computer. Keep them
        // actionable instead of collapsing an expired code or rate limit into
        // the generic "操作失败，请重试".
        raw.contains("too many pairing attempts", ignoreCase = true) ||
            raw.contains("too many failures", ignoreCase = true) ||
            raw.contains("pairing proof mismatch", ignoreCase = true) ||
            raw.contains("too many attempts", ignoreCase = true) ->
            "配对码错误次数过多，请在电脑端刷新二维码或配对码后重试"
        raw.contains("pairing code expired", ignoreCase = true) ||
            raw.contains("no live pairing code", ignoreCase = true) ||
            raw.contains("no pending pairing code", ignoreCase = true) ||
            raw.contains("no code set", ignoreCase = true) ||
            raw.contains("invalid or expired pairing code", ignoreCase = true) ||
            raw.contains("invalid pairing code", ignoreCase = true) ||
            raw.contains("not an airloom v2 pairing code", ignoreCase = true) ||
            raw.contains("pairing code mismatch", ignoreCase = true) ->
            "配对码无效或已过期，请在电脑端刷新二维码或配对码后重试"
        raw.contains("device is not paired", ignoreCase = true) ->
            "电脑尚未确认这台手机，请刷新电脑端配对码后重新扫描"
        raw.contains("peer rejected the handshake", ignoreCase = true) ->
            "电脑未接受本次配对，请在电脑端刷新配对码后重试"
        raw.contains("Wi-Fi Direct", ignoreCase = true) && !containsCjk(raw) -> "直连通道意外中断"
        raw.contains("file not found", ignoreCase = true) ||
            raw.contains("whitelisted root", ignoreCase = true) ->
            "文件已被移动或不在可访问目录"
        raw.contains("source ended early", ignoreCase = true) ||
            raw.contains("chunk hash mismatch", ignoreCase = true) ||
            raw.contains("incomplete transfer", ignoreCase = true) ||
            raw.contains("chunk exceeds", ignoreCase = true) ->
            "文件传输不完整，请重试"
        raw.contains("no active peer session", ignoreCase = true) -> "文件通道尚未就绪，请稍后重试"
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
        if (isWfdZeroTrafficText(raw)) {
            return zeroTrafficDetail(raw)
        }
        return translateKnownDetail(raw) ?: if (containsCjk(raw)) raw else "操作失败，请重试"
    }
}
