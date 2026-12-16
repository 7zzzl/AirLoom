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
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateOf
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.lifecycleScope
import com.airloom.app.data.AppSettings
import com.airloom.app.service.AirLoomService
import com.airloom.app.sync.BluetoothNearby
import com.airloom.app.sync.ShortcutHelper
import com.airloom.app.sync.ShizukuBridge
import com.airloom.app.ui.AirLoomRoot
import com.airloom.app.ui.components.BluetoothIntroDialog
import com.airloom.app.ui.theme.AirLoomTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    /** 蓝牙近场 onboarding card; shown at most once (see AppSettings.bluetoothIntroAsked). */
    private val bluetoothIntro = mutableStateOf(false)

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
        WindowCompat.setDecorFitsSystemWindows(window, false)
        val controller = WindowInsetsControllerCompat(window, window.decorView)
        controller.isAppearanceLightStatusBars = true
        controller.isAppearanceLightNavigationBars = true
        window.statusBarColor = 0xFFECEFF4.toInt()
        window.navigationBarColor = 0xFFECEFF4.toInt()

        setContent {
            AirLoomTheme {
                AirLoomRoot()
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
            maybeRequestShizuku()
        }
    }

    override fun onResume() {
        super.onResume()
        com.airloom.app.sync.CoreHolder.triggerFastReconnect()
        com.airloom.app.service.AirLoomNotificationListener.ensureBound(this)
        com.airloom.app.sync.CoreHolder.resumePendingApkInstall(this)?.let { msg ->
            android.widget.Toast.makeText(this, msg, android.widget.Toast.LENGTH_SHORT).show()
        }
    }

    private fun requestPermissions() {
        val needed = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= 33) {
            needed += Manifest.permission.READ_MEDIA_IMAGES
        } else {
            needed += Manifest.permission.READ_EXTERNAL_STORAGE
            if (Build.VERSION.SDK_INT < 29) {
                needed += Manifest.permission.WRITE_EXTERNAL_STORAGE
            }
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
        runCatching {
            startService(
                Intent(this, AirLoomService::class.java).setAction(AirLoomService.ACTION_NEARBY),
            )
        }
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
