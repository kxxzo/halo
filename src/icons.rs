use std::collections::HashMap;

use tiny_skia::{Pixmap, PixmapMut, Transform};

use crate::images::Clip;
use crate::theme::Rgba;

/// Legacy optical weight hints used by call sites. The restored glyph icons
/// carry the original font weight baked into their outlines, so these no
/// longer alter the rendered stroke.
pub const WEIGHT_LIGHT: f32 = 0.80;
pub const WEIGHT_REGULAR: f32 = 1.0;
pub const WEIGHT_MEDIUM: f32 = 1.18;
pub const WEIGHT_BOLD: f32 = 1.36;
pub const WEIGHT_SPLASH: f32 = 0.64;

/// Built-in interface icons, rasterized from the glyph outlines in
/// `assets/icons` once per displayed size into cached alpha masks.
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

fn weight_key(_weight: f32) -> u8 {
    0
}

struct Mask {
    width: u32,
    height: u32,
    alpha: Vec<u8>,
}

pub struct IconStore {
    trees: HashMap<(Icon, u8), Option<resvg::usvg::Tree>>,
    masks: HashMap<(Icon, u32, u8), Option<Mask>>,
    morph_masks: HashMap<(Icon, Icon, u32, u8), Option<Mask>>,
    sd_fields: HashMap<(Icon, u8), Option<Vec<f32>>>,
}

impl IconStore {
    pub fn new() -> Self {
        Self {
            trees: HashMap::new(),
            masks: HashMap::new(),
            morph_masks: HashMap::new(),
            sd_fields: HashMap::new(),
        }
    }

