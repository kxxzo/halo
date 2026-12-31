use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: &str, fallback_alpha: u8) -> Option<Self> {
        let hex = hex.trim().trim_start_matches('#');
        // Byte-slicing below requires ASCII hex digits; arbitrary UTF-8 in a
        // palette file could otherwise split a multi-byte char and panic.
        if !hex.is_ascii() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let parse = |s: &str| u8::from_str_radix(s, 16).ok();
        match hex.len() {
            6 => Some(Self::new(
                parse(&hex[0..2])?,
                parse(&hex[2..4])?,
                parse(&hex[4..6])?,
                fallback_alpha,
            )),
            // Qt colour literals (and the generated bgs token) use #AARRGGBB.
            8 => Some(Self::new(
                parse(&hex[2..4])?,
                parse(&hex[4..6])?,
                parse(&hex[6..8])?,
                parse(&hex[0..2])?,
            )),
            _ => None,
        }
    }

    pub fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub fn scale_alpha(self, factor: f32) -> Self {
        Self {
            a: ((self.a as f32) * factor).round().clamp(0.0, 255.0) as u8,
            ..self
        }
    }

    pub fn lerp(self, other: Rgba, t: f32) -> Rgba {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Rgba::new(
            mix(self.r, other.r),
            mix(self.g, other.g),
            mix(self.b, other.b),
            mix(self.a, other.a),
        )
    }

    pub fn to_color(self) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba8(self.r, self.g, self.b, self.a)
    }
}

fn rgb_to_hsl(c: Rgba) -> (f32, f32, f32) {
    let r = c.r as f32 / 255.0;
    let g = c.g as f32 / 255.0;
    let b = c.b as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d < 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-5);
    let h = if (max - r).abs() < 1e-5 {
        60.0 * (((g - b) / d) % 6.0)
    } else if (max - g).abs() < 1e-5 {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (((h % 360.0) + 360.0) % 360.0, s.clamp(0.0, 1.0), l)
}

fn hsl_to_rgba(h: f32, s: f32, l: f32) -> Rgba {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let ch = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Rgba::new(ch(r), ch(g), ch(b), 255)
}

fn luminance(color: Rgba) -> f32 {
    (0.2126 * color.r as f32 + 0.7152 * color.g as f32 + 0.0722 * color.b as f32) / 255.0
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    // Base palette (kept for compatibility with the iris theme integration).
    pub bg: Rgba,
    pub bgs: Rgba,
    pub fg: Rgba,
    pub dim: Rgba,
    pub surface: Rgba,
    pub accent: Rgba,
    pub red: Rgba,
    pub green: Rgba,
    pub yellow: Rgba,

    // Material Design 3 colour roles.
    pub primary: Rgba,
    pub on_primary: Rgba,
    pub primary_container: Rgba,
    pub on_primary_container: Rgba,
    pub secondary_container: Rgba,
    pub on_secondary_container: Rgba,
    pub surface_container_lowest: Rgba,
    pub surface_container_low: Rgba,
    pub surface_container: Rgba,
    pub surface_container_high: Rgba,
    pub surface_container_highest: Rgba,
    pub on_surface: Rgba,
    pub on_surface_variant: Rgba,
    pub outline: Rgba,
    pub outline_variant: Rgba,
    pub inverse_surface: Rgba,
    pub inverse_on_surface: Rgba,
    pub inverse_primary: Rgba,
    pub error: Rgba,
    pub scrim: Rgba,
    /// Opacity of the island and cards, driven by `[general] blur` and
    /// `transparency` in configuration.toml. Defaults to opaque so a bare
    /// Theme stays independent of configuration.
    pub pill_alpha: u8,
    pub card_alpha: u8,
}

