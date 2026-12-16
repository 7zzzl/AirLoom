package com.airloom.app.sync

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import androidx.core.app.NotificationCompat
import com.airloom.app.MainActivity
import com.airloom.app.R

object NotificationHelper {
    const val CHANNEL_SERVICE = "airloom_service"
    const val CHANNEL_SYNC = "airloom_sync"
    const val CHANNEL_REMOTE = "airloom_remote"
    const val SERVICE_NOTIFICATION_ID = 1001

    fun createChannels(context: Context) {
        val nm = context.getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_SERVICE, context.getString(R.string.channel_service), NotificationManager.IMPORTANCE_MIN).apply {
                setShowBadge(false)
                setSound(null, null)
                enableLights(false)
                enableVibration(false)
            },
        )
        runCatching { nm.deleteNotificationChannel(CHANNEL_SYNC) }
        runCatching { nm.deleteNotificationChannel(CHANNEL_REMOTE) }
    }

    fun serviceNotification(context: Context, title: String, text: String): Notification =
        NotificationCompat.Builder(context, CHANNEL_SERVICE)
            .setSmallIcon(android.R.drawable.stat_sys_upload_done)
            .setContentTitle(title)
            .setContentText(text)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .setSilent(true)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setContentIntent(
                PendingIntent.getActivity(
                    context,
                    0,
                    Intent(context, MainActivity::class.java),
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                ),
            )
            .build()

    fun postRemote(context: Context, packageName: String, title: String, body: String) {
        // 0-notification silent background mode: never post Android system notifications.
    }

    fun notifySync(context: Context, title: String, text: String) {
        // 0-notification silent background mode: never post Android system notifications.
    }
}