    fn rasterize(&mut self, icon: Icon, size: u32, weight_q: u8) -> Option<Mask> {
        let tree = self.trees.entry((icon, weight_q)).or_insert_with(|| {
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
    /// Masks are rendered once per `(icon, size)` and cached; each frame is a
    /// clipped premultiplied-alpha tint blit with no allocations.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        dst: &mut PixmapMut,
        icon: Icon,
        cx: f32,
        cy: f32,
        size: f32,
        color: Rgba,
        weight: f32,
        clip: Clip,
    ) {
        if color.a == 0
            || !size.is_finite()
            || size <= 0.0
            || !weight.is_finite()
            || !cx.is_finite()
            || !cy.is_finite()
        {
            return;
        }
        let size_px = size.round().clamp(1.0, 256.0) as u32;
        let weight_q = weight_key(weight);
        let key = (icon, size_px, weight_q);
        if let Some(existing) = self.masks.get(&key) {
            if let Some(mask) = existing {
                draw_mask(dst, mask, cx, cy, color, clip);
            }
            return;
        }
        let mask = self.rasterize(icon, size_px, weight_q);
        let visible = mask.is_some();
        self.masks.insert(key, mask);
        if visible {
            if let Some(Some(mask)) = self.masks.get(&key) {
                draw_mask(dst, mask, cx, cy, color, clip);
            }
        }
    }
}

/// Resolution of the cached signed-distance fields used by icon morphs. The
/// fields are derived from the same glyph masks as static icons, so each end
/// of a transition matches the icon set.
const SD_RES: usize = 128;

fn edt_1d(f: &[f64], d: &mut [f64], v: &mut [usize], z: &mut [f64]) {
    let n = f.len();
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    for q in 1..n {
        let mut s;
        loop {
            let p = v[k];
            s = ((f[q] + (q * q) as f64) - (f[p] + (p * p) as f64))
                / (2.0 * (q as f64 - p as f64));
            if s <= z[k] {
                if k == 0 {
                    break;
                }
                k -= 1;
            } else {
                break;
            }
        }
        k += 1;
        v[k] = q;
        z[k] = s;
        z[k + 1] = f64::INFINITY;
    }
    k = 0;
    for q in 0..n {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let p = v[k];
        let diff = q as f64 - p as f64;
        d[q] = diff * diff + f[p];
    }
}

fn edt_2d(mask: &[bool], width: usize, height: usize) -> Vec<f32> {
    let n = width * height;
    let inf = 1.0e12f64;
    let mut grid: Vec<f64> = mask
        .iter()
        .map(|&inside| if inside { 0.0 } else { inf })
        .collect();
    let mut row_out = vec![0.0f64; width.max(height)];
    let mut v = vec![0usize; width.max(height)];
    let mut z = vec![0.0f64; width.max(height) + 1];
    for y in 0..height {
        let row = &grid[y * width..(y + 1) * width];
        edt_1d(row, &mut row_out[..width], &mut v[..width], &mut z[..width + 1]);
        grid[y * width..(y + 1) * width].copy_from_slice(&row_out[..width]);
    }
    let mut col_in = vec![0.0f64; height];
    let mut col_out = vec![0.0f64; height];
    for x in 0..width {
        for y in 0..height {
            col_in[y] = grid[y * width + x];
        }
        edt_1d(&col_in, &mut col_out, &mut v[..height], &mut z[..height + 1]);
        for y in 0..height {
            grid[y * width + x] = col_out[y];
        }
    }
    let mut out = vec![0.0f32; n];
    for i in 0..n {
        out[i] = grid[i].sqrt() as f32;
    }
    out
}

/// Convert a rasterized alpha mask into a signed distance grid in mask-pixel
/// units (negative inside). The half-pixel bias places the zero level midway
/// between inside and outside pixel centers.
fn sdf_from_mask(mask: &Mask) -> Option<Vec<f32>> {
    let w = mask.width as usize;
    let h = mask.height as usize;
    if w == 0 || h == 0 || mask.alpha.len() != w * h {
        return None;
    }
    let inside: Vec<bool> = mask.alpha.iter().map(|&a| a >= 128).collect();
    if !inside.iter().any(|&v| v) || inside.iter().all(|&v| v) {
        return None;
    }
    let outside: Vec<bool> = inside.iter().map(|&v| !v).collect();
    let dist_to_outside = edt_2d(&outside, w, h);
    let dist_to_inside = edt_2d(&inside, w, h);
    let mut field = vec![0.0f32; w * h];
    for i in 0..w * h {
        field[i] = if inside[i] {
            -(dist_to_outside[i] - 0.5)
        } else {
            dist_to_inside[i] - 0.5
        };
    }
    Some(field)
}

fn sample_sd(field: &[f32], u: f32, v: f32) -> f32 {
    let max = SD_RES as f32 - 1.0;
    let x = u.clamp(0.0, max);
    let y = v.clamp(0.0, max);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(SD_RES - 1);
    let y1 = (y0 + 1).min(SD_RES - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let top = field[y0 * SD_RES + x0] * (1.0 - fx) + field[y0 * SD_RES + x1] * fx;
    let bot = field[y1 * SD_RES + x0] * (1.0 - fx) + field[y1 * SD_RES + x1] * fx;
    top * (1.0 - fy) + bot * fy
}

impl IconStore {
    fn sd_field(&mut self, icon: Icon, weight_q: u8) -> Option<&[f32]> {
        let key = (icon, weight_q);
        if !self.sd_fields.contains_key(&key) {
            let field = self
                .rasterize(icon, SD_RES as u32, weight_q)
                .and_then(|mask| sdf_from_mask(&mask));
            self.sd_fields.insert(key, field);
        }
        self.sd_fields.get(&key).and_then(|field| field.as_deref())
    }

    fn rasterize_morph(
        &mut self,
        from: Icon,
        to: Icon,
        size: u32,
        progress_q: u8,
    ) -> Option<Mask> {
        let progress = progress_q.min(32) as f32 / 32.0;
        if self.sd_field(from, 0).is_none() {
            return None;
        }
        if self.sd_field(to, 0).is_none() {
            return None;
        }
        let source = self.sd_fields.get(&(from, 0))?.as_deref()?;
        let target = self.sd_fields.get(&(to, 0))?.as_deref()?;
        let scale_source = SD_RES as f32 / size as f32;
        let scale_to_px = 1.0 / scale_source;
        let mut alpha = vec![0u8; (size * size) as usize];
        let mut any = false;
        for py in 0..size {
            let v = (py as f32 + 0.5) * scale_source - 0.5;
            for px in 0..size {
                let u = (px as f32 + 0.5) * scale_source - 0.5;
                let ds = sample_sd(source, u, v);
                let dt = sample_sd(target, u, v);
                let d = ds + (dt - ds) * progress;
                let coverage = (0.5 - d * scale_to_px).clamp(0.0, 1.0);
                let a = (coverage * 255.0).round() as u8;
                if a != 0 {
                    any = true;
                }
                alpha[(py * size + px) as usize] = a;
            }
        }
        if !any {
            return None;
        }
        Some(Mask {
            width: size,
            height: size,
            alpha,
        })
    }

    /// Morph one icon into another by blending cached signed-distance fields
    /// derived from their glyph masks. Intermediate masks are cached in 1/32
    /// progress buckets, so the hot path stays a tint blit.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_morph(
        &mut self,
        dst: &mut PixmapMut,
        from: Icon,
        to: Icon,
        progress: f32,
        cx: f32,
        cy: f32,
        size: f32,
        color: Rgba,
        clip: Clip,
    ) {
        if color.a == 0
            || !size.is_finite()
            || size <= 0.0
            || !progress.is_finite()
            || !cx.is_finite()
            || !cy.is_finite()
        {
            return;
        }
        let size_px = size.round().clamp(1.0, 256.0) as u32;
        let progress_q = (progress.clamp(0.0, 1.0) * 32.0).round() as u8;
        let key = (from, to, size_px, progress_q);
        if !self.morph_masks.contains_key(&key) {
            let mask = self.rasterize_morph(from, to, size_px, progress_q);
            self.morph_masks.insert(key, mask);
        }
        if let Some(Some(mask)) = self.morph_masks.get(&key) {
            draw_mask(dst, mask, cx, cy, color, clip);
        }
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

    fn ink(mask: &Mask) -> u64 {
        mask.alpha.iter().map(|&a| a as u64).sum()
    }

    #[test]
    fn every_icon_parses_and_rasterizes() {
        let mut store = IconStore::new();
        for icon in Icon::ALL {
            assert!(
                store.rasterize(icon, 24, 0).is_some(),
                "icon {icon:?} failed to rasterize"
            );
        }
    }

    #[test]
    fn restored_volume_icons_are_distinct_shapes() {
        let mut store = IconStore::new();
        let icons = [
            Icon::VolumeZero,
            Icon::VolumeLow,
            Icon::VolumeMedium,
            Icon::VolumeHigh,
            Icon::VolumeMute,
        ];
        let mut inks = Vec::new();
        for icon in icons {
            let mask = store.rasterize(icon, 48, 0).unwrap();
            let total = ink(&mask);
            assert!(total > 0);
            assert!(!inks.contains(&total), "duplicate volume icon {icon:?}");
            inks.push(total);
        }
    }

    #[test]
    fn play_pause_morph_blends_geometry() {
        let mut store = IconStore::new();
        let play = store
            .rasterize_morph(Icon::Play, Icon::Pause, 48, 0)
            .unwrap();
        let pause = store
            .rasterize_morph(Icon::Play, Icon::Pause, 48, 32)
            .unwrap();
        assert!(ink(&play) > 0);
        assert!(ink(&pause) > 0);
        assert_ne!(ink(&play), ink(&pause));
        let mid = store
            .rasterize_morph(Icon::Play, Icon::Pause, 48, 16)
            .unwrap();
        assert!(ink(&mid) > 0);
    }

    #[test]
    fn search_volume_morph_matches_both_static_endpoints() {
        let mut store = IconStore::new();
        let search_ref = store.rasterize(Icon::Search, 25, 0).unwrap();
        let volume_ref = store.rasterize(Icon::VolumeHigh, 22, 0).unwrap();
        let search = store
            .rasterize_morph(Icon::Search, Icon::VolumeHigh, 25, 0)
            .unwrap();
        assert!(ink(&search) > 0);
        let volume = store
            .rasterize_morph(Icon::Search, Icon::VolumeHigh, 22, 32)
            .unwrap();
        assert!(ink(&volume) > 0);
        let a = ink(&search) as f64;
        let b = ink(&search_ref) as f64;
        assert!((a - b).abs() / b.max(1.0) < 0.2, "search mismatch {a} vs {b}");
        let c = ink(&volume) as f64;
        let d = ink(&volume_ref) as f64;
        assert!((c - d).abs() / d.max(1.0) < 0.2, "volume mismatch {c} vs {d}");
        let mid = store
            .rasterize_morph(Icon::Search, Icon::VolumeHigh, 25, 16)
            .unwrap();
        assert!(ink(&mid) > 0);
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
            WEIGHT_REGULAR,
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
