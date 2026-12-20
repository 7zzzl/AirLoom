package com.airloom.app.ui.components

import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.unit.sp
import com.airloom.app.ui.theme.AirSub

/**
 * One-time light card explaining the Bluetooth near-field link, shown before
 * the runtime permission prompt. Uses the shared AirLoom dialog surface:
 * blue "允许蓝牙" confirm, restrained "暂不开启" dismiss, and back/scrim also
 * count as skip. No emoji and no dark/system-dark styling.
 */
@Composable
fun BluetoothIntroDialog(onAllow: () -> Unit, onSkip: () -> Unit) {
    AirLoomDialog(
        onDismissRequest = onSkip,
        title = "蓝牙近场",
        confirmText = "允许蓝牙",
        onConfirm = onAllow,
        dismissText = "暂不开启",
    ) {
        Text(
            text = "蓝牙近场用于靠近时 0 流量同步与免流量传文件，不含设备名/个人信息，" +
                "仅有每 15 分钟轮换的动态暗号。",
            color = AirSub,
            fontSize = 13.sp,
            lineHeight = 20.sp,
        )
    }
}
