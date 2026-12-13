package com.airloom.app.service

import android.app.Notification
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Base64
import android.util.Log
import androidx.core.graphics.drawable.toBitmap
import com.airloom.app.data.AppSettings
import com.airloom.app.data.FeedItem
import com.airloom.app.data.NotifyDiag
import com.airloom.app.data.NotifyDiagStore
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.NotificationImages
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import uniffi.airloom_core.FfiNotificationImage
import java.io.ByteArrayOutputStream

/**
 * Mirrors user-visible notifications to the phone feed and the paired PC.
 *
 * Noise control happens here first: ongoing / foreground-service / group
 * summary / progress notifications are dropped with a diagnostic reason.
 * Only after that are app metadata, a 96 px icon and the full text extracted.
 */
class AirLoomNotificationListener : NotificationListenerService() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val recent = mutableMapOf<String, Long>()

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        if (sbn.packageName == packageName) return
        val notification = sbn.notification ?: return
        val settings = AppSettings.get(this)
        val appName = appLabel(sbn.packageName)

        val reason = filterReason(notification, sbn)
        if (reason != null) {
            NotifyDiagStore.add(
                this,
                NotifyDiag(
                    packageName = sbn.packageName,
                    appName = appName,
                    title = notification.extras?.getCharSequence(Notification.EXTRA_TITLE)?.toString().orEmpty(),
                    reason = reason,
                ),
            )
            return
        }

        if (!settings.notificationForward) {
            diag(sbn, appName, "通知转发已关闭")
            return
        }
        if (!settings.notifyAllApps && sbn.packageName !in settings.notifyWhitelist) {
            diag(sbn, appName, "不在转发白名单")
            return
        }

        val extras = notification.extras ?: return
        val title = extras.getCharSequence(Notification.EXTRA_TITLE)?.toString()?.trim().orEmpty()
        val text = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString()?.trim().orEmpty()
        val bigText = extras.getCharSequence(Notification.EXTRA_BIG_TEXT)?.toString()?.trim().orEmpty()
        val body = if (bigText.length > text.length) bigText else text
        if (title.isEmpty() && body.isEmpty()) {
            diag(sbn, appName, "没有可读内容")
            return
        }

        val dedupKey = "${sbn.packageName}\u001f$title\u001f$body"
        val now = System.currentTimeMillis()
        synchronized(recent) {
            recent.entries.removeAll { now - it.value > 2_000 }
            val previous = recent[dedupKey]
            if (previous != null && now - previous < 2_000) return
            recent[dedupKey] = now
        }

        val icon = iconDataUrl(sbn.packageName)
        val iconBytes = icon?.substringAfter("base64,")?.let {
            runCatching { Base64.decode(it, Base64.NO_WRAP) }.getOrNull()
        }
        val postedAt = sbn.postTime.takeIf { it > 0 } ?: now
        scope.launch {
            val pictures = runCatching { NotificationImages.extract(this@AirLoomNotificationListener, notification) }
                .getOrDefault(emptyList())
            val imageUrls = pictures.map {
                "data:${it.mime};base64," + Base64.encodeToString(it.bytes, Base64.NO_WRAP)
            }
            CoreHolder.addFeed(
                FeedItem(
                    kind = "notification",
                    title = title.ifBlank { appName },
                    text = body,
                    source = "phone",
                    appName = appName,
                    packageName = sbn.packageName,
                    icon = icon,
                    images = imageUrls,
                ),
            )
            if (!CoreHolder.isOnline()) return@launch
            val images = pictures.map {
                FfiNotificationImage(
                    mime = it.mime,
                    width = it.width.toUInt(),
                    height = it.height.toUInt(),
                    data = it.bytes,
                )
            }
            runCatching {
                CoreHolder.ensureClient().sendNotification(
                    sbn.packageName,
                    appName,
                    title,
                    body,
                    iconBytes,
                    images,
                    postedAt.toULong(),
                )
            }.onFailure { Log.d(TAG, "forward skipped: ${it.message}") }
        }
    }

    /** Returns a human-readable reason when the notification is service noise. */
    private fun filterReason(notification: Notification, sbn: StatusBarNotification): String? {
        val flags = notification.flags
        if (flags and Notification.FLAG_FOREGROUND_SERVICE != 0) return "前台服务常驻通知"
        if (flags and Notification.FLAG_ONGOING_EVENT != 0) return "常驻/进行中通知"
        if (flags and Notification.FLAG_GROUP_SUMMARY != 0) return "分组摘要"
        if (notification.extras?.getBoolean("android.isGroupSummary") == true) return "分组摘要"
        if (sbn.isOngoing) return "常驻/进行中通知"
        val extras = notification.extras
        val progressMax = extras?.getInt(Notification.EXTRA_PROGRESS_MAX, 0) ?: 0
        val indeterminate = extras?.getBoolean(Notification.EXTRA_PROGRESS_INDETERMINATE) == true
        if (progressMax > 0 || indeterminate) return "进度通知"
        return when (notification.category) {
            Notification.CATEGORY_SERVICE -> "系统服务类通知"
            Notification.CATEGORY_PROGRESS -> "进度通知"
            Notification.CATEGORY_TRANSPORT -> "传输控制通知"
            else -> null
        }
    }

    private fun diag(sbn: StatusBarNotification, appName: String, reason: String) {
        NotifyDiagStore.add(
            this,
            NotifyDiag(
                packageName = sbn.packageName,
                appName = appName,
                title = sbn.notification?.extras?.getCharSequence(Notification.EXTRA_TITLE)?.toString().orEmpty(),
                reason = reason,
            ),
        )
    }

    private fun appLabel(pkg: String): String = runCatching {
        packageManager.getApplicationLabel(packageManager.getApplicationInfo(pkg, 0)).toString()
    }.getOrDefault(pkg)

    /** 96 px PNG data URL used by both feeds; cheap enough to carry inline. */
    private fun iconDataUrl(pkg: String): String? = runCatching {
        val drawable = packageManager.getApplicationIcon(pkg)
        val bitmap = drawable.toBitmap(96, 96, Bitmap.Config.ARGB_8888)
        val bytes = ByteArrayOutputStream().use { stream ->
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, stream)
            stream.toByteArray()
        }
        "data:image/png;base64," + Base64.encodeToString(bytes, Base64.NO_WRAP)
    }.getOrNull()

    companion object {
        private const val TAG = "AirLoomNotify"
    }
}