impl Default for Theme {
    fn default() -> Self {
        let mut theme = Self {
            bg: Rgba::new(0x22, 0x20, 0x20, 255),
            bgs: Rgba::new(0x22, 0x20, 0x20, 0xe6),
            fg: Rgba::new(0xe1, 0xe0, 0xe0, 255),
            dim: Rgba::new(0x6b, 0x69, 0x69, 255),
            surface: Rgba::new(0x34, 0x32, 0x32, 255),
            accent: Rgba::new(0x9b, 0xa7, 0xbf, 255),
            red: Rgba::new(0xce, 0x92, 0x8d, 255),
            green: Rgba::new(0x8d, 0xce, 0xa0, 255),
            yellow: Rgba::new(0xce, 0xc1, 0x8d, 255),

            primary: Rgba::new(0x9b, 0xa7, 0xbf, 255),
            on_primary: Rgba::new(0x1c, 0x1d, 0x22, 255),
            primary_container: Rgba::new(0x51, 0x56, 0x61, 255),
            on_primary_container: Rgba::new(0xc8, 0xcf, 0xdc, 255),
            secondary_container: Rgba::new(0x4a, 0x4c, 0x54, 255),
            on_secondary_container: Rgba::new(0xc7, 0xcb, 0xda, 255),
            surface_container_lowest: Rgba::new(0x1c, 0x1a, 0x1a, 255),
            surface_container_low: Rgba::new(0x29, 0x27, 0x27, 255),
            surface_container: Rgba::new(0x2e, 0x2c, 0x2c, 255),
            surface_container_high: Rgba::new(0x3d, 0x3b, 0x3b, 255),
            surface_container_highest: Rgba::new(0x47, 0x45, 0x45, 255),
            on_surface: Rgba::new(0xe1, 0xe0, 0xe0, 255),
            on_surface_variant: Rgba::new(0xc0, 0xbe, 0xbe, 255),
            outline: Rgba::new(0xa0, 0x9e, 0x9e, 255),
            outline_variant: Rgba::new(0x47, 0x45, 0x45, 255),
            inverse_surface: Rgba::new(0xe1, 0xe0, 0xe0, 255),
            inverse_on_surface: Rgba::new(0x32, 0x30, 0x30, 255),
            inverse_primary: Rgba::new(0x6d, 0x74, 0x84, 255),
            error: Rgba::new(0xf2, 0xb8, 0xb5, 255),
            scrim: Rgba::new(0x00, 0x00, 0x00, 255),
            pill_alpha: 255,
            card_alpha: 255,
        };
        theme.derive_m3();
        theme
    }
}

#[derive(Deserialize)]
struct PaletteJson {
    bg: Option<String>,
    surface: Option<String>,
    fg: Option<String>,
    dim: Option<String>,
    accent: Option<String>,
    red: Option<String>,
    green: Option<String>,
    yellow: Option<String>,
    m3: Option<M3Json>,
}

/// Material 3 role block emitted by Spectrum under `colors.json`'s `m3` key.
/// Older iris palettes omit it; in that case Halo derives roles as before.
#[derive(Deserialize)]
struct M3Json {
    primary: Option<String>,
    on_primary: Option<String>,
    primary_container: Option<String>,
    on_primary_container: Option<String>,
    secondary_container: Option<String>,
    on_secondary_container: Option<String>,
    surface_container_lowest: Option<String>,
    surface_container_low: Option<String>,
    surface_container: Option<String>,
    surface_container_high: Option<String>,
    surface_container_highest: Option<String>,
    on_surface: Option<String>,
    on_surface_variant: Option<String>,
    outline: Option<String>,
    outline_variant: Option<String>,
    inverse_surface: Option<String>,
    inverse_on_surface: Option<String>,
    inverse_primary: Option<String>,
    error: Option<String>,
    scrim: Option<String>,
}

impl M3Json {
    fn apply(&self, theme: &mut Theme) -> bool {
        let mut any = false;
        macro_rules! apply {
            ($($field:ident),+ $(,)?) => {
                $(
                    if let Some(hex) = &self.$field {
                        if let Some(color) = Rgba::from_hex(hex, 255) {
                            theme.$field = color;
                            any = true;
                        }
                    }
                )+
            };
        }
        apply!(
            primary,
            on_primary,
            primary_container,
            on_primary_container,
            secondary_container,
            on_secondary_container,
            surface_container_lowest,
            surface_container_low,
            surface_container,
            surface_container_high,
            surface_container_highest,
            on_surface,
            on_surface_variant,
            outline,
            outline_variant,
            inverse_surface,
            inverse_on_surface,
            inverse_primary,
            error,
            scrim,
        );
        any
    }
}

