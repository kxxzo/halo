use std::collections::HashMap;

use tiny_skia::{Pixmap, PixmapMut, Transform};

use crate::images::Clip;
use crate::theme::Rgba;

/// Built-in interface icons, rasterized from the SVG files in
/// `assets/icons` once per displayed size and tinted with the theme color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Search,
    ChevronRight,
    Calculator,
    Smile,
    Clipboard,
    Power,
    Restart,
    Apps,
    Equals,
    Bell,
    Close,
    Trash,
    VolumeZero,
    VolumeLow,
    VolumeMedium,
    VolumeHigh,
    VolumeMute,
    Previous,
    Play,
    Pause,
    Next,
    Checkbox,
    CheckboxChecked,
    CheckboxPartial,
    Radio,
    RadioChecked,
    Music,
}

impl Icon {
    #[cfg(test)]
    pub const ALL: [Icon; 27] = [
        Icon::Search,
        Icon::ChevronRight,
        Icon::Calculator,
        Icon::Smile,
        Icon::Clipboard,
        Icon::Power,
        Icon::Restart,
        Icon::Apps,
        Icon::Equals,
        Icon::Bell,
        Icon::Close,
        Icon::Trash,
        Icon::VolumeZero,
        Icon::VolumeLow,
        Icon::VolumeMedium,
        Icon::VolumeHigh,
        Icon::VolumeMute,
        Icon::Previous,
        Icon::Play,
        Icon::Pause,
        Icon::Next,
        Icon::Checkbox,
        Icon::CheckboxChecked,
        Icon::CheckboxPartial,
        Icon::Radio,
        Icon::RadioChecked,
        Icon::Music,
    ];

    fn svg(self) -> &'static str {
        match self {
            Icon::Search => include_str!("../assets/icons/search.svg"),
            Icon::ChevronRight => include_str!("../assets/icons/chevron-right.svg"),
            Icon::Calculator => include_str!("../assets/icons/calculator.svg"),
            Icon::Smile => include_str!("../assets/icons/smile.svg"),
            Icon::Clipboard => include_str!("../assets/icons/clipboard.svg"),
            Icon::Power => include_str!("../assets/icons/power.svg"),
            Icon::Restart => include_str!("../assets/icons/restart.svg"),
            Icon::Apps => include_str!("../assets/icons/apps.svg"),
            Icon::Equals => include_str!("../assets/icons/equals.svg"),
            Icon::Bell => include_str!("../assets/icons/bell.svg"),
            Icon::Close => include_str!("../assets/icons/close.svg"),
            Icon::Trash => include_str!("../assets/icons/trash.svg"),
            Icon::VolumeZero => include_str!("../assets/icons/volume-zero.svg"),
            Icon::VolumeLow => include_str!("../assets/icons/volume-low.svg"),
            Icon::VolumeMedium => include_str!("../assets/icons/volume-medium.svg"),
            Icon::VolumeHigh => include_str!("../assets/icons/volume-high.svg"),
            Icon::VolumeMute => include_str!("../assets/icons/volume-mute.svg"),
            Icon::Previous => include_str!("../assets/icons/previous.svg"),
            Icon::Play => include_str!("../assets/icons/play.svg"),
            Icon::Pause => include_str!("../assets/icons/pause.svg"),
            Icon::Next => include_str!("../assets/icons/next.svg"),
            Icon::Checkbox => include_str!("../assets/icons/checkbox.svg"),
            Icon::CheckboxChecked => include_str!("../assets/icons/checkbox-checked.svg"),
            Icon::CheckboxPartial => include_str!("../assets/icons/checkbox-partial.svg"),
            Icon::Radio => include_str!("../assets/icons/radio.svg"),
            Icon::RadioChecked => include_str!("../assets/icons/radio-checked.svg"),
            Icon::Music => include_str!("../assets/icons/music.svg"),
        }
    }
}

struct Mask {
    width: u32,
    height: u32,
    alpha: Vec<u8>,
}

pub struct IconStore {
    trees: HashMap<Icon, Option<resvg::usvg::Tree>>,
    masks: HashMap<(Icon, u32), Option<Mask>>,
}

impl IconStore {
    pub fn new() -> Self {
        Self {
            trees: HashMap::new(),
            masks: HashMap::new(),
        }
    }

