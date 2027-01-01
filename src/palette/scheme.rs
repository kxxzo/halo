//! Material 3 tonal-spot scheme generation.
//!
//! Tones and palettes follow the Material 3 (2021 spec) tonal-spot scheme:
//! the primary/secondary/tertiary/neutral/neutral-variant/error tonal
//! palettes are derived from the wallpaper seed color's HCT hue, and every
//! role is picked from the palette at its standard Material tone.

use super::color::TonalPalette;
use super::color::Hct;
use super::color::Argb;

#[derive(Clone, Debug)]
pub struct M3Roles {
    pub primary: Argb,
    pub on_primary: Argb,
    pub primary_container: Argb,
    pub on_primary_container: Argb,
    pub primary_fixed: Argb,
    pub primary_fixed_dim: Argb,
    pub on_primary_fixed: Argb,
    pub on_primary_fixed_variant: Argb,

    pub secondary: Argb,
    pub on_secondary: Argb,
    pub secondary_container: Argb,
    pub on_secondary_container: Argb,
    pub secondary_fixed: Argb,
    pub secondary_fixed_dim: Argb,
    pub on_secondary_fixed: Argb,
    pub on_secondary_fixed_variant: Argb,

    pub tertiary: Argb,
    pub on_tertiary: Argb,
    pub tertiary_container: Argb,
    pub on_tertiary_container: Argb,
    pub tertiary_fixed: Argb,
    pub tertiary_fixed_dim: Argb,
    pub on_tertiary_fixed: Argb,
    pub on_tertiary_fixed_variant: Argb,

    pub error: Argb,
    pub on_error: Argb,
    pub error_container: Argb,
    pub on_error_container: Argb,

    pub background: Argb,
    pub on_background: Argb,
    pub surface: Argb,
    pub on_surface: Argb,
    pub surface_dim: Argb,
    pub surface_bright: Argb,
    pub surface_container_lowest: Argb,
    pub surface_container_low: Argb,
    pub surface_container: Argb,
    pub surface_container_high: Argb,
    pub surface_container_highest: Argb,
    pub surface_variant: Argb,
    pub on_surface_variant: Argb,
    pub inverse_surface: Argb,
    pub inverse_on_surface: Argb,
    pub inverse_primary: Argb,
    pub outline: Argb,
    pub outline_variant: Argb,
    pub surface_tint: Argb,
    pub scrim: Argb,
    pub shadow: Argb,
}

#[derive(Clone, Debug)]
pub struct Theme {
    // Legacy iris-compatible semantic palette, now sourced from M3 roles.
    pub bg: Argb,
    pub surface: Argb,
    pub fg: Argb,
    pub dim: Argb,
    pub accent: Argb,
    pub red: Argb,
    pub green: Argb,
    pub yellow: Argb,
    pub dark: bool,
    pub tone_l: f64,
    pub syntax_keyword: Argb,
    pub syntax_string: Argb,
    pub syntax_func: Argb,
    pub syntax_type: Argb,
    pub syntax_const: Argb,
    pub syntax_param: Argb,
    pub syntax_operator: Argb,
    pub syntax_comment: Argb,
    pub m3: M3Roles,
}

