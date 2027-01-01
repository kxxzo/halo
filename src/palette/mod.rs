//! Fast per-wallpaper Material 3 palette extraction.
//!
//! This mirrors the desktop palette generator (Spectrum) so the wallpaper
//! switcher can preview the colours each wallpaper will produce. The source
//! colour is extracted from the already-decoded thumbnail; results are
//! intentionally not cached because generation only takes a couple of
//! milliseconds and the switcher only shows a few cards at once.

#![allow(dead_code)]

mod color;
mod scheme;
mod source;

use crate::images::DecodedImage;
use crate::theme::Rgba;

fn argb_to_rgba(argb: color::Argb) -> Rgba {
    Rgba::new(
        color::red(argb),
        color::green(argb),
        color::blue(argb),
        255,
    )
}

/// Black/white/neutral swatches are omitted from the switcher preview: they
/// read as empty or dirty spots against the photography instead of palette
/// colours. Keep only clearly coloured, non-black roles.
fn is_palette_swatch(color: Rgba) -> bool {
    let max = color.r.max(color.g).max(color.b);
    let min = color.r.min(color.g).min(color.b);
    max >= 40 && max - min >= 32
}

/// Extract the chromatic Material 3 colours shown in a wallpaper card's
/// palette dock. Uses the same forced-dark glass scheme Halo applies when
/// switching wallpapers.
pub fn extract(image: &DecodedImage) -> Option<Vec<Rgba>> {
    let analysis = source::analyze_rgba(image, false).ok()?;
    let theme = scheme::Theme::tonal_spot(analysis.source, true, true, analysis.avg_tone);
    let m = &theme.m3;
    let colors = [
        m.primary,
        m.primary_container,
        m.secondary,
        m.secondary_container,
        m.tertiary,
        m.tertiary_container,
        m.error,
    ];
    let palette: Vec<Rgba> = colors
        .into_iter()
        .map(argb_to_rgba)
        .filter(|color| is_palette_swatch(*color))
        .collect();
    (!palette.is_empty()).then_some(palette)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(r: u8, g: u8, b: u8) -> DecodedImage {
        let mut data = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..16 * 16 {
            data.extend_from_slice(&[r, g, b, 255]);
        }
        DecodedImage {
            width: 16,
            height: 16,
            data,
        }
    }

    #[test]
    fn extracts_opaque_chromatic_palette() {
        let palette = extract(&solid(40, 90, 210)).unwrap();
        assert!(!palette.is_empty());
        assert!(palette.iter().all(|c| c.a == 255 && is_palette_swatch(*c)));
    }

    #[test]
    fn different_wallpapers_produce_different_palettes() {
        let blue = extract(&solid(30, 80, 220)).unwrap();
        let orange = extract(&solid(230, 120, 40)).unwrap();
        assert_ne!(blue[0], orange[0]);
    }

    #[test]
    fn neutral_wallpaper_omits_gray_swatches() {
        let palette = extract(&solid(128, 128, 128)).unwrap();
        assert!(palette.iter().all(|c| {
            let max = c.r.max(c.g).max(c.b);
            let min = c.r.min(c.g).min(c.b);
            max - min >= 32
        }));
    }
}
