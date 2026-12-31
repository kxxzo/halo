use std::borrow::Cow;
use std::collections::HashMap;

use tiny_skia::{Pixmap, PixmapMut, Transform};

use crate::images::Clip;
use crate::theme::Rgba;

/// Optical stroke-weight multipliers for the contexts built-in icons appear in.
pub const WEIGHT_LIGHT: f32 = 0.80;
pub const WEIGHT_REGULAR: f32 = 1.0;
pub const WEIGHT_MEDIUM: f32 = 1.18;
pub const WEIGHT_BOLD: f32 = 1.36;
/// Large splash artwork reads better with a comparatively lighter stroke.
pub const WEIGHT_SPLASH: f32 = 0.64;

const WEIGHT_STEPS: f32 = 16.0;
const MIN_WEIGHT: f32 = 0.35;
const MAX_WEIGHT: f32 = 2.2;
/// Stroke width in the 960-unit Material Symbols grid at regular weight.
const STROKE_UNITS: f32 = 46.0;

/// Built-in interface icons, rasterized from the SVGs in `assets/icons` once
/// per displayed size and weight bucket into cached alpha masks.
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
    VolumeWave1,
    VolumeWave2,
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
    pub const ALL: [Icon; 26] = [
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
        Icon::VolumeWave1,
        Icon::VolumeWave2,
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
            Icon::VolumeWave1 => include_str!("../assets/icons/volume-wave1.svg"),
            Icon::VolumeWave2 => include_str!("../assets/icons/volume-wave2.svg"),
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

    /// Filled glyphs already carry more optical mass than outlined ones, so
    /// they need a slightly slimmer added stroke to keep the same perceived
    /// weight as the rest of the set.
    fn stroke_scale(self) -> f32 {
        match self {
            Icon::Play
            | Icon::Pause
            | Icon::Previous
            | Icon::Next
            | Icon::CheckboxChecked
            | Icon::CheckboxPartial
            | Icon::RadioChecked => 0.76,
            Icon::Search => 1.5,
            Icon::Smile | Icon::Bell | Icon::Music => 0.94,
            _ => 1.0,
        }
    }
}

fn weight_key(weight: f32) -> u8 {
    (weight.clamp(MIN_WEIGHT, MAX_WEIGHT) * WEIGHT_STEPS).round() as u8
}

fn weight_from_key(key: u8) -> f32 {
    key as f32 / WEIGHT_STEPS
}

fn format_attr_float(value: f32) -> String {
    let mut text = format!("{value:.2}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text.is_empty() {
        text.push('0');
    }
    text
}

/// Inject a round-capped stroke into the Material Symbols path so the single
/// stroke weight parameter smoothly thickens or lightens every outline while
/// preserving the rounded shape geometry.
fn weighted_svg(icon: Icon, weight: f32) -> Cow<'static, str> {
    let src = icon.svg();
    let stroke = format_attr_float(STROKE_UNITS * icon.stroke_scale() * weight);
    let Some(open_end) = src.find('>') else {
        return Cow::Borrowed(src);
    };
    if !src.starts_with("<svg") {
        return Cow::Borrowed(src);
    }
    let mut out = String::with_capacity(src.len() + 128);
    out.push_str(&src[..open_end]);
    out.push_str(&format!(
        " fill=\"#fff\" stroke=\"#fff\" stroke-width=\"{stroke}\" stroke-linecap=\"round\" stroke-linejoin=\"round\""
    ));
    out.push_str(&src[open_end..]);
    Cow::Owned(out)
}

struct Mask {
    width: u32,
    height: u32,
    alpha: Vec<u8>,
}

pub struct IconStore {
    trees: HashMap<(Icon, u8), Option<resvg::usvg::Tree>>,
    masks: HashMap<(Icon, u32, u8), Option<Mask>>,
    morph_masks: HashMap<(u32, u8, u8), Option<Mask>>,
    sd_fields: HashMap<(Icon, u8), Option<Vec<f32>>>,
    shared_masks: HashMap<(u32, u8, u8, u8), Option<Mask>>,
}

