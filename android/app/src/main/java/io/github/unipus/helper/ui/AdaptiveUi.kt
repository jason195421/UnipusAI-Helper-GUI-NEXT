package io.github.unipus.helper.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import top.yukonga.miuix.kmp.basic.Button
import top.yukonga.miuix.kmp.basic.ButtonDefaults
import top.yukonga.miuix.kmp.basic.Text
import top.yukonga.miuix.kmp.theme.MiuixTheme

/** Maximum width of single-column forms and lists on tablets, foldables and landscape phones. */
internal val ContentMaxWidth = 760.dp

/** Maximum width of the adaptive task grid on large screens. */
internal val TaskGridMaxWidth = 960.dp

/** Horizontal padding that centers a column of [contentMaxWidth] on wide screens. */
internal fun contentSidePadding(maxWidth: Dp, contentMaxWidth: Dp, base: Dp = 16.dp): Dp =
    maxOf(base, (maxWidth - contentMaxWidth) / 2)

internal enum class ActionTone { Primary, Secondary, Neutral }

internal data class UiAction(
    val label: String,
    val onClick: () -> Unit,
    val enabled: Boolean = true,
    val tone: ActionTone = ActionTone.Neutral,
    val minHeight: Dp = 48.dp,
)

/**
 * Lays out action buttons side by side when their labels fit, and stacks them into full-width
 * rows otherwise. This keeps readable labels on narrow phones, large font scales and tablets
 * without clipping button text.
 */
@Composable
internal fun AdaptiveButtonRow(
    actions: List<UiAction>,
    modifier: Modifier = Modifier,
    spacing: Dp = 8.dp,
) {
    if (actions.isEmpty()) return
    BoxWithConstraints(modifier.fillMaxWidth()) {
        val fontScale = LocalDensity.current.fontScale.coerceAtLeast(1f)
        val textSize = 15.0 * fontScale
        // Width each button needs to keep its label on a single line.
        val requiredWidths = actions.map { action ->
            maxOf(estimateLabelWidthDp(action.label, textSize) + ButtonHorizontalChromeDp, ButtonMinWidthDp)
        }
        val totalGaps = spacing.value * (actions.size - 1)
        val totalWidth = requiredWidths.sum() + totalGaps
        val stacked = totalWidth > maxWidth.value + 0.5f
        if (stacked) {
            Column(verticalArrangement = Arrangement.spacedBy(spacing)) {
                actions.forEach { action -> ActionButton(action, Modifier.fillMaxWidth()) }
            }
        } else {
            // Distribute the available width in proportion to each label's need so a longer
            // label (e.g. "登录完成" next to "后退/前进/更多") never gets squeezed into wrapping.
            Row(horizontalArrangement = Arrangement.spacedBy(spacing)) {
                actions.forEachIndexed { index, action ->
                    ActionButton(action, Modifier.weight(requiredWidths[index].toFloat()))
                }
            }
        }
    }
}

@Composable
private fun ActionButton(action: UiAction, modifier: Modifier) {
    when (action.tone) {
        ActionTone.Primary -> Button(
            onClick = action.onClick,
            modifier = modifier,
            enabled = action.enabled,
            minHeight = action.minHeight,
            colors = ButtonDefaults.buttonColorsPrimary(),
        ) { Text(action.label) }
        ActionTone.Secondary -> Button(
            onClick = action.onClick,
            modifier = modifier,
            enabled = action.enabled,
            minHeight = action.minHeight,
            colors = ButtonDefaults.buttonColors(color = MiuixTheme.colorScheme.secondaryContainer),
        ) { Text(action.label) }
        ActionTone.Neutral -> Button(
            onClick = action.onClick,
            modifier = modifier,
            enabled = action.enabled,
            minHeight = action.minHeight,
        ) { Text(action.label) }
    }
}

private const val ButtonHorizontalChromeDp = 38.0

private const val ButtonMinWidthDp = 58.0

/** Rough width of a button label in dp at the given text size (CJK = 1em, Latin narrower). */
private fun estimateLabelWidthDp(label: String, textSizeDp: Double): Double {
    var units = 0.0
    var index = 0
    while (index < label.length) {
        val codePoint = label.codePointAt(index)
        index += Character.charCount(codePoint)
        units += when {
            codePoint == ' '.code -> 0.35
            codePoint == '/'.code || codePoint == '|'.code || codePoint == '·'.code -> 0.5
            codePoint in '0'.code..'9'.code -> 0.62
            codePoint in 'A'.code..'Z'.code -> 0.68
            codePoint in 'a'.code..'z'.code -> 0.56
            codePoint > 0x2E7F -> 1.0
            else -> 0.62
        }
    }
    return units * textSizeDp
}