impl Theme {
    /// Derive a Material 3 tonal scheme from the desktop palette. The iris /
    /// Quickshell palette supplies the seed colours (background, surface,
    /// on-surface, accent); their hue seeds a full role set with tinted
    /// surface containers, saturated primary/secondary containers, outlines
    /// and inverse roles. Dark and light schemes are both supported.
    fn derive_m3(&mut self) {
        let (h_accent, s_accent, _) = rgb_to_hsl(self.accent);
        let (h_bg, _, l_bg) = rgb_to_hsl(self.bg);
        let (h_red, s_red, _) = rgb_to_hsl(self.red);
        let light = luminance(self.bg) > 0.5;
        // Palette accents are often quite desaturated; lift them to an M3
        // primary tone so the accent reads as Material colour, not grey.
        let hue = if s_accent < 0.05 { h_bg } else { h_accent };
        let p_sat = if light {
            s_accent.clamp(0.42, 0.72)
        } else {
            s_accent.clamp(0.50, 0.72)
        };

        self.on_surface = self.fg;
        self.on_surface_variant = hsl_to_rgba(hue, 0.14, if light { 0.28 } else { 0.84 });

        self.primary = hsl_to_rgba(hue, p_sat, if light { 0.38 } else { 0.77 });
        self.on_primary = hsl_to_rgba(hue, p_sat * 0.75, if light { 0.99 } else { 0.14 });
        self.primary_container = if light {
            hsl_to_rgba(hue, p_sat * 0.90, 0.88)
        } else {
            hsl_to_rgba(hue, p_sat * 0.72, 0.30)
        };
        self.on_primary_container = if light {
            hsl_to_rgba(hue, p_sat * 0.90, 0.16)
        } else {
            hsl_to_rgba(hue, p_sat * 0.85, 0.90)
        };
        self.secondary_container = if light {
            hsl_to_rgba(hue, p_sat * 0.45, 0.88)
        } else {
            hsl_to_rgba(hue, p_sat * 0.38, 0.27)
        };
        self.on_secondary_container = if light {
            hsl_to_rgba(hue, p_sat * 0.55, 0.18)
        } else {
            hsl_to_rgba(hue, p_sat * 0.55, 0.90)
        };

        if light {
            self.surface_container_lowest = hsl_to_rgba(hue, 0.12, 0.985);
            self.surface_container_low = hsl_to_rgba(hue, 0.13, 0.965);
            self.surface_container = hsl_to_rgba(hue, 0.14, 0.945);
            self.surface_container_high = hsl_to_rgba(hue, 0.15, 0.915);
            self.surface_container_highest = hsl_to_rgba(hue, 0.16, 0.885);
        } else {
            let base = (l_bg * 0.95).clamp(0.10, 0.16);
            self.surface_container_lowest = hsl_to_rgba(hue, 0.20, (base - 0.045).max(0.035));
            self.surface_container_low = hsl_to_rgba(hue, 0.19, (base - 0.020).max(0.050));
            self.surface_container = hsl_to_rgba(hue, 0.18, base);
            self.surface_container_high = hsl_to_rgba(hue, 0.17, base + 0.055);
            self.surface_container_highest = hsl_to_rgba(hue, 0.16, base + 0.105);
        }

        self.outline = hsl_to_rgba(hue, 0.12, if light { 0.50 } else { 0.58 });
        self.outline_variant = hsl_to_rgba(hue, 0.14, if light { 0.79 } else { 0.30 });
        self.inverse_surface = hsl_to_rgba(hue, 0.10, if light { 0.18 } else { 0.90 });
        self.inverse_on_surface = hsl_to_rgba(hue, 0.15, if light { 0.92 } else { 0.15 });
        self.inverse_primary = hsl_to_rgba(hue, 0.50, if light { 0.80 } else { 0.42 });
        self.error = hsl_to_rgba(
            h_red,
            s_red.clamp(0.55, 0.80),
            if light { 0.40 } else { 0.78 },
        );
        self.scrim = Rgba::new(0, 0, 0, 255);
    }

    /// Main island surface: a tinted M3 surface container whose opacity is
    /// configured by the user (`blur` / `transparency`).
    pub fn pill(&self) -> Rgba {
        self.surface_container.with_alpha(self.pill_alpha)
    }

    /// Filled tonal card (notifications, volume, menus): one tonal step above
    /// the island surface, per M3 elevation.
    pub fn card(&self) -> Rgba {
        self.surface_container_high.with_alpha(self.card_alpha)
    }

    /// M3 hover/pressed state layer: on-surface at 8%.
    pub fn hover(&self) -> Rgba {
        self.on_surface.with_alpha(20)
    }
}

pub fn colors_path() -> PathBuf {
    crate::config::home().join(".cache/iris/colors.json")
}