impl IconStore {
    pub fn new() -> Self {
        Self {
            trees: HashMap::new(),
            masks: HashMap::new(),
            morph_masks: HashMap::new(),
            sd_fields: HashMap::new(),
            shared_masks: HashMap::new(),
        }
    }

    fn rasterize(&mut self, icon: Icon, size: u32, weight_q: u8) -> Option<Mask> {
        let tree = self.trees.entry((icon, weight_q)).or_insert_with(|| {
            let svg = weighted_svg(icon, weight_from_key(weight_q));
            resvg::usvg::Tree::from_str(
                svg.as_ref(),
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
    /// Masks are rendered once per `(icon, size, weight)` and cached; each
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

/// Signed distance to the rounded triangle used by the Play glyph, already
/// expanded by `stroke` (the half-width of the injected outline). Coordinates
/// follow the 960-unit Material Symbols grid.
fn sd_play_triangle(x: f32, y: f32, stroke: f32) -> f32 {
    // Outer triangle corners at (320, 200.26), (760.55, 480), (320, 759.74)
    // with 40-unit rounded corners; these are the inward-offset core corners.
    const CORE: [(f32, f32); 3] = [
        (685.9292, 480.0),
        (360.0, 686.9582),
        (360.0, 273.0418),
    ];
    let mut min_d2 = f32::MAX;
    let mut inside = true;
    for i in 0..3 {
        let (ax, ay) = CORE[i];
        let (bx, by) = CORE[(i + 1) % 3];
        let ex = bx - ax;
        let ey = by - ay;
        let px = x - ax;
        let py = y - ay;
        let t = ((px * ex + py * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
        let dx = px - ex * t;
        let dy = py - ey * t;
        min_d2 = min_d2.min(dx * dx + dy * dy);
        let cross = ex * py - ey * px;
        if cross < 0.0 {
            inside = false;
        }
    }
    let dist = min_d2.sqrt();
    // Inside the core triangle the signed distance is negative; offset the
    // core by the base corner radius and the animated outline half-width.
    (if inside { -dist } else { dist }) - 40.0 - stroke
}

/// Signed distance to the Pause glyph: two vertical capsules.
fn sd_pause_capsules(x: f32, y: f32, stroke: f32) -> f32 {
    let cy = (y - 480.0).clamp(-200.0, 200.0) + 480.0;
    let dxl = x - 320.0;
    let dyl = y - cy;
    let dxr = x - 640.0;
    let dyr = y - cy;
    let dl = (dxl * dxl + dyl * dyl).sqrt();
    let dr = (dxr * dxr + dyr * dyr).sqrt();
    dl.min(dr) - 80.0 - stroke
}

fn rasterize_play_morph(size: u32, weight_q: u8, progress_q: u8) -> Option<Mask> {
    let progress = progress_q.min(32) as f32 / 32.0;
    let weight = weight_from_key(weight_q);
    // Play/Pause use the filled-glyph optical stroke scale (0.76).
    let stroke = 0.5 * STROKE_UNITS * 0.76 * weight;
    let grid = 960.0;
    let scale = size as f32 / grid;
    let mut alpha = vec![0u8; (size * size) as usize];
    let mut any = false;
    for py in 0..size {
        let y = (py as f32 + 0.5) / scale;
        for px in 0..size {
            let x = (px as f32 + 0.5) / scale;
            let d_play = sd_play_triangle(x, y, stroke);
            let d_pause = sd_pause_capsules(x, y, stroke);
            let d = d_play + (d_pause - d_play) * progress;
            let coverage = (0.5 - d * scale).clamp(0.0, 1.0);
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
    /// Draw the Play/Pause control at a continuous shape-morph progress
    /// (`0` = Play triangle, `1` = Pause capsules). Intermediate masks are
    /// rasterized analytically from the blended signed distance fields and
    /// cached in 1/32 progress buckets, so the hot path stays a tint blit.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_play_morph(
        &mut self,
        dst: &mut PixmapMut,
        progress: f32,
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
            || !progress.is_finite()
            || !cx.is_finite()
            || !cy.is_finite()
        {
            return;
        }
        let size_px = size.round().clamp(1.0, 256.0) as u32;
        let weight_q = weight_key(weight);
        let progress_q = (progress.clamp(0.0, 1.0) * 32.0).round() as u8;
        let key = (size_px, weight_q, progress_q);
        if !self.morph_masks.contains_key(&key) {
            let mask = rasterize_play_morph(size_px, weight_q, progress_q);
            self.morph_masks.insert(key, mask);
        }
        if let Some(Some(mask)) = self.morph_masks.get(&key) {
            draw_mask(dst, mask, cx, cy, color, clip);
        }
    }
}

/// Resolution of the cached signed-distance fields used by the Search <->
/// Volume glyph morph. The fields are derived from the same stroked SVG masks
/// as static icons, so each end of the transition matches the icon set.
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

    fn rasterize_shared_morph(
        &mut self,
        size: u32,
        search_weight_q: u8,
        volume_weight_q: u8,
        progress_q: u8,
    ) -> Option<Mask> {
        let progress = progress_q.min(32) as f32 / 32.0;
        if self.sd_field(Icon::Search, search_weight_q).is_none() {
            return None;
        }
        if self.sd_field(Icon::VolumeZero, volume_weight_q).is_none() {
            return None;
        }
        let search = self.sd_fields.get(&(Icon::Search, search_weight_q))?.as_deref()?;
        let volume = self
            .sd_fields
            .get(&(Icon::VolumeZero, volume_weight_q))?
            .as_deref()?;
        let scale_source = SD_RES as f32 / size as f32;
        let scale_to_px = 1.0 / scale_source;
        let mut alpha = vec![0u8; (size * size) as usize];
        let mut any = false;
        for py in 0..size {
            let v = (py as f32 + 0.5) * scale_source - 0.5;
            for px in 0..size {
                let u = (px as f32 + 0.5) * scale_source - 0.5;
                let ds = sample_sd(search, u, v);
                let dv = sample_sd(volume, u, v);
                let d = ds + (dv - ds) * progress;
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

    /// Morph the launcher Search magnifier into the current Volume speaker
    /// (`progress` 0 = Search, 1 = speaker base). Both shapes are cached signed
    /// distance fields from the stroked SVG masks; blending the fields keeps a
    /// single clean silhouette through the transition instead of crossfading
    /// two glyphs. Intermediate masks are cached in 1/32 progress buckets.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_search_volume_morph(
        &mut self,
        dst: &mut PixmapMut,
        progress: f32,
        cx: f32,
        cy: f32,
        size: f32,
        color: Rgba,
        search_weight: f32,
        volume_weight: f32,
        clip: Clip,
    ) {
        if color.a == 0
            || !size.is_finite()
            || size <= 0.0
            || !search_weight.is_finite()
            || !volume_weight.is_finite()
            || !progress.is_finite()
            || !cx.is_finite()
            || !cy.is_finite()
        {
            return;
        }
        let size_px = size.round().clamp(1.0, 256.0) as u32;
        let swq = weight_key(search_weight);
        let vwq = weight_key(volume_weight);
        let pq = (progress.clamp(0.0, 1.0) * 32.0).round() as u8;
        let key = (size_px, swq, vwq, pq);
        if !self.shared_masks.contains_key(&key) {
            let mask = self.rasterize_shared_morph(size_px, swq, vwq, pq);
            self.shared_masks.insert(key, mask);
        }
        if let Some(Some(mask)) = self.shared_masks.get(&key) {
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
            for weight in [WEIGHT_LIGHT, WEIGHT_REGULAR, WEIGHT_BOLD] {
                let q = weight_key(weight);
                assert!(
                    store.rasterize(icon, 24, q).is_some(),
                    "icon {icon:?} at weight {weight} failed to rasterize"
                );
            }
        }
    }

    #[test]
    fn heavier_weight_adds_ink_even_for_filled_icons() {
        let mut store = IconStore::new();
        for icon in Icon::ALL {
            let light = store
                .rasterize(icon, 48, weight_key(WEIGHT_LIGHT))
                .unwrap();
            let bold = store.rasterize(icon, 48, weight_key(WEIGHT_BOLD)).unwrap();
            assert!(
                ink(&bold) > ink(&light),
                "icon {icon:?} did not gain coverage with weight"
            );
        }
    }

    #[test]
    fn weighted_svg_injects_round_stroke() {
        let svg = weighted_svg(Icon::Search, 1.0);
        assert!(svg.contains("stroke-width=\"69\""));
        assert!(svg.contains("stroke-linecap=\"round\""));
        let bold = weighted_svg(Icon::Search, 1.5);
        assert!(bold.contains("stroke-width=\"103.5\""));
    }

    #[test]
    fn volume_layers_are_independent_shapes() {
        for icon in [
            Icon::VolumeZero,
            Icon::VolumeWave1,
            Icon::VolumeWave2,
            Icon::VolumeMute,
        ] {
            assert!(!icon.svg().contains("fill=\"none\""));
            assert!(icon.svg().contains("<path d=\""));
        }
    }

    #[test]
    fn play_pause_morph_endpoints_match_their_shapes() {
        // At play, the middle of the triangle is inked and the gap between
        // pause bars is not; at pause, the bars separate at the horizontal
        // center while the left bar keeps ink.
        let play = rasterize_play_morph(48, weight_key(WEIGHT_MEDIUM), 0).unwrap();
        let pause = rasterize_play_morph(48, weight_key(WEIGHT_MEDIUM), 32).unwrap();
        assert!(mid_alpha(&play, 24.0, 24.0) > 200);
        assert_eq!(mid_alpha(&pause, 24.0, 24.0), 0);
        assert!(mid_alpha(&pause, 16.0, 24.0) > 200);
        assert!(mid_alpha(&play, 16.0, 24.0) > 200);
        let mid = rasterize_play_morph(48, weight_key(WEIGHT_MEDIUM), 16).unwrap();
        assert!(ink(&mid) > 0);
        assert_ne!(ink(&play), ink(&pause));
    }

    fn mid_alpha(mask: &Mask, cx: f32, cy: f32) -> u8 {
        let x = (cx * mask.width as f32 / 48.0) as u32;
        let y = (cy * mask.height as f32 / 48.0) as u32;
        mask.alpha[(y * mask.width + x) as usize]
    }

    #[test]
    fn search_volume_morph_matches_both_static_endpoints() {
        let mut store = IconStore::new();
        let sw = weight_key(WEIGHT_REGULAR);
        let vw = weight_key(WEIGHT_MEDIUM);
        let search_ref = store.rasterize(Icon::Search, 25, sw).unwrap();
        let volume_ref = store.rasterize(Icon::VolumeZero, 22, vw).unwrap();
        let play = store
            .rasterize_shared_morph(25, sw, vw, 0)
            .unwrap();
        assert!(ink(&play) > 0);
        assert_ne!(ink(&play), ink(&search_ref));
        let volume = store.rasterize_shared_morph(22, sw, vw, 32).unwrap();
        assert!(ink(&volume) > 0);
        // The SDF rasterization is derived from the 128 px mask of the same
        // stroked SVG, so the endpoint coverage stays within a few percent.
        let a = ink(&play) as f64;
        let b = ink(&search_ref) as f64;
        assert!((a - b).abs() / b.max(1.0) < 0.2, "play mismatch {a} vs {b}");
        let c = ink(&volume) as f64;
        let d = ink(&volume_ref) as f64;
        assert!((c - d).abs() / d.max(1.0) < 0.2, "volume mismatch {c} vs {d}");
        let mid = store.rasterize_shared_morph(25, sw, vw, 16).unwrap();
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
