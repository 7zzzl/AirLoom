package com.airloom.app.service

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.core.content.ContextCompat

/** Restarts [AirLoomService] when invoked by the onTaskRemoved fallback alarm. */
class ServiceRestartReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        runCatching {
            ContextCompat.startForegroundService(
                context.applicationContext,
                Intent(context.applicationContext, AirLoomService::class.java),
            )
        }.onFailure { err ->
            Log.w("AirLoomRestartRx", "restart foreground service failed: ${err.message}")
        }
    }
}
