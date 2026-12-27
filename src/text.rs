use fontdue::{Font, FontSettings};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use tiny_skia::PixmapMut;

use crate::config::General;
use crate::images::Clip;
use crate::theme::Rgba;

#[derive(Clone)]
struct Glyph {
    metrics: fontdue::Metrics,
    bitmap: Arc<Vec<u8>>,
    width: usize,
    height: usize,
}

struct EmojiFont {
    data: MappedFont,
}

struct EmojiGlyph {
    w: u32,
    h: u32,
    data: Vec<u8>,
}

pub struct FontSet {
    pub regular: Font,
    pub bold: Font,
    cache: HashMap<(char, u32, bool, u8, u8), Arc<Glyph>>,
    emoji: Option<Option<EmojiFont>>,
    emoji_family: Option<String>,
    emoji_cache: HashMap<(char, u32), Option<Arc<EmojiGlyph>>>,
    /// Rectangle every glyph is clipped to, in pixmap coordinates. Set by the
    /// renderer to the island bounds so panel content cannot spill out while
    /// the pill animates.
    pub clip: Clip,
}

fn fc_match(pattern: &str) -> Option<PathBuf> {
    let out = Command::new("fc-match")
        .args(["-f", "%{file}", pattern])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

/// Read-only memory mapping of a font file. The font bytes stay in page cache
/// instead of being copied into an owned heap buffer: two 20 MB CJK/Nerd fonts
/// were ~40 MB of RSS, and only the tables for glyphs actually drawn fault in.
struct MappedFont {
    ptr: *const u8,
    len: usize,
}

impl std::ops::Deref for MappedFont {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl Drop for MappedFont {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            unsafe {
                libc::munmap(self.ptr as *mut libc::c_void, self.len);
            }
        }
    }
}

// The mapping is read-only and never mutated; munmap only happens on drop.
unsafe impl Send for MappedFont {}
unsafe impl Sync for MappedFont {}

fn mmap_font(path: &PathBuf) -> Option<MappedFont> {
    use std::os::unix::io::AsRawFd;
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len() as usize;
    if len == 0 || len > isize::MAX as usize {
        return None;
    }
    // Reserve a contiguous virtual range, then map the file one page at a
    // time into it. A single large mapping lets the kernel's large-folio
    // fault-around map 64 KB-2 MB per touched byte, so a 20 MB CJK/Nerd font
    // quickly grew to 8+ MB RSS just from drawing a short title. Alternating
    // MADV_DONTFORK keeps adjacent page VMAs from merging back into a large
    // fault-around region; only the 4 KB pages actually read by the font
    // parser become resident.
    let base = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        return None;
    }
    let chunk = 4096usize;
    let mut off = 0usize;
    let mut idx = 0usize;
    while off < len {
        let l = chunk.min(len - off);
        let p = unsafe {
            libc::mmap(
                (base as *mut u8).add(off) as *mut libc::c_void,
                l,
                libc::PROT_READ,
                libc::MAP_PRIVATE | libc::MAP_FIXED,
                file.as_raw_fd(),
                off as libc::off_t,
            )
        };
        if p == libc::MAP_FAILED {
            unsafe {
                libc::munmap(base, len);
            }
            return None;
        }
        unsafe {
            libc::madvise(p, l, libc::MADV_RANDOM);
            if idx % 2 == 0 {
                libc::madvise(p, l, libc::MADV_DONTFORK);
            }
        }
        off += l;
        idx += 1;
    }
    Some(MappedFont { ptr: base as *const u8, len })
}

fn load_font(path: &PathBuf) -> Option<Font> {
    let dbg = std::env::var_os("HALO_DEBUG").is_some();
    if dbg { eprintln!("halo: mapping font {}", path.display()); }
    let font = if let Some(data) = mmap_font(path) {
        if dbg { eprintln!("halo: parsed font {} ({} bytes mapped)", path.display(), data.len()); }
        Font::from_bytes(data, FontSettings::default()).ok()
    } else {
        // Fallback for files that cannot be mmapped: read into an owned
        // buffer (Font::from_bytes takes ownership without copying).
        let data = std::fs::read(path).ok()?;
        Font::from_bytes(data, FontSettings::default()).ok()
    };
    if dbg { eprintln!("halo: parsed font {} ok={}", path.display(), font.is_some()); }
    font
}

