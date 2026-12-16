package com.airloom.app.service

import android.app.Notification
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.SystemClock
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Base64
import android.util.Log
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.airloom.app.data.AppSettings
import com.airloom.app.data.FeedItem
import com.airloom.app.sync.AppIconCache
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.NotificationImages
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import uniffi.airloom_core.FfiNotificationImage
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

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

    override fun onCreate() {
        super.onCreate()
        ensureCoreServiceAlive("onCreate")
    }

    override fun onListenerConnected() {
        super.onListenerConnected()
        isBound = true
        ensureCoreServiceAlive("onListenerConnected")
    }

    override fun onListenerDisconnected() {
        isBound = false
        super.onListenerDisconnected()
        ensureBound(this)
    }

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        isBound = true
        ensureCoreServiceAlive("onNotificationPosted")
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
        scope.launch {
            val pictures = runCatching {
                NotificationImages.extract(this@AirLoomNotificationListener, notification)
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
            // Layer 5: deliver now or queue into the 3-minute backfill buffer if reconnecting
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
        if (AirLoomService.isRunning && CoreHolder.started.value) return
        val now = SystemClock.elapsedRealtime()
        val prev = lastReviveAttemptMs.get()
        if (now - prev < REVIVE_DEBOUNCE_MS) return
        if (!lastReviveAttemptMs.compareAndSet(prev, now)) return

        val appCtx = applicationContext
        runCatching { CoreHolder.attachIfNeeded(appCtx) }
        if (!AirLoomService.isRunning) {
            val svcIntent = Intent(appCtx, AirLoomService::class.java)
            runCatching {
                ContextCompat.startForegroundService(appCtx, svcIntent)
            }.onFailure { err ->
                Log.w(TAG, "[$trigger] startForegroundService blocked: ${err.message}")
                runCatching { appCtx.startService(svcIntent) }
                    .onFailure { fallbackErr ->
                        Log.w(TAG, "[$trigger] startService fallback blocked: ${fallbackErr.message}")
                    }
            }
        }
        scope.launch {
            runCatching {
                CoreHolder.ensureClient()
                CoreHolder.triggerFastReconnect()
            }.onFailure { err ->
                Log.w(TAG, "[$trigger] core revive failed: ${err.message}")
            }
        }
    }

    companion object {
        private const val TAG = "AirLoomNotifyAnchor"
        private const val DEDUP_WINDOW_MS = 4_000L
        private const val GROUP_CHILD_WINDOW_MS = 2_500L
        private const val REVIVE_DEBOUNCE_MS = 3_000L
        private val lastReviveAttemptMs = AtomicLong(0L)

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
