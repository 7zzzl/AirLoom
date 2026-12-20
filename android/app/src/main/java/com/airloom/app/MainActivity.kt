package com.airloom.app

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatDelegate
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.lifecycleScope
import com.airloom.app.data.AppSettings
import com.airloom.app.service.BackgroundBootstrap
import com.airloom.app.service.TaskRemovalWatchService
import com.airloom.app.sync.BluetoothNearby
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.sync.NearbyLink
import com.airloom.app.sync.ShortcutHelper
import com.airloom.app.ui.AirLoomRoot
import com.airloom.app.ui.FullscreenPreviewHost
import com.airloom.app.ui.components.BluetoothIntroDialog
import com.airloom.app.ui.theme.AirLoomTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    /** 蓝牙近场 onboarding card; shown at most once (see AppSettings.bluetoothIntroAsked). */
    private val bluetoothIntro = mutableStateOf(false)

    /** Single pending foreground catch-up; cancelled on pause or window focus loss. */
    private var clipboardCatchUpJob: Job? = null

    @Volatile
    private var clipboardWindowFocused = false

    private val permissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { }

    private val bluetoothPermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { result ->
            AppSettings.get(this).bluetoothIntroAsked = true
            val advertise = result[Manifest.permission.BLUETOOTH_ADVERTISE] == true
            val connect = result[Manifest.permission.BLUETOOTH_CONNECT] == true
            if (advertise && connect) startNearby()
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        // Hard light-only app, regardless of the system dark theme (SPEC.md).
        AppCompatDelegate.setDefaultNightMode(AppCompatDelegate.MODE_NIGHT_NO)
        super.onCreate(savedInstanceState)
        // The application may have started in direct-boot mode (locked storage), in
        // which case its onCreate skipped attachment.  Attach again on this entry.
        CoreHolder.attachIfNeeded(this)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        val controller = WindowInsetsControllerCompat(window, window.decorView)
        controller.isAppearanceLightStatusBars = true
        controller.isAppearanceLightNavigationBars = true
        // Edge-to-Edge 透明系统栏：浅色界面内容直接铺到状态栏下方，图标始终为深色。
        window.statusBarColor = android.graphics.Color.TRANSPARENT
        window.navigationBarColor = android.graphics.Color.TRANSPARENT

        setContent {
            AirLoomTheme {
                Box(Modifier.fillMaxSize()) {
                    AirLoomRoot()
                    // 全屏预览覆盖层挂在 Activity 根部最顶层：共用同一窗口与浅色状态栏，无独立 Dialog 暗幕。
                    FullscreenPreviewHost()
                }
                LaunchedEffect(Unit) {
                    // Let the regular runtime prompts settle before the card.
                    kotlinx.coroutines.delay(1_200)
                    maybeAskBluetooth()
                }
                if (bluetoothIntro.value) {
                    BluetoothIntroDialog(
                        onAllow = {
                            bluetoothIntro.value = false
                            AppSettings.get(this).bluetoothIntroAsked = true
                            bluetoothPermissionLauncher.launch(BluetoothNearby.requiredPermissions())
                        },
                        onSkip = {
                            bluetoothIntro.value = false
                            AppSettings.get(this).bluetoothIntroAsked = true
                        },
                    )
                }
            }
        }

        // Keep frame 1 lightweight; dispatch non-blocking service/shortcut startup after first frame.
        lifecycleScope.launch(Dispatchers.IO) {
            ShortcutHelper.publish(this@MainActivity)
        }
        window.decorView.post {
            requestPermissions()
            startConnectionService()
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        // A notification or another explicit task entry can reuse this
        // singleTask activity without a fresh onResume. Treat it as a
        // foreground wake so the deep-sleep gate is cleared deterministically.
        com.airloom.app.sync.CoreHolder.setAppForeground(true)
        com.airloom.app.sync.CoreHolder.wakeIrohForForeground()
    }

    override fun onResume() {
        super.onResume()
        // Foreground: iroh connection and LAN/Bluetooth probes start together.
        com.airloom.app.sync.CoreHolder.setAppForeground(true)
        // Re-register the notification-free task-removal hook if the system
        // reclaimed it while this Activity was in the background.
        startConnectionService()
        com.airloom.app.service.AirLoomNotificationListener.ensureBound(this)
        com.airloom.app.sync.CoreHolder.resumePendingApkInstall(this)?.let { msg ->
            android.widget.Toast.makeText(this, msg, android.widget.Toast.LENGTH_SHORT).show()
        }
        // Clipboard copies made in other apps do not emit a new OS callback once
        // AirLoom resumes. Re-read shortly after the activity regains focus.
        val focused = window.decorView.hasWindowFocus()
        clipboardWindowFocused = focused
        ClipboardBridge.setAppWindowFocus(focused)
        if (focused) scheduleClipboardCatchUp(350L) else cancelClipboardCatchUp()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        clipboardWindowFocused = hasFocus
        ClipboardBridge.setAppWindowFocus(hasFocus)
        if (hasFocus) {
            // Android 10+ only allows clipboard reads from the focused app.
            // Catch up once focus is actually owned (covers returns from other apps).
            scheduleClipboardCatchUp(150L)
        } else {
            cancelClipboardCatchUp()
        }
    }

    override fun onPause() {
        super.onPause()
        clipboardWindowFocused = false
        ClipboardBridge.setAppWindowFocus(false)
        cancelClipboardCatchUp()
        // Background: both near-field paths down starts the hard five-minute
        // iroh countdown; sync activity never extends it.
        com.airloom.app.sync.CoreHolder.setAppForeground(false)
    }

    /**
     * Arms the foreground clipboard catch-up. onResume and onWindowFocusChanged
     * share one pending job, so a normal resume performs only the first read.
     */
    private fun scheduleClipboardCatchUp(delayMs: Long) {
        if (!clipboardWindowFocused) return
        if (clipboardCatchUpJob?.isActive == true) return
        clipboardCatchUpJob = lifecycleScope.launch(Dispatchers.IO) {
            kotlinx.coroutines.delay(delayMs)
            if (clipboardWindowFocused) ClipboardBridge.pollNow(applicationContext)
        }
    }

    private fun cancelClipboardCatchUp() {
        clipboardCatchUpJob?.cancel()
        clipboardCatchUpJob = null
    }

    private fun requestPermissions() {
        val needed = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= 33) {
            needed += Manifest.permission.READ_MEDIA_IMAGES
            needed += Manifest.permission.POST_NOTIFICATIONS
        } else {
            needed += Manifest.permission.READ_EXTERNAL_STORAGE
            if (Build.VERSION.SDK_INT < 29) {
                needed += Manifest.permission.WRITE_EXTERNAL_STORAGE
            }
        }
        // Android 9-12 require precise location for Wi-Fi Direct. Some Android 13+
        // builds (observed on Android 17) still enforce it at group creation even
        // after NEARBY_WIFI_DEVICES is granted, so request both via NearbyLink.
        needed += NearbyLink.wifiDirectRuntimePermissions()
        needed += Manifest.permission.CAMERA
        val missing = needed.filter {
            ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED
        }
        if (missing.isNotEmpty()) permissionLauncher.launch(missing.toTypedArray())
    }

    /**
     * Explains 蓝牙近场 in a light card before the runtime prompt. A skip or a
     * denial is remembered, so the app never asks again on its own; the
     * 蓝牙近场 settings row can retry.
     */
    private fun maybeAskBluetooth() {
        if (Build.VERSION.SDK_INT < 31) return
        if (BluetoothNearby.hasPermissions(this)) return
        if (AppSettings.get(this).bluetoothIntroAsked) return
        AppSettings.get(this).bluetoothIntroAsked = true
        bluetoothIntro.value = true
    }

    private fun startNearby() {
        BackgroundBootstrap.wakeNearby(this, "nearby_permission")
    }

    private fun startConnectionService() {
        BackgroundBootstrap.ensureStarted(this, "main_activity")
        // 以 Started + Foreground 方式常驻核心服务：划掉最近任务后继续保活
        // Rust 核心、蓝牙 RFCOMM、Iroh 与剪贴板/通知转发。
        runCatching {
            ContextCompat.startForegroundService(
                this,
                Intent(this, TaskRemovalWatchService::class.java),
            )
        }.onFailure { Log.w("AirLoomMain", "foreground keepalive service unavailable: ${it.message}") }
    }

}
