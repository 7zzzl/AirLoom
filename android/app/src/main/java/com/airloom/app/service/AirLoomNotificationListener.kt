package com.airloom.app.service

import android.app.Notification
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Log
import com.airloom.app.data.AppSettings
import com.airloom.app.sync.CoreHolder
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

/**
 * Mirrors notifications to the paired PC. Three-stage noise control:
 * system flags -> core 2s dedup -> per-app 2/s rate limit; only whitelisted
 * packages are forwarded.
 */
class AirLoomNotificationListener : NotificationListenerService() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val rate = mutableMapOf<String, MutableList<Long>>()

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        if (sbn.packageName == packageName) return
        val n = sbn.notification ?: return
        val flags = n.flags
        if (flags and Notification.FLAG_ONGOING_EVENT != 0) return
        if (flags and Notification.FLAG_GROUP_SUMMARY != 0) return
        val settings = AppSettings.get(this)
        if (!settings.notificationForward) return
        if (sbn.packageName !in settings.notifyWhitelist) return
        if (!admitRate(sbn.packageName)) return

        val extras = n.extras ?: return
        val title = extras.getCharSequence(Notification.EXTRA_TITLE)?.toString()?.trim().orEmpty()
        var body = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString()?.trim().orEmpty()
        if (body.isEmpty()) {
            body = extras.getCharSequence(Notification.EXTRA_BIG_TEXT)?.toString()?.trim().orEmpty()
        }
        if (title.isEmpty() && body.isEmpty()) return
        val appName = runCatching {
            packageManager.getApplicationLabel(packageManager.getApplicationInfo(sbn.packageName, 0)).toString()
        }.getOrDefault(sbn.packageName)

        scope.launch {
            runCatching {
                if (!CoreHolder.isOnline()) return@runCatching
                CoreHolder.ensureClient().sendNotification(sbn.packageName, title, body)
            }.onFailure { Log.d(TAG, "forward skipped: ${it.message}") }
        }
    }

    /** At most 2 notifications per app per second. */
    private fun admitRate(pkg: String): Boolean {
        val now = System.currentTimeMillis()
        val list = rate.getOrPut(pkg) { mutableListOf() }
        synchronized(list) {
            list.removeAll { now - it > 1000 }
            if (list.size >= 2) return false
            list.add(now)
            return true
        }
    }

    companion object {
        private const val TAG = "AirLoomNotify"
    }
}
