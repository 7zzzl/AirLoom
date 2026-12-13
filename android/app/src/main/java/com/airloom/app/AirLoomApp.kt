package com.airloom.app

import android.app.Application
import androidx.appcompat.app.AppCompatDelegate
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.NotificationHelper

class AirLoomApp : Application() {
    override fun onCreate() {
        super.onCreate()
        // Hard light-only app: never follow the system dark theme (SPEC.md §2.1).
        AppCompatDelegate.setDefaultNightMode(AppCompatDelegate.MODE_NIGHT_NO)
        NativeContext.initialize(this)
        CoreHolder.attach(this)
        NotificationHelper.createChannels(this)
    }
}
