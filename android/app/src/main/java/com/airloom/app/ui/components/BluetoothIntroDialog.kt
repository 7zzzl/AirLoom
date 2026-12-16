package com.airloom.app.ui.components

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.AirSub
import com.airloom.app.ui.theme.HeroShape

/**
 * One-time light card explaining the Bluetooth near-field link, shown before
 * the runtime permission prompt. No emoji, hard light theme, same dialog shape
 * as the pairing card.
 */
@Composable
fun BluetoothIntroDialog(onAllow: () -> Unit, onSkip: () -> Unit) {
    Dialog(onDismissRequest = onSkip) {
        Surface(shape = HeroShape, color = AirCard, shadowElevation = 12.dp) {
            Column(Modifier.padding(22.dp)) {
                Text("蓝牙近场", color = AirInk, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
                Spacer(Modifier.height(8.dp))
                Text(
                    "蓝牙近场用于靠近时 0 流量同步与免流量传文件，不含设备名/个人信息，" +
                        "仅有每 15 分钟轮换的动态暗号。",
                    color = AirSub,
                    fontSize = 13.sp,
                    lineHeight = 20.sp,
                )
                Spacer(Modifier.height(18.dp))
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    TextButton(onClick = onSkip, modifier = Modifier.weight(1f)) {
                        Text("暂不开启", color = AirSub)
                    }
                    Button(
                        onClick = onAllow,
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(12.dp),
                        colors = ButtonDefaults.buttonColors(containerColor = AirBlue),
                    ) {
                        Text("允许蓝牙", color = AirCard, fontSize = 13.sp)
                    }
                }
            }
        }
    }
}
