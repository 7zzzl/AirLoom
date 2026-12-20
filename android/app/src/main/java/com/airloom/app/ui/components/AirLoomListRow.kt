package com.airloom.app.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.AirSub

/**
 * Shared grid for AirLoom settings rows.
 *
 * - Every card row keeps its content on the same 16.dp left/right lines.
 * - The copy column is always weighted and reserves at least 12.dp before the trailing controls,
 *   so wrapped titles/subtitles can never collide with a switch, arrow or action label.
 * - All trailing controls are end-aligned, i.e. their right edges share one vertical line.
 */
val AirLoomListRowHorizontalPadding: Dp = 16.dp

/** Minimum breathing room between the weighted copy column and the trailing controls. */
val AirLoomListRowControlGap: Dp = 12.dp

private val RowPressInset = 8.dp
private val RowPressShape = RoundedCornerShape(14.dp)
private val RowRestColor = Color.White
private val RowPressColor = Color(0xFFECEFF4)

/** Muted section title that shares the list row grid. */
@Composable
fun AirLoomSectionHeader(title: String, modifier: Modifier = Modifier) {
    Text(
        text = title,
        color = AirSub,
        fontSize = 12.sp,
        fontWeight = FontWeight.SemiBold,
        letterSpacing = 0.4.sp,
        modifier = modifier
            .fillMaxWidth()
            .padding(
                start = AirLoomListRowHorizontalPadding,
                end = AirLoomListRowHorizontalPadding,
                top = 8.dp,
                bottom = 2.dp,
            ),
    )
}

/**
 * Standard AirLoom list row used by every card list on the settings pages.
 *
 * Ripple-free rounded press feedback is optional ([onClick]); non-clickable rows keep exactly the
 * same content grid. [leading] sits before the weighted copy column, [trailing] after it and is
 * always end-aligned. [belowTitle] can replace the plain [subtitle] text with custom metadata
 * (for example the transfer history chips) while keeping the same alignment rules.
 */
@Composable
fun AirLoomListRow(
    title: String,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    titleColor: Color = AirInk,
    titleSize: TextUnit = 13.5.sp,
    titleWeight: FontWeight = FontWeight.Normal,
    titleMaxLines: Int = Int.MAX_VALUE,
    titleOverflow: TextOverflow = TextOverflow.Clip,
    subtitleColor: Color = AirSub,
    subtitleSize: TextUnit = 11.sp,
    subtitleMaxLines: Int = Int.MAX_VALUE,
    subtitleOverflow: TextOverflow = TextOverflow.Clip,
    onClick: (() -> Unit)? = null,
    verticalPadding: Dp = 10.dp,
    minHeight: Dp = 48.dp,
    leading: (@Composable RowScope.() -> Unit)? = null,
    trailing: (@Composable RowScope.() -> Unit)? = null,
    belowTitle: (@Composable ColumnScope.() -> Unit)? = null,
) {
    val interactionSource = remember { MutableInteractionSource() }
    val pressed by interactionSource.collectIsPressedAsState()
    val background by animateColorAsState(
        targetValue = if (onClick != null && pressed) RowPressColor else RowRestColor,
        animationSpec = tween(durationMillis = 100),
        label = "air-list-row-press-bg",
    )
    val contentInset = AirLoomListRowHorizontalPadding -
        if (onClick != null) RowPressInset else 0.dp

    Row(
        modifier = modifier
            .fillMaxWidth()
            .then(
                if (onClick != null) {
                    Modifier
                        .padding(horizontal = RowPressInset)
                        .clip(RowPressShape)
                        .background(background)
                        .clickable(
                            interactionSource = interactionSource,
                            indication = null,
                            onClick = onClick,
                        )
                } else {
                    Modifier
                }
            )
            .heightIn(min = minHeight)
            .padding(
                start = contentInset,
                end = contentInset,
                top = verticalPadding,
                bottom = verticalPadding,
            ),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (leading != null) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                content = leading,
            )
            Spacer(Modifier.width(AirLoomListRowControlGap))
        }

        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = title,
                color = titleColor,
                fontSize = titleSize,
                fontWeight = titleWeight,
                maxLines = titleMaxLines,
                overflow = titleOverflow,
            )
            if (belowTitle != null) {
                belowTitle()
            } else if (subtitle != null) {
                Spacer(Modifier.height(3.dp))
                Text(
                    text = subtitle,
                    color = subtitleColor,
                    fontSize = subtitleSize,
                    maxLines = subtitleMaxLines,
                    overflow = subtitleOverflow,
                )
            }
        }

        if (trailing != null) {
            Spacer(Modifier.width(AirLoomListRowControlGap))
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.End,
                content = trailing,
            )
        }
    }
}