fn default_regular(family: &str) -> Option<PathBuf> {
    if family == "Maple Mono NL NF CN" {
        let p = PathBuf::from("/usr/share/fonts/MapleMonoNL-NF-CN-unhinted/MapleMonoNL-NF-CN-Regular.ttf");
        if p.exists() {
            return Some(p);
        }
    }
    fc_match(family)
        .or_else(|| fc_match("monospace"))
        .or_else(|| fc_match("sans"))
}

fn default_bold(family: &str) -> Option<PathBuf> {
    if family == "Maple Mono NL NF CN" {
        let p = PathBuf::from("/usr/share/fonts/MapleMonoNL-NF-CN-unhinted/MapleMonoNL-NF-CN-Bold.ttf");
        if p.exists() {
            return Some(p);
        }
    }
    fc_match(&format!("{family}:weight=bold"))
        .or_else(|| fc_match("monospace:weight=bold"))
        .or_else(|| default_regular(family))
}

impl FontSet {
    pub fn load(general: &General) -> Self {
        let regular_path = if !general.font_regular.is_empty() {
            Some(PathBuf::from(&general.font_regular))
        } else {
            default_regular(&general.font_family)
        };
        let bold_path = if !general.font_bold.is_empty() {
            Some(PathBuf::from(&general.font_bold))
        } else {
            default_bold(&general.font_family)
        };
        let regular_path = regular_path.unwrap_or_else(|| PathBuf::from("/usr/share/fonts/TTF/DejaVuSans.ttf"));
        let bold_path = bold_path.unwrap_or_else(|| regular_path.clone());
        let regular = load_font(&regular_path)
            .or_else(|| {
                default_regular(&general.font_family)
                    .as_ref()
                    .and_then(load_font)
            })
            .or_else(|| fc_match("monospace").as_ref().and_then(load_font))
            .or_else(|| {
                load_font(&PathBuf::from(
                    "/usr/share/fonts/TTF/DejaVuSans.ttf",
                ))
            })
            .unwrap_or_else(|| panic!("could not load any font ({})", regular_path.display()));
        let bold = load_font(&bold_path)
            .or_else(|| {
                default_bold(&general.font_family)
                    .as_ref()
                    .and_then(load_font)
            })
            .or_else(|| load_font(&regular_path))
            .unwrap_or_else(|| panic!("could not load bold font ({})", bold_path.display()));
        Self {
            regular,
            bold,
            cache: HashMap::new(),
            emoji: None,
            emoji_family: if general.font_emoji.trim().is_empty() {
                None
            } else {
                Some(general.font_emoji.clone())
            },
            emoji_cache: HashMap::new(),
            clip: None,
        }
    }

    fn font(&self, bold: bool) -> &Font {
        if bold {
            &self.bold
        } else {
            &self.regular
        }
    }

    fn ensure_emoji(&mut self) -> bool {
        if let Some(loaded) = &self.emoji {
            return loaded.is_some();
        }
        let path = PathBuf::from("/usr/share/fonts/noto/NotoColorEmoji.ttf");
        let family = self.emoji_family.as_deref().unwrap_or("Noto Color Emoji");
        let path = if family == "Noto Color Emoji" && path.exists() {
            Some(path)
        } else {
            fc_match(family)
        };
        let loaded = path
            .as_ref()
            .and_then(mmap_font)
            .map(|data| EmojiFont { data });
        let ok = loaded.is_some();
        self.emoji = Some(loaded);
        ok
    }

    fn emoji_glyph(&mut self, c: char, px: f32) -> Option<Arc<EmojiGlyph>> {
        let size = px.round().max(1.0) as u32;
        let key = (c, size);
        if let Some(cached) = self.emoji_cache.get(&key) {
            return cached.clone();
        }
        let glyph = self.render_emoji_glyph(c, px, size);
        if self.emoji_cache.len() >= 512 {
            self.emoji_cache.clear();
        }
        self.emoji_cache.insert(key, glyph.clone());
        glyph
    }

