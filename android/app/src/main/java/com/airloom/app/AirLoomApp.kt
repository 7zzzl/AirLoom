package com.airloom.app

import android.app.Application
import android.util.Log
import androidx.appcompat.app.AppCompatDelegate
import com.airloom.app.service.BackgroundBootstrap
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.NotificationHelper

class AirLoomApp : Application() {
    override fun onCreate() {
        super.onCreate()
        // Never let a restricted/cold-boot API take the whole process down before the UI
        // has a chance to attach. Each block is independently recoverable.
        runCatching {
            // Hard light-only app: never follow the system dark theme (SPEC.md §2.1).
            AppCompatDelegate.setDefaultNightMode(AppCompatDelegate.MODE_NIGHT_NO)
        }.onFailure { Log.w(TAG, "night mode init failed", it) }

        runCatching {
            if (BackgroundBootstrap.isUserUnlocked(this)) {
                CoreHolder.attach(this)
                NotificationHelper.cleanupLegacyChannels(this)
            }
        }.onFailure { Log.w(TAG, "foreground state init failed", it) }

        runCatching {
            BackgroundBootstrap.ensureStarted(this, "application")
        }.onFailure { Log.w(TAG, "background bootstrap failed", it) }
    }

    private companion object {
        const val TAG = "AirLoomApp"
    }
}
