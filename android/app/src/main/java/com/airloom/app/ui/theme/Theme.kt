package com.airloom.app.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

// Hard light theme only. Never consult the system dark setting and never add
// a dark color scheme: SPEC.md §2.1.
private val LightColors = lightColorScheme(
    primary = AirCharcoal,
    onPrimary = Color(0xFFFFFFFF),
    primaryContainer = Color(0xFFF1F3F7),
    onPrimaryContainer = AirCharcoal,
    secondary = AirBlue,
    onSecondary = Color(0xFFFFFFFF),
    secondaryContainer = AirBlueSoft,
    onSecondaryContainer = AirBlue,
    tertiary = AirGreen,
    onTertiary = Color(0xFFFFFFFF),
    background = AirCanvas,
    onBackground = AirInk,
    surface = AirCard,
    onSurface = AirInk,
    surfaceVariant = Color(0xFFF1F4F9),
    onSurfaceVariant = AirSub,
    outline = AirLine,
    outlineVariant = Color(0xFFEDF0F5),
    error = AirDanger,
    onError = Color(0xFFFFFFFF),
    scrim = Color(0x33181B25),
)

@Composable
fun AirLoomTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = LightColors,
        typography = Typography(),
        content = content,
    )
}