    fn render_emoji_glyph(&mut self, c: char, px: f32, _size: u32) -> Option<Arc<EmojiGlyph>> {
        let _ = px;
        if !self.ensure_emoji() {
            return None;
        }
        let font = self.emoji.as_ref()?.as_ref()?;
        let face = ttf_parser::Face::parse(&font.data, 0).ok()?;
        let glyph_id = face.glyph_index(c)?;
        let image = face.glyph_raster_image(glyph_id, u16::MAX)?;
        if image.format != ttf_parser::RasterImageFormat::PNG {
            return None;
        }
        let decoded = image::load_from_memory(image.data).ok()?.to_rgba8();
        let (w, h) = decoded.dimensions();
        if w == 0 || h == 0 {
            return None;
        }
        let scale = (px / w.max(h) as f32).max(0.01);
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        let resized = image::imageops::resize(
            &decoded,
            nw,
            nh,
            image::imageops::FilterType::Triangle,
        );
        Some(Arc::new(EmojiGlyph {
            w: nw,
            h: nh,
            data: resized.into_raw(),
        }))
    }

    /// Release the lazily mapped colour emoji font and its raster cache.
    pub fn release_emoji(&mut self) {
        self.emoji_cache.clear();
        self.emoji = None;
    }

    /// Draw an emoji glyph (or sequence of emoji) from the colour emoji font.
    pub fn draw_emoji_center(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        cx: f32,
        cy: f32,
        px: f32,
        color: Rgba,
        alpha: f32,
    ) {
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha <= 0.001 {
            return;
        }
        let chars: Vec<char> = text
            .chars()
            .filter(|c| *c != '\u{fe0f}' && *c != '\u{200d}' && *c != '\u{fe0e}')
            .collect();
        if chars.is_empty() {
            return;
        }
        let advance = px;
        let total = advance * chars.len() as f32;
        let mut pen = cx - total / 2.0;
        let clip = self.clip;
        let mut drew = false;
        for &c in &chars {
            if let Some(glyph) = self.emoji_glyph(c, px) {
                let x = pen + (advance - glyph.w as f32) / 2.0;
                let y = cy - glyph.h as f32 / 2.0;
                blend_rgba(
                    pixmap,
                    &glyph.data,
                    glyph.w,
                    glyph.h,
                    x,
                    y,
                    clip,
                    alpha,
                );
                drew = true;
            }
            pen += advance;
        }
        if !drew {
            self.draw_text_center(pixmap, text, cx, cy, px, color.scale_alpha(alpha), true);
        }
    }

    pub fn ascent(&self, px: f32, bold: bool) -> f32 {
        self.font(bold)
            .horizontal_line_metrics(px)
            .map(|m| m.ascent)
            .unwrap_or(px * 0.8)
    }

    pub fn line_height(&self, px: f32, bold: bool) -> f32 {
        self.font(bold)
            .horizontal_line_metrics(px)
            .map(|m| m.new_line_size)
            .unwrap_or(px * 1.25)
    }

    pub fn measure(&self, text: &str, px: f32, bold: bool) -> f32 {
        let font = self.font(bold);
        text.chars()
            .map(|c| font.advance_width(c, px))
            .sum()
    }

    fn glyph_cache(&mut self, c: char, px: f32, bold: bool, qx: u8, qy: u8) -> Arc<Glyph> {
        let key = (c, (px * 10.0) as u32, bold, qx, qy);
        if let Some(g) = self.cache.get(&key) {
            return g.clone();
        }
        let glyph = if qx == 0 && qy == 0 {
            let (metrics, bitmap) = self.font(bold).rasterize(c, px);
            let width = metrics.width;
            let height = metrics.height;
            Arc::new(Glyph {
                metrics,
                bitmap: Arc::new(bitmap),
                width,
                height,
            })
        } else {
            let base = self.glyph_cache(c, px, bold, 0, 0);
            subpixel_glyph(&base, qx, qy)
        };
        // Keep the phase-expanded glyph cache bounded like the emoji cache.
        if self.cache.len() >= 4096 {
            self.cache.retain(|k, _| k.3 == 0 && k.4 == 0);
        }
        self.cache.insert(key, glyph.clone());
        glyph
    }

    pub fn draw_text(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        x: f32,
        top: f32,
        px: f32,
        color: Rgba,
        bold: bool,
    ) {
        let ascent = self.ascent(px, bold);
        self.draw_text_baseline(pixmap, text, x, top + ascent, px, color, bold);
    }

