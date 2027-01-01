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
    pub const ALL: [Icon; 24] = [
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

/// Original Halo volume glyph geometry on the 1000-unit font grid. The
/// speaker sits in its high-volume position; the wave layers are scaled
/// outward from the speaker as the volume rises and the whole composition is
/// recentered horizontally so the low/medium/high endpoints match the old
/// font glyphs.
const VOLUME_LEVELS: u8 = 64;
const VOLUME_SPEAKER: &str =
    "M125 375L125 625L291 625L500 834L500 166L291 375L125 375Z";
const VOLUME_WAVE: &str = "M688 500Q688 445 659.5 400Q631 355 584 332L584 666Q631 645 659.5 600Q688 555 688 500Z";
const VOLUME_OUTER: &str = "M584 135L584 221Q674 248 732.5 325Q791 402 791 500Q791 598 732.5 675Q674 752 584 779L584 865Q666 845 732.5 792.5Q799 740 837 664Q875 588 875 500Q875 412 837 336Q799 260 732.5 207.5Q666 155 584 135Z";

fn volume_svg(level_q: u8) -> String {
    let level = level_q.min(VOLUME_LEVELS) as f32 / VOLUME_LEVELS as f32;
    // 0..50% grows the inner filled semicircle outward; 50..100% grows the
    // outer ring wave outward after it.
    let inner = (level / 0.5).clamp(0.0, 1.0);
    let outer = ((level - 0.5) / 0.5).clamp(0.0, 1.0);
    let width_growth = 188.0 * inner + 187.0 * outer;
    let shift = 187.5 - width_growth * 0.5;
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" height=\"1000\" viewBox=\"0 0 1000 1000\" width=\"1000\"><g transform=\"translate({shift:.2} 0)\"><path d=\"{VOLUME_SPEAKER}\"/>"
    );
    if inner > 0.0001 {
        svg.push_str(&format!(
            "<g transform=\"translate(584 500) scale({inner:.4}) translate(-584 -500)\"><path d=\"{VOLUME_WAVE}\"/></g>"
        ));
    }
    if outer > 0.0001 {
        svg.push_str(&format!(
            "<g transform=\"translate(584 500) scale({outer:.4}) translate(-584 -500)\"><path d=\"{VOLUME_OUTER}\"/></g>"
        ));
    }
    svg.push_str("</g></svg>");
    svg
}

struct Mask {
    width: u32,
    height: u32,
    alpha: Vec<u8>,
}

