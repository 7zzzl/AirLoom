package com.airloom.app

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatDelegate
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.airloom.app.data.AppSettings
import com.airloom.app.service.AirLoomService
import com.airloom.app.sync.ShortcutHelper
import com.airloom.app.sync.ShizukuBridge
import com.airloom.app.ui.AirLoomRoot
import com.airloom.app.ui.theme.AirLoomTheme

class MainActivity : ComponentActivity() {
    private val permissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { result ->
            if (result[Manifest.permission.BLUETOOTH_SCAN] == true ||
                result[Manifest.permission.BLUETOOTH_CONNECT] == true
            ) {
                runCatching {
                    startService(
                        Intent(this, AirLoomService::class.java)
                            .setAction(AirLoomService.ACTION_NEARBY),
                    )
                }
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        // Hard light-only app, regardless of the system dark theme (SPEC.md).
        AppCompatDelegate.setDefaultNightMode(AppCompatDelegate.MODE_NIGHT_NO)
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        val controller = WindowInsetsControllerCompat(window, window.decorView)
        controller.isAppearanceLightStatusBars = true
        controller.isAppearanceLightNavigationBars = true
        window.statusBarColor = 0xFFECEFF4.toInt()
        window.navigationBarColor = 0xFFECEFF4.toInt()

        requestPermissions()
        ShortcutHelper.publish(this)
        startConnectionService()
        maybeRequestShizuku()

        setContent {
            AirLoomTheme {
                AirLoomRoot()
            }
        }
    }

    private fun requestPermissions() {
        val needed = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= 33) {
            needed += Manifest.permission.POST_NOTIFICATIONS
            needed += Manifest.permission.READ_MEDIA_IMAGES
        } else {
            needed += Manifest.permission.READ_EXTERNAL_STORAGE
            if (Build.VERSION.SDK_INT < 29) {
                needed += Manifest.permission.WRITE_EXTERNAL_STORAGE
            }
        }
        if (Build.VERSION.SDK_INT >= 31) {
            needed += Manifest.permission.BLUETOOTH_SCAN
            needed += Manifest.permission.BLUETOOTH_CONNECT
        }
        if (Build.VERSION.SDK_INT >= 33) {
            needed += Manifest.permission.NEARBY_WIFI_DEVICES
        }
        needed += Manifest.permission.CAMERA
        val missing = needed.filter {
            ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED
        }
        if (missing.isNotEmpty()) permissionLauncher.launch(missing.toTypedArray())
    }

    private fun startConnectionService() {
        runCatching { ContextCompat.startForegroundService(this, Intent(this, AirLoomService::class.java)) }
    }

    private fun maybeRequestShizuku() {
        if (AppSettings.get(this).clipboardMode != com.airloom.app.data.ClipboardMode.SHIZUKU) return
        runCatching {
            if (ShizukuBridge.isReady() && !ShizukuBridge.hasPermission()) {
                ShizukuBridge.requestPermission()
            }
        }
    }

}
