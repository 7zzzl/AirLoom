package com.airloom.app.service

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log

/**
 * Restores the light background standby after reboot or an app update.
 * This deliberately never starts the foreground service: the user should not
 * receive a new persistent notification just because the phone rebooted.
 */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val action = intent.action ?: return
        if (action != Intent.ACTION_BOOT_COMPLETED &&
            action != Intent.ACTION_LOCKED_BOOT_COMPLETED &&
            action != Intent.ACTION_MY_PACKAGE_REPLACED
        ) {
            return
        }
        val app = context.applicationContext
        if (!BackgroundBootstrap.isUserUnlocked(app)) {
            Log.i("AirLoomBoot", "boot deferred until user unlock: $action")
            return
        }
        runCatching {
            BackgroundBootstrap.ensureStarted(app, "boot:$action")
            // Keep the process alive while the light core initialization runs.
            BackgroundBootstrap.scheduleWake(app, "boot:$action", requireNetwork = false)
        }.onFailure {
            Log.i("AirLoomBoot", "background revival deferred: ${it.message}")
        }
    }
}
