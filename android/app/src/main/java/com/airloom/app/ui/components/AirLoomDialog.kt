package com.airloom.app.ui.components

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.airloom.app.ui.airPressScale
import com.airloom.app.ui.theme.AirBlue
import com.airloom.app.ui.theme.AirHairline
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.AirSub
import com.airloom.app.ui.theme.airCard

private val DialogOpenSpring = spring<Float>(dampingRatio = 0.84f, stiffness = 480f)
private val DialogCloseSpring = spring<Float>(dampingRatio = 0.88f, stiffness = 520f)

/**
 * AirLoom's own light dialog. It deliberately avoids Material's AlertDialog
 * chrome (black capsule buttons, underlined inputs) and keeps the same visual
 * language as the floating cards and the blue switches.
 *
 * [onConfirm] / [onDismissRequest] run only after the short collapse animation
 * finishes, so callers can clear their nullable dialog state without cutting
 * the exit animation short.
 */
@Composable
fun AirLoomDialog(
    onDismissRequest: () -> Unit,
    title: String,
    confirmText: String? = "确定",
    onConfirm: () -> Unit = onDismissRequest,
    dismissText: String? = "取消",
    confirmEnabled: Boolean = true,
    content: @Composable ColumnScope.() -> Unit = {},
) {
    var closing by remember { mutableStateOf(false) }
    var pendingAction by remember { mutableStateOf<(() -> Unit)?>(null) }
    // One spring progress drives the scrim and the solid white card together.
    val progress = remember { Animatable(0f) }

    LaunchedEffect(closing) {
        if (closing) {
            progress.animateTo(0f, DialogCloseSpring)
            progress.snapTo(0f)
            val action = pendingAction
            pendingAction = null
            action?.invoke()
        } else {
            progress.animateTo(1f, DialogOpenSpring)
            progress.snapTo(1f)
        }
    }

    fun close(action: () -> Unit) {
        if (!closing) {
            pendingAction = action
            closing = true
        }
    }

    Dialog(
        onDismissRequest = { close(onDismissRequest) },
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .drawBehind {
                    val t = progress.value.coerceIn(0f, 1f)
                    drawRect(Color(0x40101828).copy(alpha = 0.25f * t))
                }
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                ) { close(onDismissRequest) },
            contentAlignment = Alignment.Center,
        ) {
            Column(
                modifier = Modifier
                    .graphicsLayer {
                        val raw = progress.value
                        val t = raw.coerceIn(0f, 1f)
                        alpha = t
                        val scale = 0.94f + 0.06f * raw.coerceAtLeast(0f)
                        scaleX = scale
                        scaleY = scale
                    }
                    .widthIn(max = 360.dp)
                    .fillMaxWidth()
                    .padding(horizontal = 28.dp)
                    .airCard(shape = RoundedCornerShape(22.dp), elevation = 16.dp)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) {}
                    .padding(horizontal = 20.dp, vertical = 20.dp),
            ) {
                Text(
                    text = title,
                    color = AirInk,
                    fontSize = 17.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                Spacer(Modifier.height(12.dp))
                content()
                Spacer(Modifier.height(18.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.End,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (dismissText != null) {
                        DialogAction(
                            text = dismissText,
                            filled = false,
                            enabled = true,
                            onClick = { close(onDismissRequest) },
                        )
                        Spacer(Modifier.width(8.dp))
                    }
                    if (confirmText != null) {
                        DialogAction(
                            text = confirmText,
                            filled = true,
                            enabled = confirmEnabled,
                            onClick = { close(onConfirm) },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun DialogAction(
    text: String,
    filled: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val shape = RoundedCornerShape(12.dp)
    Box(
        modifier = Modifier
            .heightIn(min = 40.dp)
            .then(
                if (filled) {
                    Modifier
                        .background(
                            if (enabled) AirBlue else AirBlue.copy(alpha = 0.38f),
                            shape,
                        )
                } else {
                    Modifier.background(Color(0x66F1F4F8), shape)
                }
            )
            .airPressScale(interaction, pressedScale = if (enabled) 0.96f else 1f)
            .clickable(
                enabled = enabled,
                interactionSource = interaction,
                indication = null,
                onClick = onClick,
            )
            .padding(horizontal = 18.dp, vertical = 10.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = text,
            color = if (filled) Color.White else AirSub,
            fontSize = 14.sp,
            fontWeight = if (filled) FontWeight.SemiBold else FontWeight.Medium,
        )
    }
}

/** Rounded light-gray input that matches the AirLoom dialog surface. */
@Composable
fun AirLoomDialogTextField(
    value: String,
    onValueChange: (String) -> Unit,
    modifier: Modifier = Modifier,
    placeholder: String = "",
    singleLine: Boolean = true,
) {
    var focused by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(12.dp)
    BasicTextField(
        value = value,
        onValueChange = onValueChange,
        singleLine = singleLine,
        textStyle = TextStyle(color = AirInk, fontSize = 15.sp),
        cursorBrush = SolidColor(AirBlue),
        modifier = modifier
            .fillMaxWidth()
            .onFocusChanged { focused = it.isFocused },
        decorationBox = { inner ->
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(
                        if (focused) Color(0xFFF8FAFF) else Color(0xFFF1F4F8),
                        shape,
                    )
                    .border(
                        width = if (focused) 1.4.dp else 1.dp,
                        color = if (focused) AirBlue.copy(alpha = 0.58f) else AirHairline,
                        shape = shape,
                    )
                    .padding(horizontal = 14.dp, vertical = 12.dp),
            ) {
                if (value.isEmpty()) {
                    Text(text = placeholder, color = Color(0xFFA0AAB8), fontSize = 15.sp)
                }
                inner()
            }
        },
    )
}