    pub fn draw_text_baseline(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        x: f32,
        baseline: f32,
        px: f32,
        color: Rgba,
        bold: bool,
    ) {
        let mut pen = x;
        for c in text.chars() {
            if c == '\n' {
                continue;
            }
            let raw = self.glyph_cache(c, px, bold, 0, 0);
            let gx = pen + raw.metrics.xmin as f32;
            let gy = baseline - (raw.metrics.ymin + raw.metrics.height as i32) as f32;
            let (gxi, qx) = quantize_subpixel(gx);
            let (gyi, qy) = quantize_subpixel(gy);
            let glyph = if qx == 0 && qy == 0 {
                raw.clone()
            } else {
                self.glyph_cache(c, px, bold, qx, qy)
            };
            blend_mask(
                pixmap,
                &glyph.bitmap,
                glyph.width,
                glyph.height,
                gxi as f32,
                gyi as f32,
                color,
                i32::MAX,
                self.clip,
            );
            pen += raw.metrics.advance_width;
        }
    }

    /// Draw an icon glyph centred on its actual ink bounds rather than the
    /// font's line box. Nerd Font symbols have very different ascenders and
    /// descenders, so line-box centring made buttons look off-centre.
    pub fn draw_glyph_center(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        cx: f32,
        cy: f32,
        px: f32,
        color: Rgba,
        bold: bool,
    ) -> bool {
        let chars: Vec<char> = text.chars().filter(|c| !c.is_control()).collect();
        if chars.is_empty() {
            return false;
        }
        let mut glyphs = Vec::with_capacity(chars.len());
        let mut pen = 0.0f32;
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for c in chars {
            let glyph = self.glyph_cache(c, px, bold, 0, 0);
            let m = &glyph.metrics;
            if m.width > 0 && m.height > 0 {
                let left = pen + m.xmin as f32;
                let right = left + m.width as f32;
                let top = -(m.ymin + m.height as i32) as f32;
                let bottom = -m.ymin as f32;
                min_x = min_x.min(left);
                max_x = max_x.max(right);
                min_y = min_y.min(top);
                max_y = max_y.max(bottom);
            }
            pen += m.advance_width;
            glyphs.push((pen, c, glyph));
        }
        if !min_x.is_finite() || max_x <= min_x || max_y <= min_y {
            return false;
        }
        let dx = cx - (min_x + max_x) / 2.0;
        let baseline = cy - (min_y + max_y) / 2.0;
        let clip = self.clip;
        let mut drawn = false;
        let mut pen = 0.0f32;
        for (advance, c, glyph) in glyphs {
            let m = &glyph.metrics;
            if m.width > 0 && m.height > 0 {
                let x = dx + pen + m.xmin as f32;
                let y = baseline - (m.ymin + m.height as i32) as f32;
                let (xi, qx) = quantize_subpixel(x);
                let (yi, qy) = quantize_subpixel(y);
                let g = if qx == 0 && qy == 0 {
                    glyph.clone()
                } else {
                    self.glyph_cache(c, px, bold, qx, qy)
                };
                blend_mask(
                    pixmap,
                    &g.bitmap,
                    g.width,
                    g.height,
                    xi as f32,
                    yi as f32,
                    color,
                    i32::MAX,
                    clip,
                );
                drawn = true;
            }
            pen = advance;
        }
        drawn
    }

    pub fn draw_text_center(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        cx: f32,
        cy: f32,
        px: f32,
        color: Rgba,
        bold: bool,
    ) {
        let w = self.measure(text, px, bold);
        let h = self.line_height(px, bold);
        self.draw_text(pixmap, text, cx - w / 2.0, cy - h / 2.0, px, color, bold);
    }

    pub fn draw_text_right(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        right: f32,
        top: f32,
        px: f32,
        color: Rgba,
        bold: bool,
    ) {
        let w = self.measure(text, px, bold);
        self.draw_text(pixmap, text, right - w, top, px, color, bold);
    }

    pub fn ellipsize(&self, text: &str, max_width: f32, px: f32, bold: bool) -> String {
        if self.measure(text, px, bold) <= max_width {
            return text.to_string();
        }
        let dots = "…";
        let dots_w = self.measure(dots, px, bold);
        let mut out = String::new();
        let mut width = 0.0;
        for c in text.chars() {
            let w = self.font(bold).advance_width(c, px);
            if width + w + dots_w > max_width {
                break;
            }
            out.push(c);
            width += w;
        }
        out.push('…');
        out
    }