fn rasterize_tree(tree: &resvg::usvg::Tree, size: u32) -> Option<Mask> {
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

pub struct IconStore {
    trees: HashMap<(Icon, u8), Option<resvg::usvg::Tree>>,
    masks: HashMap<(Icon, u32, u8), Option<Mask>>,
    morph_masks: HashMap<(Icon, Icon, u32, u8), Option<Mask>>,
    sd_fields: HashMap<(Icon, u8), Option<Vec<f32>>>,
    volume_trees: HashMap<u8, Option<resvg::usvg::Tree>>,
    volume_masks: HashMap<(u32, u8), Option<Mask>>,
    volume_sd_fields: HashMap<u8, Option<Vec<f32>>>,
    search_volume_masks: HashMap<(u32, u8, u8), Option<Mask>>,
}

impl IconStore {
    pub fn new() -> Self {
        Self {
            trees: HashMap::new(),
            masks: HashMap::new(),
            morph_masks: HashMap::new(),
            sd_fields: HashMap::new(),
            volume_trees: HashMap::new(),
            volume_masks: HashMap::new(),
            volume_sd_fields: HashMap::new(),
            search_volume_masks: HashMap::new(),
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
        rasterize_tree(tree.as_ref()?, size)
    }

    fn rasterize_volume(&mut self, size: u32, level_q: u8) -> Option<Mask> {
        let tree = self.volume_trees.entry(level_q).or_insert_with(|| {
            let svg = volume_svg(level_q);
            resvg::usvg::Tree::from_str(
                &svg,
                &resvg::usvg::Options::default(),
                &resvg::usvg::Resolvers::default(),
            )
            .ok()
        });
        rasterize_tree(tree.as_ref()?, size)
    }

    /// Draw the speaker with its wave semicircles grown to `level` (0..1).
    /// Masks are cached per displayed size and 1/64 level bucket.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_volume(
        &mut self,
        dst: &mut PixmapMut,
        level: f32,
        cx: f32,
        cy: f32,
        size: f32,
        color: Rgba,
        clip: Clip,
    ) {
        if color.a == 0
            || !size.is_finite()
            || size <= 0.0
            || !level.is_finite()
            || !cx.is_finite()
            || !cy.is_finite()
        {
            return;
        }
        let size_px = size.round().clamp(1.0, 256.0) as u32;
        let level_q = (level.clamp(0.0, 1.0) * VOLUME_LEVELS as f32).round() as u8;
        let key = (size_px, level_q);
        if !self.volume_masks.contains_key(&key) {
            let mask = self.rasterize_volume(size_px, level_q);
            self.volume_masks.insert(key, mask);
        }
        if let Some(Some(mask)) = self.volume_masks.get(&key) {
            draw_mask(dst, mask, cx, cy, color, clip);
        }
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

fn blend_sd_fields(
    source: &[f32],
    target: &[f32],
    size: u32,
    progress_q: u8,
) -> Option<Mask> {
    let progress = progress_q.min(32) as f32 / 32.0;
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

    fn sd_field_volume(&mut self, level_q: u8) -> Option<&[f32]> {
        if !self.volume_sd_fields.contains_key(&level_q) {
            let field = self
                .rasterize_volume(SD_RES as u32, level_q)
                .and_then(|mask| sdf_from_mask(&mask));
            self.volume_sd_fields.insert(level_q, field);
        }
        self.volume_sd_fields
            .get(&level_q)
            .and_then(|field| field.as_deref())
    }

    fn rasterize_morph(
        &mut self,
        from: Icon,
        to: Icon,
        size: u32,
        progress_q: u8,
    ) -> Option<Mask> {
        if self.sd_field(from, 0).is_none() {
            return None;
        }
        if self.sd_field(to, 0).is_none() {
            return None;
        }
        let source = self.sd_fields.get(&(from, 0))?.as_deref()?;
        let target = self.sd_fields.get(&(to, 0))?.as_deref()?;
        blend_sd_fields(source, target, size, progress_q)
    }

    fn rasterize_search_volume_morph(
        &mut self,
        level_q: u8,
        size: u32,
        progress_q: u8,
    ) -> Option<Mask> {
        if self.sd_field(Icon::Search, 0).is_none() {
            return None;
        }
        if self.sd_field_volume(level_q).is_none() {
            return None;
        }
        let search = self.sd_fields.get(&(Icon::Search, 0))?.as_deref()?;
        let volume = self.volume_sd_fields.get(&level_q)?.as_deref()?;
        blend_sd_fields(search, volume, size, progress_q)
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

    /// Morph the launcher Search magnifier into either a static volume glyph
    /// or the live procedural volume icon at `target_level`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_search_volume_morph(
        &mut self,
        dst: &mut PixmapMut,
        progress: f32,
        target_icon: Option<Icon>,
        target_level: f32,
        cx: f32,
        cy: f32,
        size: f32,
        color: Rgba,
        clip: Clip,
    ) {
        if let Some(icon) = target_icon {
            self.draw_morph(dst, Icon::Search, icon, progress, cx, cy, size, color, clip);
            return;
        }
        if color.a == 0
            || !size.is_finite()
            || size <= 0.0
            || !progress.is_finite()
            || !target_level.is_finite()
            || !cx.is_finite()
            || !cy.is_finite()
        {
            return;
        }
        let size_px = size.round().clamp(1.0, 256.0) as u32;
        let level_q = (target_level.clamp(0.0, 1.0) * VOLUME_LEVELS as f32).round() as u8;
        let progress_q = (progress.clamp(0.0, 1.0) * 32.0).round() as u8;
        let key = (size_px, level_q, progress_q);
        if !self.search_volume_masks.contains_key(&key) {
            let mask = self.rasterize_search_volume_morph(level_q, size_px, progress_q);
            self.search_volume_masks.insert(key, mask);
        }
        if let Some(Some(mask)) = self.search_volume_masks.get(&key) {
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
    fn volume_waves_grow_with_level() {
        let mut store = IconStore::new();
        let low = store.rasterize_volume(48, 8).unwrap();
        let medium = store.rasterize_volume(48, 32).unwrap();
        let high = store.rasterize_volume(48, 64).unwrap();
        assert!(ink(&low) > 0);
        assert!(ink(&medium) > ink(&low));
        assert!(ink(&high) > ink(&medium));
        let zero = store.rasterize_volume(48, 0).unwrap();
        assert!(ink(&zero) > 0);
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
        let volume_ref = store.rasterize_volume(22, 64).unwrap();
        let search = store
            .rasterize_search_volume_morph(64, 25, 0)
            .unwrap();
        assert!(ink(&search) > 0);
        let volume = store
            .rasterize_search_volume_morph(64, 22, 32)
            .unwrap();
        assert!(ink(&volume) > 0);
        let a = ink(&search) as f64;
        let b = ink(&search_ref) as f64;
        assert!((a - b).abs() / b.max(1.0) < 0.2, "search mismatch {a} vs {b}");
        let c = ink(&volume) as f64;
        let d = ink(&volume_ref) as f64;
        assert!((c - d).abs() / d.max(1.0) < 0.2, "volume mismatch {c} vs {d}");
        let mid = store
            .rasterize_search_volume_morph(64, 25, 16)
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
