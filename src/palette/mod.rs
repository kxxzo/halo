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

pub const SWATCHES: usize = 8;

fn argb_to_rgba(argb: color::Argb) -> Rgba {
    Rgba::new(
        color::red(argb),
        color::green(argb),
        color::blue(argb),
        255,
    )
}

/// Extract the eight key Material 3 colours shown along the bottom of a
/// wallpaper card. Uses the same forced-dark glass scheme Halo applies when
/// switching wallpapers.
pub fn extract(image: &DecodedImage) -> Option<[Rgba; SWATCHES]> {
    let analysis = source::analyze_rgba(image, false).ok()?;
    let theme = scheme::Theme::tonal_spot(analysis.source, true, true, analysis.avg_tone);
    let m = &theme.m3;
    Some([
        argb_to_rgba(m.surface_container),
        argb_to_rgba(m.surface_container_high),
        argb_to_rgba(m.primary),
        argb_to_rgba(m.primary_container),
        argb_to_rgba(m.secondary_container),
        argb_to_rgba(m.tertiary),
        argb_to_rgba(m.error),
        argb_to_rgba(m.on_surface_variant),
    ])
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
    fn extracts_opaque_m3_palette() {
        let palette = extract(&solid(40, 90, 210)).unwrap();
        assert_eq!(palette.len(), SWATCHES);
        assert!(palette.iter().all(|c| c.a == 255));
        assert_ne!(palette[0], palette[2]);
        assert_ne!(palette[2], palette[6]);
    }

    #[test]
    fn different_wallpapers_produce_different_palettes() {
        let blue = extract(&solid(30, 80, 220)).unwrap();
        let orange = extract(&solid(230, 120, 40)).unwrap();
        assert_ne!(blue[2], orange[2]);
        assert_ne!(blue[5], orange[5]);
    }

    #[test]
    fn neutral_wallpaper_stays_achromatic() {
        let palette = extract(&solid(128, 128, 128)).unwrap();
        let primary = palette[2];
        assert!((primary.r as i32 - primary.g as i32).abs() <= 1);
        assert!((primary.g as i32 - primary.b as i32).abs() <= 1);
    }
}