    pub fn wrap(&self, text: &str, max_width: f32, px: f32, bold: bool, max_lines: usize) -> Vec<String> {
        if text.is_empty() || max_lines == 0 {
            return Vec::new();
        }
        let mut out: Vec<String> = Vec::new();
        let mut truncated = false;
        'paragraphs: for paragraph in text.lines() {
            let words: Vec<&str> = paragraph.split_whitespace().collect();
            if words.is_empty() {
                continue;
            }
            if out.len() >= max_lines {
                truncated = true;
                break;
            }
            let mut line = String::new();
            let mut i = 0;
            while i < words.len() {
                let word = words[i];
                if line.is_empty() {
                    if self.measure(word, px, bold) <= max_width {
                        line = word.to_string();
                        i += 1;
                    } else {
                        // A single word wider than the box: hard-break it.
                        out.push(self.ellipsize(word, max_width, px, bold));
                        i += 1;
                        if out.len() >= max_lines {
                            truncated = i < words.len();
                            break;
                        }
                    }
                } else {
                    let candidate = format!("{line} {word}");
                    if self.measure(&candidate, px, bold) <= max_width {
                        line = candidate;
                        i += 1;
                    } else {
                        out.push(std::mem::take(&mut line));
                        if out.len() >= max_lines {
                            truncated = true;
                            break;
                        }
                    }
                }
            }
            if truncated {
                break 'paragraphs;
            }
            if !line.is_empty() {
                if out.len() >= max_lines {
                    truncated = true;
                    break 'paragraphs;
                }
                out.push(line);
            }
            if out.len() >= max_lines {
                // Only call it truncated if another non-empty paragraph follows;
                // the next iteration checks that before dropping content.
                continue;
            }
        }
        if truncated {
            if let Some(last) = out.last_mut() {
                if !last.ends_with('…') {
                    last.push('…');
                }
                *last = self.ellipsize(last, max_width, px, bold);
            }
        }
        out.truncate(max_lines);
        out
    }

}

/// Quantize a fractional text origin to a quarter-pixel phase. Keeping the
/// phase in the glyph cache lets text slide smoothly during spring animation
/// instead of snapping each glyph by a whole pixel every frame.
fn quantize_subpixel(value: f32) -> (i32, u8) {
    let base = value.floor();
    let phase = ((value - base) * 4.0).round() as i32;
    if phase >= 4 {
        (base as i32 + 1, 0)
    } else if phase <= 0 {
        (base as i32, 0)
    } else {
        (base as i32, phase as u8)
    }
}

/// Produce a quarter-pixel-shifted copy of a glyph alpha mask using bilinear
/// coverage propagation. The unshifted glyph stays exact/crisp; shifted phases
/// only appear while text is moving between pixel positions.
fn subpixel_glyph(base: &Glyph, qx: u8, qy: u8) -> Arc<Glyph> {
    let sw = base.width as i32;
    let sh = base.height as i32;
    if sw <= 0 || sh <= 0 {
        return Arc::new(Glyph {
            metrics: base.metrics,
            bitmap: Arc::new(Vec::new()),
            width: 0,
            height: 0,
        });
    }
    let dw = base.width as i32 + i32::from(qx != 0);
    let dh = base.height as i32 + i32::from(qy != 0);
    let fx = qx as f32 / 4.0;
    let fy = qy as f32 / 4.0;
    let src = &base.bitmap;
    let sample = |x: i32, y: i32| -> f32 {
        if x < 0 || y < 0 || x >= sw || y >= sh {
            0.0
        } else {
            src[(y * sw + x) as usize] as f32
        }
    };
    let mut out = vec![0u8; (dw * dh) as usize];
    for dy in 0..dh {
        let sy = dy as f32 - fy;
        let y0 = sy.floor() as i32;
        let ty = sy - y0 as f32;
        for dx in 0..dw {
            let sx = dx as f32 - fx;
            let x0 = sx.floor() as i32;
            let tx = sx - x0 as f32;
            let top = sample(x0, y0) * (1.0 - tx) + sample(x0 + 1, y0) * tx;
            let bot = sample(x0, y0 + 1) * (1.0 - tx) + sample(x0 + 1, y0 + 1) * tx;
            let v = top * (1.0 - ty) + bot * ty;
            out[(dy * dw as i32 + dx) as usize] = v.round().clamp(0.0, 255.0) as u8;
        }
    }
    Arc::new(Glyph {
        metrics: base.metrics,
        bitmap: Arc::new(out),
        width: dw as usize,
        height: dh as usize,
    })
}

