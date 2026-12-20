package com.airloom.app.util

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings

/**
 * One place for every system-settings jump in the app.
 *
 * Only public Android actions are used. If a standard page cannot be opened we fall back to this
 * app's system info page, and finally to the top-level Settings screen. No vendor-private
 * package or activity names are referenced.
 */
object SystemSettingsNavigator {
    fun openAppDetails(context: Context): Boolean {
        val appInfo = appDetailsIntent(context)
        if (start(context, appInfo)) return true
        return start(context, Intent(Settings.ACTION_SETTINGS))
    }

    fun openNotificationListenerSettings(context: Context): Boolean =
        startWithFallback(context, Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS))

    fun openBluetoothSettings(context: Context): Boolean =
        startWithFallback(context, Intent(Settings.ACTION_BLUETOOTH_SETTINGS))

    fun openWifiSettings(context: Context): Boolean =
        startWithFallback(context, Intent(Settings.ACTION_WIFI_SETTINGS))

    fun openLocationSettings(context: Context): Boolean =
        startWithFallback(context, Intent(Settings.ACTION_LOCATION_SOURCE_SETTINGS))

    fun openAllFilesAccess(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return openAppDetails(context)
        val intent = Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION).apply {
            data = Uri.parse("package:${context.packageName}")
        }
        return startWithFallback(context, intent)
    }

    fun openUnknownAppSources(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return openAppDetails(context)
        val intent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES).apply {
            data = Uri.parse("package:${context.packageName}")
        }
        return startWithFallback(context, intent)
    }

    /** 直达本应用指定通知渠道的单独开关页；不支持时降级到应用通知设置页。 */
    fun openChannelNotificationSettings(context: Context, channelId: String): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channelIntent = Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS).apply {
                putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
                putExtra(Settings.EXTRA_CHANNEL_ID, channelId)
            }
            if (start(context, channelIntent)) return true
        }
        val appNotificationIntent = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).apply {
            putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
        }
        return startWithFallback(context, appNotificationIntent)
    }

    private fun appDetailsIntent(context: Context): Intent =
        Intent(
            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.fromParts("package", context.packageName, null),
        )

    private fun startWithFallback(context: Context, primary: Intent): Boolean {
        if (start(context, primary)) return true
        if (start(context, appDetailsIntent(context))) return true
        return start(context, Intent(Settings.ACTION_SETTINGS))
    }

    private fun start(context: Context, intent: Intent): Boolean {
        val launch = Intent(intent)
        if (context.findActivity() == null) {
            launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        return try {
            context.startActivity(launch)
            true
        } catch (_: ActivityNotFoundException) {
            false
        } catch (_: SecurityException) {
            false
        } catch (_: RuntimeException) {
            false
        }
    }
}

/**
 * Walks a ContextWrapper chain to the Activity that hosts it, when there is one.
 * Some Compose call sites are handed a ContextWrapper rather than the Activity itself.
 */
fun Context.findActivity(): Activity? {
    var current: Context? = this
    while (current is ContextWrapper) {
        if (current is Activity) return current
        current = current.baseContext
    }
    return current as? Activity
}