impl Theme {
    pub fn tonal_spot(source: Hct, is_dark: bool, glass: bool, avg_tone: f64) -> Self {
        // How much colour the seed actually has, as perceived by CAM16. Below
        // the Material chroma cutoff the hue is just noise from a neutral
        // image, so derived palettes must stay achromatic; once the seed is
        // clearly chromatic, restore the Vibrant tonal-spot chroma.
        let chroma_scale = source_chroma_scale(source.chroma);
        let chroma = |target: f64| target * chroma_scale;

        let mut primary = TonalPalette::new(source.hue, chroma(96.0));
        let mut secondary = TonalPalette::new(source.hue, chroma(28.0));
        let mut tertiary = TonalPalette::new(source.hue + 60.0, chroma(64.0));
        let mut neutral = TonalPalette::new(source.hue, chroma(10.0));
        let mut neutral_variant = TonalPalette::new(source.hue, chroma(16.0));
        let mut error = TonalPalette::new(25.0, 84.0);

        // Slightly lower than M3's default dark tone 80 so vivid hues have
        // gamut headroom instead of clipping to a pastel; contrast against
        // dark surfaces remains comfortably high.
        let p_tone = if is_dark { 72.0 } else { 40.0 };
        let on_p_tone = if is_dark { 20.0 } else { 100.0 };
        let container_tone = if is_dark { 30.0 } else { 90.0 };
        let on_container_tone = if is_dark { 90.0 } else { 30.0 };

        let primary_color = primary.tone(p_tone);
        let on_primary = primary.tone(on_p_tone);
        let primary_container = primary.tone(container_tone);
        let on_primary_container = primary.tone(on_container_tone);
        let primary_fixed = primary.tone(90.0);
        let primary_fixed_dim = primary.tone(80.0);
        let on_primary_fixed = primary.tone(10.0);
        let on_primary_fixed_variant = primary.tone(30.0);

        let secondary_color = secondary.tone(p_tone);
        let on_secondary = secondary.tone(on_p_tone);
        let secondary_container = secondary.tone(container_tone);
        let on_secondary_container = secondary.tone(on_container_tone);
        let secondary_fixed = secondary.tone(90.0);
        let secondary_fixed_dim = secondary.tone(80.0);
        let on_secondary_fixed = secondary.tone(10.0);
        let on_secondary_fixed_variant = secondary.tone(30.0);

        let tertiary_color = tertiary.tone(p_tone);
        let on_tertiary = tertiary.tone(on_p_tone);
        let tertiary_container = tertiary.tone(container_tone);
        let on_tertiary_container = tertiary.tone(on_container_tone);
        let tertiary_fixed = tertiary.tone(90.0);
        let tertiary_fixed_dim = tertiary.tone(80.0);
        let on_tertiary_fixed = tertiary.tone(10.0);
        let on_tertiary_fixed_variant = tertiary.tone(30.0);

        let error_color = error.tone(p_tone);
        let on_error = error.tone(on_p_tone);
        let error_container = error.tone(container_tone);
        let on_error_container = error.tone(on_container_tone);

        // Glass slightly deepens dark surfaces / lifts light surfaces, mirroring
        // iris's glass adjustment while keeping Material's tonal ordering.
        let surface_shift = if glass {
            if is_dark {
                -2.0
            } else {
                1.0
            }
        } else {
            0.0
        };
        let st = |tone: f64| (tone + surface_shift).clamp(0.0, 100.0);

        let background = neutral.tone(st(if is_dark { 6.0 } else { 98.0 }));
        let on_background = neutral.tone(if is_dark { 90.0 } else { 10.0 });
        let surface_color = neutral.tone(st(if is_dark { 6.0 } else { 98.0 }));
        let on_surface = neutral.tone(if is_dark { 90.0 } else { 10.0 });
        let surface_dim = neutral.tone(st(if is_dark { 6.0 } else { 87.0 }));
        let surface_bright = neutral.tone(if is_dark { 24.0 } else { 98.0 });
        let surface_container_lowest = neutral.tone(st(if is_dark { 4.0 } else { 100.0 }));
        let surface_container_low = neutral.tone(st(if is_dark { 10.0 } else { 96.0 }));
        let surface_container = neutral.tone(st(if is_dark { 12.0 } else { 94.0 }));
        let surface_container_high = neutral.tone(st(if is_dark { 17.0 } else { 92.0 }));
        let surface_container_highest = neutral.tone(st(if is_dark { 22.0 } else { 90.0 }));
        let surface_variant = neutral_variant.tone(if is_dark { 30.0 } else { 90.0 });
        let on_surface_variant = neutral_variant.tone(if is_dark { 80.0 } else { 30.0 });
        let inverse_surface = neutral.tone(if is_dark { 90.0 } else { 20.0 });
        let inverse_on_surface = neutral.tone(if is_dark { 20.0 } else { 95.0 });
        let inverse_primary = primary.tone(if is_dark { 40.0 } else { 80.0 });
        let outline = neutral_variant.tone(if is_dark { 60.0 } else { 50.0 });
        let outline_variant = neutral_variant.tone(if is_dark { 30.0 } else { 80.0 });
        let surface_tint = primary_color;
        let scrim = neutral.tone(0.0);
        let shadow = neutral.tone(0.0);

        // Semantic terminal colors in the same tonal system. Anchor them at
        // standard green/yellow hues but pull slightly toward the wallpaper's
        // hue so they still feel derived from the source image. A neutral
        // source has no reliable hue, so keep the semantic anchors exact.
        let pull_to_source = |target: f64| -> f64 {
            let mut delta = (source.hue - target) % 360.0;
            if delta > 180.0 {
                delta -= 360.0;
            } else if delta < -180.0 {
                delta += 360.0;
            }
            target + delta * 0.15 * chroma_scale
        };
        let mut green_palette = TonalPalette::new(pull_to_source(142.0), chroma(56.0));
        let mut yellow_palette = TonalPalette::new(pull_to_source(95.0), chroma(72.0));
        let green = green_palette.tone(p_tone);
        let yellow = yellow_palette.tone(p_tone);

        // Syntax roles are tonal palettes rotated around the seed hue so they
        // stay coherent with the wallpaper while remaining distinguishable.
        let syntax_tone = p_tone;
        let comment_tone = if is_dark { 60.0 } else { 50.0 };
        let syntax_keyword = TonalPalette::new(source.hue + 300.0, chroma(48.0)).tone(syntax_tone);
        let syntax_string = TonalPalette::new(source.hue + 120.0, chroma(44.0)).tone(syntax_tone);
        let syntax_func = primary.tone(syntax_tone);
        let syntax_type = TonalPalette::new(source.hue + 180.0, chroma(42.0)).tone(syntax_tone);
        let syntax_const = TonalPalette::new(source.hue + 60.0, chroma(48.0)).tone(syntax_tone);
        let syntax_param = TonalPalette::new(source.hue + 240.0, chroma(42.0)).tone(syntax_tone);
        let syntax_operator = TonalPalette::new(source.hue, chroma(36.0)).tone(syntax_tone);
        let syntax_comment = neutral_variant.tone(comment_tone);

        let m3 = M3Roles {
            primary: primary_color,
            on_primary,
            primary_container,
            on_primary_container,
            primary_fixed,
            primary_fixed_dim,
            on_primary_fixed,
            on_primary_fixed_variant,
            secondary: secondary_color,
            on_secondary,
            secondary_container,
            on_secondary_container,
            secondary_fixed,
            secondary_fixed_dim,
            on_secondary_fixed,
            on_secondary_fixed_variant,
            tertiary: tertiary_color,
            on_tertiary,
            tertiary_container,
            on_tertiary_container,
            tertiary_fixed,
            tertiary_fixed_dim,
            on_tertiary_fixed,
            on_tertiary_fixed_variant,
            error: error_color,
            on_error,
            error_container,
            on_error_container,
            background,
            on_background,
            surface: surface_color,
            on_surface,
            surface_dim,
            surface_bright,
            surface_container_lowest,
            surface_container_low,
            surface_container,
            surface_container_high,
            surface_container_highest,
            surface_variant,
            on_surface_variant,
            inverse_surface,
            inverse_on_surface,
            inverse_primary,
            outline,
            outline_variant,
            surface_tint,
            scrim,
            shadow,
        };

        Self {
            // Legacy `bg` is consumed by Foot/Hyprland/Quickshell as their
            // background. Match Halo's M3 island surface (`surface_container`)
            // so the whole desktop shares one background colour, while the
            // true M3 `background` role stays available in `m3.background`.
            bg: surface_container,
            surface: surface_container_high,
            fg: on_surface,
            dim: on_surface_variant,
            accent: primary_color,
            red: error_color,
            green,
            yellow,
            dark: is_dark,
            tone_l: (avg_tone / 100.0).clamp(0.0, 1.0),
            syntax_keyword,
            syntax_string,
            syntax_func,
            syntax_type,
            syntax_const,
            syntax_param,
            syntax_operator,
            syntax_comment,
            m3,
        }
    }

}