pub fn colors_qml_path() -> PathBuf {
    crate::config::home().join(".cache/iris/colors-quickshell.qml")
}

pub fn load() -> Theme {
    let mut theme = Theme::default();
    let mut loaded_palette = false;
    let mut loaded_m3 = false;
    if let Some(text) = crate::config::read_regular_text(&colors_path(), 1024 * 1024) {
        if let Ok(pal) = serde_json::from_str::<PaletteJson>(&text) {
            loaded_palette = true;
            let set = |slot: &mut Rgba, value: &Option<String>| {
                if let Some(hex) = value {
                    if let Some(c) = Rgba::from_hex(hex, 255) {
                        *slot = c;
                    }
                }
            };
            set(&mut theme.bg, &pal.bg);
            set(&mut theme.surface, &pal.surface);
            set(&mut theme.fg, &pal.fg);
            set(&mut theme.dim, &pal.dim);
            set(&mut theme.accent, &pal.accent);
            set(&mut theme.red, &pal.red);
            set(&mut theme.green, &pal.green);
            set(&mut theme.yellow, &pal.yellow);
            if let Some(m3) = &pal.m3 {
                loaded_m3 = m3.apply(&mut theme);
            }
        }
    }
    // The generated Qt palette carries the exact translucent pill fill. Read it
    // when available so the island matches the rest of the desktop. Fall back to
    // bg at 90% opacity.
    let mut bgs = theme.bg.with_alpha(0xE6);
    if let Some(text) = crate::config::read_regular_text(&colors_qml_path(), 1024 * 1024) {
        if let Some(pos) = text.find("property color bgs:") {
            let rest = &text[pos + "property color bgs:".len()..];
            if let Some(start) = rest.find('"') {
                if let Some(end) = rest[start + 1..].find('"') {
                    let hex = &rest[start + 1..start + 1 + end];
                    if let Some(c) = Rgba::from_hex(hex, 0xe6) {
                        bgs = c;
                    }
                }
            }
        }
    }
    theme.bgs = bgs;
    // Prefer the true HCT-derived Material 3 roles emitted by Spectrum. Fall
    // back to the legacy HSL-derived approximation for iris / bare palettes.
    if !loaded_m3 {
        theme.derive_m3();
        if loaded_palette {
            theme.on_surface = theme.fg;
        }
    }
    theme
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_hex_valid_and_malformed() {
        assert_eq!(Rgba::from_hex("#112233", 255), Some(Rgba::new(0x11, 0x22, 0x33, 255)));
        assert_eq!(Rgba::from_hex("#80aabbcc", 255), Some(Rgba::new(0xaa, 0xbb, 0xcc, 0x80)));
        // Multi-byte UTF-8 at byte boundaries must be rejected without panicking.
        assert_eq!(Rgba::from_hex("a\u{20ac}ab", 255), None);
        assert_eq!(Rgba::from_hex("\u{e9}\u{e9}\u{e9}", 255), None);
        assert_eq!(Rgba::from_hex("#gggggg", 255), None);
        assert_eq!(Rgba::from_hex("#12345", 255), None);
        assert_eq!(Rgba::from_hex("#12345678", 255), Some(Rgba::new(0x34, 0x56, 0x78, 0x12)));
    }

    #[test]
    fn m3_roles_have_tonal_ordering_and_contrast() {
        let theme = Theme::default();
        // Dark surface containers get progressively lighter.
        let lum = |c: Rgba| luminance(c);
        assert!(lum(theme.surface_container_lowest) < lum(theme.surface_container_low));
        assert!(lum(theme.surface_container_low) < lum(theme.surface_container));
        assert!(lum(theme.surface_container) < lum(theme.surface_container_high));
        assert!(lum(theme.surface_container_high) < lum(theme.surface_container_highest));
        // Primary content is legible on primary containers.
        assert!(lum(theme.on_primary_container) > lum(theme.primary_container));
        assert!(lum(theme.on_secondary_container) > lum(theme.secondary_container));
        assert!(lum(theme.on_surface_variant) > lum(theme.bg));
        assert_eq!(theme.card().r, theme.surface_container_high.r);
        assert_eq!(theme.card().a, 255);
        assert_eq!(theme.pill().r, theme.surface_container.r);
        assert_eq!(theme.pill().a, 255);
        // The accent is lifted to a saturated M3 primary, distinct from raw grey.
        assert!(luminance(theme.primary) > luminance(theme.accent));
    }
}
