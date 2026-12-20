package com.airloom.app.sync

import android.app.NotificationManager
import android.content.Context

/**
 * Keeps the app strictly notification-free while removing channels created by
 * earlier builds (including the retired foreground-service channel).
 */
object NotificationHelper {
    private const val CHANNEL_SERVICE = "airloom_service"
    private const val CHANNEL_SYNC = "airloom_sync"
    private const val CHANNEL_REMOTE = "airloom_remote"

    /** Deletes legacy channels once per process start; deleting a channel also removes its notifications. */
    fun cleanupLegacyChannels(context: Context) {
        val nm = context.getSystemService(NotificationManager::class.java) ?: return
        for (channelId in listOf(CHANNEL_SERVICE, CHANNEL_SYNC, CHANNEL_REMOTE)) {
            runCatching { nm.deleteNotificationChannel(channelId) }
        }
    }

    fun postRemote(context: Context, packageName: String, title: String, body: String) {
        // 0-notification silent background mode: never post Android system notifications.
    }

    fun notifySync(context: Context, title: String, text: String) {
        // 0-notification silent background mode: never post Android system notifications.
    }
}