    fn rasterize(&mut self, icon: Icon, size: u32) -> Option<Mask> {
        let tree = self.trees.entry(icon).or_insert_with(|| {
            resvg::usvg::Tree::from_str(
                icon.svg(),
                &resvg::usvg::Options::default(),
                &resvg::usvg::Resolvers::default(),
            )
            .ok()
        });
        let tree = tree.as_ref()?;
        let svg_size = tree.size();
        let max_side = svg_size.width().max(svg_size.height());
        if !max_side.is_finite() || max_side <= 0.0 {
            return None;
        }
        let scale = size as f32 / max_side;
        let width = (svg_size.width() * scale).round().max(1.0) as u32;
        let height = (svg_size.height() * scale).round().max(1.0) as u32;
        let mut pixmap = Pixmap::new(width, height)?;
        resvg::render(tree, Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        let alpha: Vec<u8> = pixmap
            .data()
            .chunks_exact(4)
            .map(|pixel| pixel[3])
            .collect();
        if alpha.iter().all(|&a| a == 0) {
            return None;
        }
        Some(Mask {
            width,
            height,
            alpha,
        })
    }

    /// Draw an icon centered at `(cx, cy)` in local surface coordinates.
    /// The mask is rendered from SVG once per `(icon, size)` and cached; each
    /// frame is a clipped premultiplied-alpha tint blit with no allocations.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        dst: &mut PixmapMut,
        icon: Icon,
        cx: f32,
        cy: f32,
        size: f32,
        color: Rgba,
        clip: Clip,
    ) {
        if color.a == 0 || !size.is_finite() || size <= 0.0 || !cx.is_finite() || !cy.is_finite() {
            return;
        }
        let size_px = size.round().clamp(1.0, 256.0) as u32;
        let key = (icon, size_px);
        if !self.masks.contains_key(&key) {
            let mask = self.rasterize(icon, size_px);
            self.masks.insert(key, mask);
        }
        let Some(mask) = self.masks.get(&key).and_then(|mask| mask.as_ref()) else {
            return;
        };
        draw_mask(dst, mask, cx, cy, color, clip);
    }
}

fn draw_mask(dst: &mut PixmapMut, mask: &Mask, cx: f32, cy: f32, color: Rgba, clip: Clip) {
    if mask.width == 0 || mask.height == 0 {
        return;
    }
    let x0 = (cx - mask.width as f32 * 0.5).round() as i32;
    let y0 = (cy - mask.height as f32 * 0.5).round() as i32;
    let (clip_x0, clip_y0, clip_x1, clip_y1) = clip
        .map(|(left, top, right, bottom)| {
            (
                left.floor() as i32,
                top.floor() as i32,
                right.ceil() as i32,
                bottom.ceil() as i32,
            )
        })
        .unwrap_or((i32::MIN, i32::MIN, i32::MAX, i32::MAX));
    let dst_w = dst.width() as i32;
    let dst_h = dst.height() as i32;
    let px0 = x0.max(0).max(clip_x0);
    let py0 = y0.max(0).max(clip_y0);
    let px1 = (x0 + mask.width as i32).min(dst_w).min(clip_x1);
    let py1 = (y0 + mask.height as i32).min(dst_h).min(clip_y1);
    if px1 <= px0 || py1 <= py0 {
        return;
    }
    let base_alpha = color.a as u32;
    let data = dst.data_mut();
    let stride = dst_w as usize * 4;
    let mask_w = mask.width as usize;
    for py in py0..py1 {
        let src_row = (py - y0) as usize * mask_w;
        let dst_row = py as usize * stride;
        for px in px0..px1 {
            let coverage = mask.alpha[src_row + (px - x0) as usize] as u32;
            if coverage == 0 {
                continue;
            }
            let sa = (base_alpha * coverage + 127) / 255;
            if sa == 0 {
                continue;
            }
            let inv = 255 - sa;
            let sr = (color.r as u32 * sa + 127) / 255;
            let sg = (color.g as u32 * sa + 127) / 255;
            let sb = (color.b as u32 * sa + 127) / 255;
            let di = dst_row + px as usize * 4;
            data[di] = ((sr * 255 + data[di] as u32 * inv + 127) / 255).min(255) as u8;
            data[di + 1] = ((sg * 255 + data[di + 1] as u32 * inv + 127) / 255).min(255) as u8;
            data[di + 2] = ((sb * 255 + data[di + 2] as u32 * inv + 127) / 255).min(255) as u8;
            data[di + 3] = ((sa * 255 + data[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_parses_and_rasterizes() {
        let mut store = IconStore::new();
        for icon in Icon::ALL {
            assert!(
                store.rasterize(icon, 24).is_some(),
                "icon {icon:?} failed to rasterize"
            );
        }
    }

    #[test]
    fn draw_tints_inside_clip_only() {
        let mut pixmap = Pixmap::new(32, 32).unwrap();
        let mut store = IconStore::new();
        store.draw(
            &mut pixmap.as_mut(),
            Icon::Close,
            16.0,
            16.0,
            24.0,
            Rgba::new(255, 0, 0, 255),
            Some((0.0, 0.0, 16.0, 32.0)),
        );
        let data = pixmap.data();
        assert!(data.chunks_exact(4).any(|p| p[3] > 0));
        for y in 0..32 {
            for x in 16..32 {
                let i = (y * 32 + x) * 4;
                assert_eq!(data[i + 3], 0);
            }
        }
    }
}
