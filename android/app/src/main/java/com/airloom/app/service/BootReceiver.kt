package com.airloom.app.service

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.core.content.ContextCompat

/** Restores the connection after reboot / app update when the OS permits it. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val action = intent.action ?: return
        if (action != Intent.ACTION_BOOT_COMPLETED && action != Intent.ACTION_MY_PACKAGE_REPLACED) return
        runCatching {
            ContextCompat.startForegroundService(
                context,
                Intent(context, AirLoomService::class.java),
            )
        }.onFailure {
            // Android 15 blocks dataSync FGS starts from BOOT_COMPLETED; opening the
            // app once is enough to restore the sticky service.
            Log.i("AirLoomBoot", "service start deferred: ${it.message}")
        }
    }
}
