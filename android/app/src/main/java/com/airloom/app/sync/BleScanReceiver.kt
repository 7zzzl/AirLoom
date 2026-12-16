package com.airloom.app.sync

import android.bluetooth.le.BluetoothLeScanner
import android.bluetooth.le.ScanResult
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Build
import android.util.Log

/**
 * Receives hardware-filtered BLE PC beacon matches delivered via
 * [PendingIntent] even when the app is backgrounded or screen-off.
 */
class BleScanReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        if (intent?.action != BluetoothNearby.ACTION_BLE_SCAN) return
        val errorCode = intent.getIntExtra(BluetoothLeScanner.EXTRA_ERROR_CODE, -1)
        if (errorCode != -1) {
            Log.w(TAG, "PendingIntent BLE scan error=$errorCode")
            return
        }
        val results: List<ScanResult> = if (Build.VERSION.SDK_INT >= 33) {
            intent.getParcelableArrayListExtra(
                BluetoothLeScanner.EXTRA_LIST_SCAN_RESULT,
                ScanResult::class.java,
            ).orEmpty()
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableArrayListExtra<ScanResult>(BluetoothLeScanner.EXTRA_LIST_SCAN_RESULT).orEmpty()
        }
        if (results.isEmpty()) return
        val pendingResult = goAsync()
        BluetoothNearby.onPcBeaconSeen(context.applicationContext) {
            pendingResult.finish()
        }
    }

    private companion object {
        const val TAG = "AirLoomBleScanRx"
    }
}
