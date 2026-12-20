package com.airloom.app.service

import android.app.Notification
import android.content.ComponentName
import android.content.Context
import android.os.Build
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Base64
import android.util.Log
import androidx.core.app.NotificationManagerCompat
import com.airloom.app.data.AppSettings
import com.airloom.app.data.FeedItem
import com.airloom.app.sync.AppIconCache
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.NotificationImages
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import uniffi.airloom_core.FfiNotificationImage
import java.util.concurrent.ConcurrentHashMap

/**
 * Mirrors user-visible notifications to the phone feed and paired PC through a
 * strict 5-layer pipeline:
 * 1. Whitelist-only + unbypassable system noise blacklist
 * 2. Nature filtering (ongoing/foreground/progress dropped; smart group-summary rescue)
 * 3. Multi-template text extraction (MessagingStyle -> BigText -> Lines -> Text -> Ticker)
 * 4. 4s short-window fingerprint dedup
 * 5. Disconnect 3-minute backfill buffer + auto-rebind self-healing
 */
class AirLoomNotificationListener : NotificationListenerService() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val recentFingerprints = HashMap<String, Long>()
    private val recentGroupChildren = ConcurrentHashMap<String, Long>()

    /**
     * B25: the system callback only captures the (already immutable) system
     * snapshot and does a non-blocking trySend here. One IO worker drains this
     * per-service inbox in order; on overflow the oldest waiting snapshot is
     * dropped so memory stays bounded and the newest notification still wins.
     */
    private val workerLock = Any()
    private var inbox: Channel<StatusBarNotification>? = null
    private var workerJob: Job? = null
    private var destroyed = false

    override fun onCreate() {
        super.onCreate()
        synchronized(workerLock) { destroyed = false }
        ensureCoreServiceAlive("onCreate")
    }

    override fun onListenerConnected() {
        super.onListenerConnected()
        isBound = true
        ensureWorker()
        ensureCoreServiceAlive("onListenerConnected")
    }

    override fun onListenerDisconnected() {
        isBound = false
        // The binding is gone: stop the consumer and discard waiting snapshots.
        // The worker Job is kept until it has fully finished; if a notification
        // races in, its successor is only started from the old Job's completion,
        // so notification processing never overlaps.
        stopWorker()
        super.onListenerDisconnected()
        ensureBound(this)
    }

    override fun onDestroy() {
        isBound = false
        synchronized(workerLock) { destroyed = true }
        stopWorker()
        scope.cancel()
        super.onDestroy()
    }

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        isBound = true
        try {
            // B25: main-thread budget is only a package-name peek + trySend.
            // AppSettings.get, AppIconCache.get (PackageManager + PNG + disk),
            // filtering, dedup and the offline queue all run on the IO worker.
            val pkg = sbn.packageName
            if (pkg == null || pkg == packageName) return
            val pending = ensureWorker()
            // A closed channel (disconnect/destroy race) or a full channel with
            // DROP_OLDEST never throws and never blocks the system callback.
            pending.trySend(sbn)
        } catch (err: Throwable) {
            Log.w(TAG, "notification enqueue skipped: ${err.message}")
        }
    }

    /**
     * Returns the live inbox, creating it and (re)starting the single worker
     * when necessary. Must be called from the system callback thread; the lock
     * is only held for tiny, non-blocking bookkeeping.
     */
    private fun ensureWorker(): Channel<StatusBarNotification> {
        synchronized(workerLock) {
            // stopWorker() nulls inbox before cancelling its channel, so a
            // non-null inbox is always an open channel owned by this instance.
            inbox?.let { return it }
            val fresh = Channel<StatusBarNotification>(
                capacity = INBOX_CAPACITY,
                onBufferOverflow = BufferOverflow.DROP_OLDEST,
            )
            inbox = fresh
            val previous = workerJob
            if (previous != null && !previous.isCompleted) {
                // Never let a cancelled-but-still-unwinding worker overlap its
                // successor. invokeOnCompletion runs immediately if it just
                // completed, and on the final completion otherwise.
                previous.invokeOnCompletion { startWorker(fresh, previous) }
            } else {
                startWorker(fresh, previous)
            }
            return fresh
        }
    }

    private fun startWorker(channel: Channel<StatusBarNotification>, predecessor: Job?) {
        synchronized(workerLock) {
            if (destroyed || inbox !== channel) return
            if (workerJob !== predecessor) return
            workerJob = scope.launch(Dispatchers.IO) { consumeNotifications(channel) }
        }
    }

    private fun stopWorker() {
        synchronized(workerLock) {
            val current = inbox
            inbox = null
            // cancel() drops buffered snapshots too (close() would let the
            // consumer drain them before finishing).
            current?.cancel()
            workerJob?.cancel()
        }
    }

    /** The only consumer of [channel]: strictly sequential, IO dispatcher. */
    private suspend fun consumeNotifications(channel: Channel<StatusBarNotification>) {
        for (sbn in channel) {
            try {
                processNotification(sbn)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (err: Throwable) {
                Log.w(TAG, "notification processing skipped: ${err.message}")
            }
        }
    }

    /**
     * Full 5-layer notification pipeline, off the main thread and serialized
     * per listener: AppSettings/AppIconCache reads, whitelist & nature filters,
     * group-summary suppression, 4s dedup, image extraction, phone feed and the
     * 200-entry persistent offline queue (via CoreHolder) all keep their
     * original order and semantics.
     */
    private suspend fun processNotification(sbn: StatusBarNotification) {
        runCatching { ensureCoreServiceAlive("onNotificationPosted") }
            .onFailure { Log.w(TAG, "notification bootstrap failed: ${it.message}") }
        val pkg = sbn.packageName ?: return
        if (pkg == packageName) return
        val notification = sbn.notification ?: return
        val extras = notification.extras ?: return
        val settings = AppSettings.get(this)

        // Layer 1: strict whitelist + hard system noise blacklist
        if (pkg in NOISE_PACKAGES) return
        val meta = AppIconCache.get(this, pkg)
        val appName = meta.appName
        val rawTitle = extras.getCharSequence(Notification.EXTRA_CONVERSATION_TITLE)?.toString()?.trim()
            ?.takeIf { it.isNotEmpty() }
            ?: extras.getCharSequence(Notification.EXTRA_TITLE)?.toString()?.trim().orEmpty()
        if (isNoisySystemTitle(appName) || isNoisySystemTitle(rawTitle)) return
        if (!settings.notificationForward) return
        if (pkg !in settings.notifyWhitelist) return

        // Layer 2: notification nature filter + smart group summary handling
        if (isHardFilteredNature(notification, sbn)) return
        val isSummary = (notification.flags and Notification.FLAG_GROUP_SUMMARY) != 0 ||
            extras.getBoolean("android.isGroupSummary", false)
        val groupKey = "$pkg|${sbn.groupKey.orEmpty()}"
        val now = System.currentTimeMillis()
        if (!isSummary) {
            recentGroupChildren[groupKey] = now
            pruneGroupChildren(now)
        } else {
            val childAt = recentGroupChildren[groupKey]
            if (childAt != null && now - childAt <= GROUP_CHILD_WINDOW_MS) {
                return
            }
        }

        // Layer 3: multi-template full body extraction
        val extracted = extractContent(notification, appName, rawTitle) ?: return
        val (title, body) = extracted

        // Layer 4: 4-second short-window fingerprint dedup
        val fingerprint = "$pkg\u001f$title\u001f$body"
        synchronized(recentFingerprints) {
            recentFingerprints.entries.removeAll { now - it.value > DEDUP_WINDOW_MS }
            val previous = recentFingerprints[fingerprint]
            if (previous != null && now - previous < DEDUP_WINDOW_MS) return
            recentFingerprints[fingerprint] = now
        }

        val postedAt = sbn.postTime.takeIf { it > 0 } ?: now
        val pictures = runCatching {
            NotificationImages.extract(this, notification)
        }.getOrDefault(emptyList())
        val imageUrls = pictures.map {
            "data:${it.mime};base64," + Base64.encodeToString(it.bytes, Base64.NO_WRAP)
        }
        CoreHolder.addFeed(
            FeedItem(
                kind = "notification",
                title = title,
                text = body,
                source = "phone",
                appName = appName,
                packageName = pkg,
                icon = meta.dataUrl,
                images = imageUrls,
            ),
        )
        val ffiImages = pictures.map {
            FfiNotificationImage(
                mime = it.mime,
                width = it.width.toUInt(),
                height = it.height.toUInt(),
                data = it.bytes,
            )
        }
        // Layer 5: deliver now or queue into the 3-minute backfill buffer if reconnecting.
        // Both calls are already off the main thread: CoreHolder persists the
        // item synchronously (bounded 200-entry queue) and starts its own IO
        // flush; it never suspends this worker on the native send.
        CoreHolder.sendOrQueueNotification(
            packageName = pkg,
            appName = appName,
            title = title,
            body = body,
            iconPng = meta.pngBytes,
            images = ffiImages,
            postedMs = postedAt,
        )
    }

    private fun isHardFilteredNature(notification: Notification, sbn: StatusBarNotification): Boolean {
        val flags = notification.flags
        if (flags and Notification.FLAG_FOREGROUND_SERVICE != 0) return true
        if (flags and Notification.FLAG_ONGOING_EVENT != 0) return true
        if (sbn.isOngoing) return true
        val extras = notification.extras
        val progressMax = extras?.getInt(Notification.EXTRA_PROGRESS_MAX, 0) ?: 0
        val indeterminate = extras?.getBoolean(Notification.EXTRA_PROGRESS_INDETERMINATE) == true
        if (progressMax > 0 || indeterminate) return true
        return when (notification.category) {
            Notification.CATEGORY_SERVICE,
            Notification.CATEGORY_PROGRESS,
            Notification.CATEGORY_TRANSPORT -> true
            else -> false
        }
    }

    private fun extractContent(
        notification: Notification,
        appName: String,
        rawTitle: String,
    ): Pair<String, String>? {
        val extras = notification.extras ?: return null
        var title = rawTitle
        var body = ""

        // 1. MessagingStyle messages (latest "sender: text")
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            @Suppress("DEPRECATION")
            val rawBundles = extras.getParcelableArray(Notification.EXTRA_MESSAGES)
            val parsed = rawBundles?.let {
                runCatching { Notification.MessagingStyle.Message.getMessagesFromBundleArray(it) }.getOrNull()
            }
            val latest = parsed?.lastOrNull { !it.text.isNullOrBlank() }
            if (latest != null) {
                val msgText = latest.text.toString().trim()
                val sender = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                    latest.senderPerson?.name?.toString()?.trim().orEmpty()
                } else {
                    @Suppress("DEPRECATION")
                    latest.sender?.toString()?.trim().orEmpty()
                }
                body = if (sender.isNotEmpty() && sender != title) "$sender：$msgText" else msgText
            }
        }

        // 2. BigText
        if (body.isEmpty()) {
            body = extras.getCharSequence(Notification.EXTRA_BIG_TEXT)?.toString()?.trim().orEmpty()
        }

        // 3. InboxStyle text lines (latest non-blank line)
        if (body.isEmpty()) {
            val lines = extras.getCharSequenceArray(Notification.EXTRA_TEXT_LINES)
            body = lines?.lastOrNull { !it.isNullOrBlank() }?.toString()?.trim().orEmpty()
        }

        // 4. Standard text
        if (body.isEmpty()) {
            body = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString()?.trim().orEmpty()
        }

        // 5. Fallback tickerText
        if (body.isEmpty()) {
            body = notification.tickerText?.toString()?.trim().orEmpty()
        }

        if (title.isEmpty() && body.isEmpty()) return null
        if (body.isEmpty() && title == appName) return null
        if (title.isEmpty()) title = appName
        return title to body
    }

    private fun pruneGroupChildren(now: Long) {
        if (recentGroupChildren.size <= 32) return
        val it = recentGroupChildren.entries.iterator()
        while (it.hasNext()) {
            if (now - it.next().value > GROUP_CHILD_WINDOW_MS * 2) it.remove()
        }
    }

    private fun isNoisySystemTitle(value: String): Boolean {
        if (value.isBlank()) return false
        return NOISE_KEYWORDS.any { value.contains(it, ignoreCase = true) }
    }

    private fun ensureCoreServiceAlive(trigger: String) {
        // Listener events are a system-controlled revival path.  Keep it
        // notification-free: the shared bootstrap restores the light core,
        // then asks the system to rebind this listener.  It must not start the
        // foreground service or force an Iroh reconnect from the background.
        BackgroundBootstrap.ensureStarted(applicationContext, "notification:$trigger")
    }

    companion object {
        private const val TAG = "AirLoomNotifyAnchor"
        /** Bounded worker inbox: overflow drops the oldest waiting snapshot. */
        private const val INBOX_CAPACITY = 64
        private const val DEDUP_WINDOW_MS = 4_000L
        private const val GROUP_CHILD_WINDOW_MS = 2_500L

        @Volatile
        var isBound: Boolean = false
            private set

        fun ensureBound(context: Context) {
            val appCtx = context.applicationContext
            val enabled = runCatching {
                NotificationManagerCompat.getEnabledListenerPackages(appCtx).contains(appCtx.packageName)
            }.getOrDefault(false)
            if (!enabled || isBound) return
            runCatching {
                requestRebind(ComponentName(appCtx, AirLoomNotificationListener::class.java))
            }
        }

        private val NOISE_PACKAGES = setOf(
            "android",
            "com.android.mtp",
            "com.android.systemui",
            "com.android.providers.downloads",
            "com.android.providers.downloads.ui",
            "com.android.packageinstaller",
            "com.google.android.packageinstaller",
            "com.miui.screenrecorder",
            "com.miui.securitycenter",
            "com.lbe.security.miui",
            "com.xiaomi.mirror",
            "com.android.settings",
        )

        private val NOISE_KEYWORDS = listOf(
            "MTP 主机",
            "MTP Host",
            "屏幕录制",
            "系统界面",
            "下载管理",
            "正在通过 USB",
            "USB 调试",
            "USB debugging",
        )
    }
}
