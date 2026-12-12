package com.airloom.app.ui.theme

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * Shared visual tokens for the forced-light "floating card flow" design.
 * Single source of truth for color, radius, elevation and spacing so every
 * screen renders the same canvas, cards and hairlines.
 */

// -- Canvas / surfaces -------------------------------------------------------------------
val AirCanvas = Color(0xFFECEFF4)
val AirCard = Color(0xFFFFFFFF)
val AirCardTint = Color(0xFFF5F9FF)

// -- Text --------------------------------------------------------------------------------
val AirInk = Color(0xFF111827)
val AirSub = Color(0xFF64748B)
val AirFaint = Color(0xFF94A3B8)
val AirCharcoal = Color(0xFF18181B)

// -- Accents -----------------------------------------------------------------------------
val AirBlue = Color(0xFF2563EB)
val AirBlueSoft = Color(0xFFEFF6FF)
val AirBlueBadge = Color(0xFFE7EFFE)
val AirGreen = Color(0xFF22C55E)
val AirDanger = Color(0xFFDC2626)

// -- Lines -------------------------------------------------------------------------------
/** 1px card outline: rgba(15, 23, 42, 0.06) */
val AirHairline = Color(0x0F0F172A)
val AirLine = Color(0xFFE5E7EB)
val AirTrack = Color(0xFFE2E8F0)

// -- Soft elevations ---------------------------------------------------------------------
private val ShadowAmbient = Color(0x140F172A)
private val ShadowSpot = Color(0x330F172A)

// -- Shape / spacing ---------------------------------------------------------------------
val CardRadius: Dp = 16.dp
val HeroRadius: Dp = 20.dp
val CardShape: Shape = RoundedCornerShape(CardRadius)
val HeroShape: Shape = RoundedCornerShape(HeroRadius)
val PillShape: Shape = RoundedCornerShape(999.dp)

val Gutter: Dp = 16.dp
val CardGap: Dp = 12.dp
val TouchTarget: Dp = 40.dp

/**
 * White floating card: soft diffuse shadow, hairline outline, given shape.
 * Call it before padding/content so the shadow sits behind the surface.
 */
fun Modifier.airCard(
    shape: Shape = CardShape,
    elevation: Dp = 8.dp,
    color: Color = AirCard,
    outline: Color = AirHairline,
): Modifier = this
    .shadow(
        elevation = elevation,
        shape = shape,
        clip = false,
        ambientColor = ShadowAmbient,
        spotColor = ShadowSpot,
    )
    .clip(shape)
    .background(color, shape)
    .border(1.dp, outline, shape)
