package io.github.unipus.helper.ui

import androidx.compose.ui.graphics.Color
import top.yukonga.miuix.kmp.theme.Colors
import top.yukonga.miuix.kmp.theme.ThemePaletteStyle
import top.yukonga.miuix.kmp.theme.darkColorScheme
import top.yukonga.miuix.kmp.theme.lightColorScheme

private data class Accent(
    val light: Color,
    val dark: Color,
    val containerLight: Color,
    val containerDark: Color,
    val onDark: Color,
)

private val BlueAccent = Accent(
    light = Color(0xFF0078D4), dark = Color(0xFF60CDFF),
    containerLight = Color(0xFFD6EAFF), containerDark = Color(0xFF003A5C),
    onDark = Color(0xFF00121F),
)
private val GreenAccent = Accent(
    light = Color(0xFF4A672D), dark = Color(0xFFAFD18C),
    containerLight = Color(0xFFE5F0D6), containerDark = Color(0xFF2F421B),
    onDark = Color(0xFF142000),
)
private val PurpleAccent = Accent(
    light = Color(0xFF6750A4), dark = Color(0xFFCFBDF6),
    containerLight = Color(0xFFEADDFF), containerDark = Color(0xFF3B2C60),
    onDark = Color(0xFF1B0E33),
)
private val AmberAccent = Accent(
    light = Color(0xFF9A5B00), dark = Color(0xFFFFD08A),
    containerLight = Color(0xFFFFE4C2), containerDark = Color(0xFF5A3600),
    onDark = Color(0xFF2E1A00),
)

private fun accent(key: String): Accent = when (key.lowercase()) {
    "green" -> GreenAccent
    "purple" -> PurpleAccent
    "amber" -> AmberAccent
    else -> BlueAccent
}

/** Seed color handed to Miuix's Monet-style ThemeController. */
fun themeKeyColor(accentKey: String): Color = accent(accentKey).light

/** Palette style handed to Miuix's ThemeController. */
fun themePaletteStyle(key: String): ThemePaletteStyle = when (key.lowercase()) {
    "neutral" -> ThemePaletteStyle.Neutral
    "vibrant" -> ThemePaletteStyle.Vibrant
    "expressive" -> ThemePaletteStyle.Expressive
    else -> ThemePaletteStyle.TonalSpot
}

/**
 * Maps the app palette onto a miuix [Colors] instance.
 *
 * The accent presets follow the InstallerX Revived idea of a seed color that drives both
 * the primary action color and its containers; AMOLED mode replaces dark surfaces with black.
 */
fun miuixPalette(dark: Boolean, accentKey: String = "blue", amoled: Boolean = false): Colors {
    val accent = accent(accentKey)
    return if (dark) darkColorScheme(
        primary = accent.dark,
        onPrimary = accent.onDark,
        primaryVariant = accent.dark,
        onPrimaryVariant = accent.containerLight,
        primaryContainer = accent.containerDark,
        onPrimaryContainer = accent.containerLight,
        secondaryVariant = if (amoled) Color(0xFF101010) else Color(0xFF222B38),
        onSecondaryVariant = Color(0xFFF0F5FC),
        secondaryContainer = if (amoled) Color(0xFF181818) else Color(0xFF2C3646),
        onSecondaryContainer = Color(0xFFDCE6F3),
        background = if (amoled) Color.Black else Color(0xFF181E28),
        onBackground = Color(0xFFF0F5FC),
        onBackgroundVariant = Color(0xFFBFCCDD),
        surface = if (amoled) Color.Black else Color(0xFF181E28),
        onSurface = Color(0xFFF0F5FC),
        surfaceVariant = if (amoled) Color(0xFF101010) else Color(0xFF222B38),
        onSurfaceSecondary = Color(0xFFBFCCDD),
        onSurfaceVariantSummary = Color(0xFFA8B6C8),
        onSurfaceVariantActions = Color(0xFF8895A8),
        surfaceContainer = if (amoled) Color(0xFF101010) else Color(0xFF222B38),
        onSurfaceContainer = Color(0xFF8895A8),
        secondaryContainerVariant = if (amoled) Color(0xFF141414) else Color(0xFF26303E),
        onSurfaceContainerVariant = Color(0xFFBFCCDD),
        surfaceContainerHigh = if (amoled) Color(0xFF181818) else Color(0xFF2C3646),
        onSurfaceContainerHigh = Color(0xFFBFCCDD),
        surfaceContainerHighest = if (amoled) Color(0xFF242424) else Color(0xFF3A475B),
        onSurfaceContainerHighest = Color(0xFFF0F5FC),
        outline = if (amoled) Color(0xFF303030) else Color(0xFF3A475B),
        dividerLine = if (amoled) Color(0xFF242424) else Color(0xFF3A475B),
    ) else lightColorScheme(
        primary = accent.light,
        onPrimary = Color.White,
        primaryVariant = accent.light,
        onPrimaryVariant = Color(0xFF0A3D66),
        primaryContainer = accent.containerLight,
        onPrimaryContainer = accent.onDark,
        secondaryVariant = Color(0xFFFFFFFF),
        onSecondaryVariant = Color(0xFF1C2B41),
        secondaryContainer = Color(0xFFEDF2F9),
        onSecondaryContainer = Color(0xFF1C2B41),
        background = Color(0xFFF4F7FB),
        onBackground = Color(0xFF1C2B41),
        onBackgroundVariant = Color(0xFF52637B),
        surface = Color(0xFFF4F7FB),
        onSurface = Color(0xFF1C2B41),
        surfaceVariant = Color(0xFFFFFFFF),
        onSurfaceSecondary = Color(0xFF324359),
        onSurfaceVariantSummary = Color(0xFF52637B),
        onSurfaceVariantActions = Color(0xFF6C7F99),
        surfaceContainer = Color(0xFFFFFFFF),
        onSurfaceContainer = Color(0xFF52637B),
        secondaryContainerVariant = Color(0xFFF8FBFF),
        onSurfaceContainerVariant = Color(0xFF324359),
        surfaceContainerHigh = Color(0xFFEDF2F9),
        onSurfaceContainerHigh = Color(0xFF8494A8),
        surfaceContainerHighest = Color(0xFFDCE4EF),
        onSurfaceContainerHighest = Color(0xFF1C2B41),
        outline = Color(0xFFDCE4EF),
        dividerLine = Color(0xFFDCE4EF),
    )
}