fn blend_rgba(
    pixmap: &mut PixmapMut<'_>,
    data: &[u8],
    width: u32,
    height: u32,
    x: f32,
    y: f32,
    clip: Clip,
    alpha: f32,
) {
    if width == 0 || height == 0 {
        return;
    }
    let px0 = x.round() as i32;
    let py0 = y.round() as i32;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let (cx0, cy0, cx1, cy1) = clip
        .map(|(cl, ct, cr, cb)| {
            (
                cl.floor() as i32,
                ct.floor() as i32,
                cr.ceil() as i32,
                cb.ceil() as i32,
            )
        })
        .unwrap_or((i32::MIN, i32::MIN, i32::MAX, i32::MAX));
    let x_lo = px0.max(0).max(cx0);
    let x_hi = (px0 + width as i32).min(pw).min(cx1);
    let y_lo = py0.max(0).max(cy0);
    let y_hi = (py0 + height as i32).min(ph).min(cy1);
    if x_hi <= x_lo || y_hi <= y_lo {
        return;
    }
    let stride = pw as usize * 4;
    let dst = pixmap.data_mut();
    for sy in (y_lo - py0) as u32..(y_hi - py0) as u32 {
        for sx in (x_lo - px0) as u32..(x_hi - px0) as u32 {
            let si = ((sy * width + sx) * 4) as usize;
            let a = ((data[si + 3] as u32 * (alpha * 255.0).round() as u32 + 127) / 255).min(255);
            if a == 0 {
                continue;
            }
            let dx = (px0 + sx as i32) as usize;
            let dy = (py0 + sy as i32) as usize;
            let di = dy * stride + dx * 4;
            let inv = 255 - a;
            let sr = data[si] as u32 * a;
            let sg = data[si + 1] as u32 * a;
            let sb = data[si + 2] as u32 * a;
            dst[di] = ((sr + dst[di] as u32 * inv + 127) / 255) as u8;
            dst[di + 1] = ((sg + dst[di + 1] as u32 * inv + 127) / 255) as u8;
            dst[di + 2] = ((sb + dst[di + 2] as u32 * inv + 127) / 255) as u8;
            dst[di + 3] = (a + (dst[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
        }
    }
}

fn blend_mask(
    pixmap: &mut PixmapMut<'_>,
    mask: &[u8],
    width: usize,
    height: usize,
    x: f32,
    y: f32,
    color: Rgba,
    limit_x: i32,
    clip: Clip,
) {
    if width == 0 || height == 0 || color.a == 0 {
        return;
    }
    let px0 = x.round() as i32;
    let py0 = y.round() as i32;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let (cx0, cy0, cx1, cy1) = clip
        .map(|(cl, ct, cr, cb)| {
            (
                cl.floor() as i32,
                ct.floor() as i32,
                cr.ceil() as i32,
                cb.ceil() as i32,
            )
        })
        .unwrap_or((i32::MIN, i32::MIN, i32::MAX, i32::MAX));
    let x_lo = px0.max(0).max(cx0);
    let x_hi = (px0 + width as i32).min(pw).min(cx1).min(limit_x);
    let y_lo = py0.max(0).max(cy0);
    let y_hi = (py0 + height as i32).min(ph).min(cy1);
    if x_hi <= x_lo || y_hi <= y_lo {
        return;
    }
    let ca = color.a as u32;
    let cr = color.r as u32;
    let cg = color.g as u32;
    let cb = color.b as u32;
    let data = pixmap.data_mut();
    let stride = pw as usize;
    for py in y_lo..y_hi {
        let src_row = (py - py0) as usize * width;
        let dst_row = py as usize * stride * 4;
        for px in x_lo..x_hi {
            let cov = mask[src_row + (px - px0) as usize] as u32;
            if cov == 0 {
                continue;
            }
            // Effective coverage 0..255; all channels use integer blending,
            // avoiding four float conversions per glyph pixel.
            let a8 = (cov * ca + 127) / 255;
            if a8 == 0 {
                continue;
            }
            let inv = 255 - a8;
            let di = dst_row + px as usize * 4;
            data[di] = ((cr * a8 + data[di] as u32 * inv + 127) / 255) as u8;
            data[di + 1] = ((cg * a8 + data[di + 1] as u32 * inv + 127) / 255) as u8;
            data[di + 2] = ((cb * a8 + data[di + 2] as u32 * inv + 127) / 255) as u8;
            data[di + 3] = ((a8 * 255 + data[di + 3] as u32 * inv + 127) / 255) as u8;
        }
    }
}