/// Just the chromatic Material 3 roles shown in the wallpaper switcher's
/// palette dots, computed exactly like [`Theme::tonal_spot`] for the forced
/// dark glass scheme without building the dozens of unused roles.
pub fn preview_colors(source: Hct) -> [Argb; 7] {
    let chroma_scale = source_chroma_scale(source.chroma);
    let chroma = |target: f64| target * chroma_scale;
    let mut primary = TonalPalette::new(source.hue, chroma(96.0));
    let mut secondary = TonalPalette::new(source.hue, chroma(28.0));
    let mut tertiary = TonalPalette::new(source.hue + 60.0, chroma(64.0));
    let mut error = TonalPalette::new(25.0, 84.0);
    [
        primary.tone(72.0),
        primary.tone(30.0),
        secondary.tone(72.0),
        secondary.tone(30.0),
        tertiary.tone(72.0),
        tertiary.tone(30.0),
        error.tone(72.0),
    ]
}

/// Maps a seed's CAM16 chroma to a palette chroma multiplier. Neutral seeds
/// (below the Material chroma cutoff) produce entirely achromatic palettes;
/// clearly chromatic seeds get the full vibrant palettes.
fn source_chroma_scale(source_chroma: f64) -> f64 {
    // Perceived monochrome images often carry a slight tint from compression,
    // artwork, or cool/warm grading; CAM16 chroma around 7-12 still looks gray.
    // Treat that whole range as neutral, then ramp smoothly to full vibrancy.
    const ACHROMATIC_CUTOFF: f64 = 12.0;
    const FULL_CHROMA: f64 = 30.0;
    if source_chroma <= ACHROMATIC_CUTOFF {
        return 0.0;
    }
    let t = ((source_chroma - ACHROMATIC_CUTOFF) / (FULL_CHROMA - ACHROMATIC_CUTOFF))
        .clamp(0.0, 1.0);
    // Smoothstep avoids a harsh jump from gray to saturated near the cutoff.
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::color::{self, lstar_from_argb, relative_luminance, Hct};

    #[test]
    fn dark_scheme_uses_m3_roles_and_legacy_mapping() {
        let source = Hct::from_argb(0xff42_85f4);
        let theme = Theme::tonal_spot(source, true, false, 32.0);
        assert!(theme.dark);
        assert!((theme.tone_l - 0.32).abs() < 1e-9);
        assert_eq!(theme.bg, theme.m3.surface_container);
        assert_eq!(theme.surface, theme.m3.surface_container_high);
        assert_eq!(theme.fg, theme.m3.on_surface);
        assert_eq!(theme.dim, theme.m3.on_surface_variant);
        assert_eq!(theme.accent, theme.m3.primary);
        assert_eq!(theme.red, theme.m3.error);

        // Material 3 tonal ordering for dark surfaces.
        assert!(
            lstar_from_argb(theme.m3.surface_container_lowest)
                < lstar_from_argb(theme.m3.surface_container_low)
        );
        assert!(
            lstar_from_argb(theme.m3.surface_container_low)
                < lstar_from_argb(theme.m3.surface_container)
        );
        assert!(
            lstar_from_argb(theme.m3.surface_container)
                < lstar_from_argb(theme.m3.surface_container_high)
        );
        assert!(
            lstar_from_argb(theme.m3.surface_container_high)
                < lstar_from_argb(theme.m3.surface_container_highest)
        );
        // On-colors stay legible against their containers.
        assert!(relative_luminance(theme.m3.on_primary) < relative_luminance(theme.m3.primary));
        assert!(
            relative_luminance(theme.m3.on_primary_container)
                > relative_luminance(theme.m3.primary_container)
        );
        assert!(
            relative_luminance(theme.m3.on_secondary_container)
                > relative_luminance(theme.m3.secondary_container)
        );
        assert!(relative_luminance(theme.m3.on_surface) > relative_luminance(theme.m3.surface));
    }

    #[test]
    fn light_scheme_and_glass_shift_surfaces() {
        let source = Hct::from_argb(0xff42_85f4);
        let light = Theme::tonal_spot(source, false, false, 70.0);
        assert!(!light.dark);
        assert!(lstar_from_argb(light.m3.surface) > 90.0);
        assert!(relative_luminance(light.m3.primary) < relative_luminance(light.m3.surface));

        let dark_glass = Theme::tonal_spot(source, true, true, 32.0);
        assert!(
            lstar_from_argb(dark_glass.bg) < lstar_from_argb(Theme::tonal_spot(source, true, false, 32.0).bg)
        );
        let light_glass = Theme::tonal_spot(source, false, true, 70.0);
        assert!(
            lstar_from_argb(light_glass.bg) > lstar_from_argb(Theme::tonal_spot(source, false, false, 70.0).bg)
        );
    }

    #[test]
    fn neutral_source_produces_achromatic_palette() {
        // Includes slightly tinted "monochrome" artwork (chroma ~7) that still
        // reads as grayscale to the eye.
        let gray = Hct { hue: 200.2, chroma: 6.8, tone: 50.0 };
        let theme = Theme::tonal_spot(gray, true, false, 50.0);
        for color in [
            theme.accent,
            theme.green,
            theme.yellow,
            theme.m3.primary,
            theme.m3.secondary,
            theme.m3.tertiary,
            theme.m3.primary_container,
            theme.m3.surface,
            theme.m3.surface_variant,
            theme.m3.on_surface_variant,
            theme.bg,
            theme.fg,
            theme.syntax_keyword,
            theme.syntax_string,
            theme.syntax_type,
            theme.syntax_const,
            theme.syntax_param,
            theme.syntax_operator,
            theme.syntax_comment,
        ] {
            // HCT reports a small non-zero chroma for sRGB neutrals due to
            // the CAM16 matrix precision; equal sRGB channels prove the
            // palette itself is truly achromatic.
            assert_eq!(color::red(color), color::green(color));
            assert_eq!(color::green(color), color::blue(color));
        }
        // Error remains Material's semantic red regardless of wallpaper.
        assert!(Hct::from_argb(theme.m3.error).chroma > 20.0);
    }

    #[test]
    fn low_chroma_source_is_less_saturated_than_vivid_source() {
        let muted = Hct { hue: 250.0, chroma: 18.0, tone: 50.0 };
        let vivid = Hct { hue: 250.0, chroma: 80.0, tone: 50.0 };
        let muted_theme = Theme::tonal_spot(muted, true, false, 50.0);
        let vivid_theme = Theme::tonal_spot(vivid, true, false, 50.0);
        let muted_c = Hct::from_argb(muted_theme.m3.primary).chroma;
        let vivid_c = Hct::from_argb(vivid_theme.m3.primary).chroma;
        assert!(muted_c > 1.0, "muted chroma source should still tint");
        assert!(muted_c < vivid_c);
    }

    #[test]
    fn semantic_colors_are_varied_by_source_hue() {
        let blue = Theme::tonal_spot(Hct::from_argb(0xff00_00ff), true, false, 30.0);
        let orange = Theme::tonal_spot(Hct::from_argb(0xffff_6600), true, false, 30.0);
        assert_ne!(blue.green, orange.green);
        assert_ne!(blue.yellow, orange.yellow);
        let green_hue = Hct::from_argb(blue.green).hue;
        let yellow_hue = Hct::from_argb(blue.yellow).hue;
        assert!((100.0..180.0).contains(&green_hue), "green hue {green_hue}");
        assert!((60.0..130.0).contains(&yellow_hue), "yellow hue {yellow_hue}");
    }
}
