package com.airloom.app.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import com.airloom.app.MainActivity
import com.airloom.app.R
import com.airloom.app.sync.CoreHolder

/**
 * 常驻前台服务：进程级保活核心节点、蓝牙 RFCOMM、Iroh 与剪贴板/通知转发。
 *
 * - 使用低重要度常驻通知 + connectedDevice|dataSync 前台类型；
 * - onTaskRemoved() 不停止服务也不取消通知，划掉最近任务后继续运行；
 * - START_STICKY 便于系统回收后按需重建，重建时再次确保核心与链路存活。
 */
class TaskRemovalWatchService : Service() {
    override fun onCreate() {
        super.onCreate()
        runCatching { ensureChannel(applicationContext) }
            .onFailure { Log.w(TAG, "notification channel init failed: ${it.message}") }
        runCatching { CoreHolder.attachIfNeeded(applicationContext) }
        runCatching { CoreHolder.setBackgroundServiceActive(true) }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        promoteToForeground()
        val app = applicationContext
        runCatching { BackgroundBootstrap.ensureStarted(app, "foreground_service") }
            .onFailure { Log.w(TAG, "bootstrap failed: ${it.message}") }
        runCatching { BackgroundBootstrap.ensureInProcessLinks(app, "foreground_service") }
            .onFailure { Log.w(TAG, "in-process links failed: ${it.message}") }
        runCatching { CoreHolder.setBackgroundServiceActive(true) }
        runCatching { CoreHolder.triggerFastReconnect() }
        return START_STICKY
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        super.onTaskRemoved(rootIntent)
        // 划掉最近任务后保持前台服务与通知存活，不调用 stopSelf()。
        val app = applicationContext
        runCatching { CoreHolder.setBackgroundServiceActive(true) }
        runCatching { BackgroundBootstrap.ensureStarted(app, "task_removed") }
            .onFailure { Log.w(TAG, "task-removed bootstrap failed: ${it.message}") }
        runCatching { BackgroundBootstrap.ensureInProcessLinks(app, "task_removed") }
            .onFailure { Log.w(TAG, "task-removed links failed: ${it.message}") }
        runCatching { CoreHolder.triggerFastReconnect() }
        runCatching { BackgroundBootstrap.scheduleWake(app, "task_removed", requireNetwork = false) }
            .onFailure { Log.w(TAG, "task-removed wake failed: ${it.message}") }
        // 某些系统实现会短暂降级前台状态，这里安全地重新确认前台通知。
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            runCatching { promoteToForeground() }
        }
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        // Android 15 对 dataSync 前台类型有 6 小时超时限制：优先切换到无超时的
        // connectedDevice 类型继续保活，无法切换时交回系统默认处理。
        Log.w(TAG, "foreground service timeout startId=$startId type=$fgsType")
        val recovered = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
            runCatching {
                startForeground(
                    NOTIFICATION_ID,
                    buildNotification(),
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
                )
                true
            }.getOrDefault(false)
        } else {
            false
        }
        if (!recovered) {
            super.onTimeout(startId, fgsType)
        }
    }

    override fun onDestroy() {
        // 系统正常回收时进程也会被清理；不主动释放核心或停止服务。
        runCatching { BackgroundBootstrap.ensureStarted(applicationContext, "service_destroyed") }
        super.onDestroy()
    }

    private fun promoteToForeground() {
        val notification = buildNotification()
        val combined = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE or
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
        } else {
            0
        }
        val started = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            runCatching {
                startForeground(NOTIFICATION_ID, notification, combined)
                true
            }.getOrElse { primaryError ->
                Log.w(TAG, "combined foreground type unavailable: ${primaryError.message}")
                runCatching {
                    startForeground(
                        NOTIFICATION_ID,
                        notification,
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
                    )
                    true
                }.getOrElse { fallbackError ->
                    Log.w(TAG, "dataSync foreground type unavailable: ${fallbackError.message}")
                    runCatching {
                        ServiceCompat.startForeground(
                            this,
                            NOTIFICATION_ID,
                            notification,
                            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
                            } else {
                                0
                            },
                        )
                        true
                    }.getOrDefault(false)
                }
            }
        } else {
            runCatching {
                startForeground(NOTIFICATION_ID, notification)
                true
            }.getOrDefault(false)
        }
        if (!started) Log.w(TAG, "foreground promotion failed; service stays started")
    }

    private fun buildNotification(): Notification {
        val openIntent = Intent(this, MainActivity::class.java).apply {
            addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        }
        val pendingFlags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        } else {
            PendingIntent.FLAG_UPDATE_CURRENT
        }
        val contentIntent = PendingIntent.getActivity(this, 0, openIntent, pendingFlags)
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_tile_clipboard)
            .setContentTitle("轻络正在后台运行")
            .setContentText("保持与电脑的连接和剪贴板同步")
            .setContentIntent(contentIntent)
            .setOngoing(true)
            .setAutoCancel(false)
            .setShowWhen(false)
            .setSilent(true)
            .setVisibility(NotificationCompat.VISIBILITY_SECRET)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .build()
    }

    companion object {
        private const val TAG = "AirLoomTaskWatch"

        /** 独立静默保活渠道 ID；旧渠道 [LEGACY_CHANNEL_ID] 会在创建时主动删除迁移。 */
        const val CHANNEL_ID = "airloom_keepalive_silent"
        const val LEGACY_CHANNEL_ID = "airloom_keepalive"
        const val NOTIFICATION_ID = 4102

        /**
         * 创建最低优先级且锁屏隐藏的保活渠道，并清理旧渠道，避免覆盖安装后沿用
         * 旧渠道的高优先级缓存。设置页跳转前也会调用它确保渠道已存在。
         */
        fun ensureChannel(context: Context) {
            val manager = context.getSystemService(NotificationManager::class.java) ?: return
            runCatching { manager.deleteNotificationChannel(LEGACY_CHANNEL_ID) }
            val channel = NotificationChannel(
                CHANNEL_ID,
                "后台运行通知",
                NotificationManager.IMPORTANCE_MIN,
            ).apply {
                description = "轻络后台运行时保持与电脑的连接，默认静默并在锁屏隐藏"
                lockscreenVisibility = Notification.VISIBILITY_SECRET
                setShowBadge(false)
                enableLights(false)
                enableVibration(false)
                setSound(null, null)
            }
            manager.createNotificationChannel(channel)
        }
    }
}
