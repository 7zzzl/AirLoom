package com.airloom.app.sync

import android.content.Context
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import android.util.Log
import com.airloom.app.NativeContext
import com.airloom.app.data.AppSettings
import com.airloom.app.data.FeedItem
import com.airloom.app.data.FeedStore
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
import uniffi.airloom_core.FfiException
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

/**
 * Process-wide owner of the Rust core.
 *
 * One `AirLoomClient` per process; the foreground service and the Compose UI
 * share it. All callbacks land on background threads, so every side effect is
 * marshalled onto [scope].
 */
object CoreHolder {
    private const val TAG = "AirLoomCore"

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val initMutex = Mutex()
    private var client: AirLoomClient? = null
    private var poller: Job? = null

    @Volatile lateinit var appContext: Context
        private set

    @Volatile private var trustedHint: String? = null

    private val _status = MutableStateFlow<FfiStatus?>(null)
    val status: StateFlow<FfiStatus?> = _status.asStateFlow()

    private val _transfers = MutableStateFlow<List<FfiTransfer>>(emptyList())
    val transfers: StateFlow<List<FfiTransfer>> = _transfers.asStateFlow()

    private val _feed = MutableStateFlow<List<FeedItem>>(emptyList())
    val feed: StateFlow<List<FeedItem>> = _feed.asStateFlow()

    private val _pairing = MutableStateFlow<FfiPairing?>(null)
    val pairing: StateFlow<FfiPairing?> = _pairing.asStateFlow()

    private val _error = MutableStateFlow<String?>(null)
    val error: StateFlow<String?> = _error.asStateFlow()

    private val _started = MutableStateFlow(false)
    val started: StateFlow<Boolean> = _started.asStateFlow()

    private val callbacks = object : AirLoomCallbacks {
        override fun onPeerState(peer: FfiPeer?) {
            scope.launch { refreshStatus() }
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
                NotificationHelper.postRemote(appContext, packageName, title.ifBlank { label }, body)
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
                    ClipboardBridge.writeRemoteImage(appContext, bytes, format, null)
                    addFeed(FeedItem(kind = "clipboard", title = "来自电脑的原图", text = "已写入手机剪贴板", source = "desktop"))
                } else {
                    if (AppSettings.get(appContext).galleryRefresh) {
                        savedPath?.let { refreshMedia(it) }
                    }
                    addFeed(
                        FeedItem(
                            kind = "file",
                            title = "收到图片",
                            text = savedPath?.let { File(it).name } ?: humanSize(bytes.size.toLong()),
                            path = savedPath,
                            source = "desktop",
                        ),
                    )
                }
            }
        }

        override fun onNearbyChunk(data: ByteArray) {
            NearbyLink.sendChunk(data)
        }

        override fun onWifiDirectOffer(offer: FfiWifiDirectOffer) {
            NearbyLink.onWifiDirectOffer(offer)
        }

        override fun onWfdChunk(data: ByteArray) {
            NearbyLink.onWfdChunk(data)
        }

        override fun onWifiDirectPrepare() {
            // The phone is the initiator; the host's prepare needs no reply.
        }

        override fun onTransfer(update: FfiTransfer) {
            scope.launch {
                val current = _transfers.value.toMutableList()
                val index = current.indexOfFirst { it.transferId == update.transferId }
                if (index >= 0) current[index] = update else current.add(update)
                _transfers.value = current.filter { it.state == "active" || it.state == "paused" || it.state == "failed" }
                if (update.state == "completed") {
                    addFeed(
                        FeedItem(
                            kind = "file",
                            title = if (update.direction == "send") "已发送 ${update.name}" else "已接收 ${update.name}",
                            text = humanSize(update.total.toLong()),
                            source = if (update.direction == "send") "phone" else "desktop",
                        ),
                    )
                }
            }
        }
    }

    fun attach(context: Context) {
        appContext = context.applicationContext
        _feed.value = FeedStore.get(appContext).list()
        NotificationHelper.createChannels(appContext)
    }

    fun localId(): String = runCatching { client?.localId() }.getOrNull().orEmpty()

    fun clientOrNull(): AirLoomClient? = client

    fun trustedPeerHint(): String? = trustedHint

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
                refreshStatus()
                startPoller()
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
            add("files", appContext.getExternalFilesDir(null) ?: appContext.filesDir)
            add("share", File(appContext.cacheDir, "share").apply { mkdirs() })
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

    private fun startPoller() {
        if (poller?.isActive == true) return
        poller = scope.launch {
            while (isActive) {
                refreshStatus()
                delay(4_000)
            }
        }
    }

    fun refreshStatus() {
        val c = client ?: return
        runCatching { c.status() }.onSuccess { _status.value = it }.onFailure { Log.w(TAG, "status: ${it.message}") }
        runCatching { c.trustedPeers() }.onSuccess { trustedHint = it.firstOrNull()?.nodeId }
        runCatching { c.transfers() }.onSuccess { list ->
            _transfers.value = list.filter { it.state == "active" || it.state == "paused" || it.state == "failed" }
        }
    }

    fun addFeed(item: FeedItem) {
        FeedStore.get(appContext).add(item)
        _feed.value = FeedStore.get(appContext).list()
    }

    /** UI-only: drops one feed row and republishes the list. */
    fun removeFeed(id: String) {
        FeedStore.get(appContext).remove(id)
        _feed.value = FeedStore.get(appContext).list()
    }

    fun clearFeed() {
        FeedStore.get(appContext).clear()
        _feed.value = emptyList()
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

    suspend fun reconnect(): Boolean {
        val result = ensureClient().reconnect()
        refreshStatus()
        return result
    }

    suspend fun forgetPeer(nodeId: String): Boolean = ensureClient().forgetPeer(nodeId)

    suspend fun trustedPeers() = ensureClient().trustedPeers()

    suspend fun remoteRoots(): List<FfiRemoteRoot> = ensureClient().remoteRoots()

    suspend fun listDir(root: String, rel: String): List<FfiEntry> = ensureClient().listRemoteDir(root, rel)

    suspend fun thumbnail(root: String, rel: String): ByteArray = ensureClient().requestThumbnail(root, rel)

    suspend fun download(root: String, rel: String, destRel: String): String =
        ensureClient().fetchFile(root, rel, destRel)

    suspend fun deleteRemote(root: String, rel: String) {
        ensureClient().deleteRemote(root, rel)
    }

    suspend fun upload(root: String, rel: String): String = ensureClient().pushFile(root, rel)

    suspend fun controlTransfer(transferId: String, action: FfiTransferAction) {
        ensureClient().controlTransfer(transferId, action)
    }

    suspend fun exportLogs(): String = ensureClient().exportLogs()

    suspend fun shutdown() {
        runCatching { client?.shutdown() }
        client = null
        _started.value = false
        poller?.cancel()
        poller = null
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

    fun exceptionMessage(t: Throwable): String = when (t) {
        is FfiException -> t.message ?: "核心错误"
        else -> t.message ?: t.javaClass.simpleName
    }
}
