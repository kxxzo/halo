use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tiny_skia::{FillRule, Mask, PathBuilder, Pixmap, PixmapMut, Transform};

use crate::theme::Rgba;

/// Upper bounds for any image decoded from disk, D-Bus, or the clipboard.
/// Decoding happens on the UI/D-Bus threads, so untrusted dimensions must not
/// be allowed to trigger multi-gigabyte allocations.
pub const MAX_IMAGE_DIM: u32 = 4096;
pub const MAX_IMAGE_PIXELS: u64 = 8_000_000;
pub const MAX_IMAGE_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SVG_FILE_BYTES: u64 = 8 * 1024 * 1024; // easily fits icons and stickers
const MAX_DECODE_ALLOC: u64 = 64 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 512;
const MAX_LOOKUP_ENTRIES: usize = 2048;

pub fn valid_dimensions(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_IMAGE_DIM
        && height <= MAX_IMAGE_DIM
        && (width as u64) * (height as u64) <= MAX_IMAGE_PIXELS
}

fn image_file_size(path: &Path, max_bytes: u64) -> Option<u64> {
    let meta = std::fs::metadata(path).ok()?;
    // Reject FIFOs, sockets and devices: opening them can block forever or
    // stream unbounded data instead of a finite image file.
    if !meta.file_type().is_file() {
        return None;
    }
    let len = meta.len();
    if len == 0 || len > max_bytes {
        return None;
    }
    Some(len)
}

fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    limits
}

/// Read image dimensions from a regular local file without decoding pixels.
pub fn file_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    image_file_size(path, MAX_IMAGE_FILE_BYTES)?;
    let mut reader = image::ImageReader::open(path).ok()?;
    reader.limits(decode_limits());
    let reader = reader.with_guessed_format().ok()?;
    let (width, height) = reader.into_dimensions().ok()?;
    valid_dimensions(width, height).then_some((width, height))
}

#[derive(Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// True when every pixel has alpha 255, enabling the faster opaque
    /// resampling/blitting paths used for photos, album art, and thumbnails.
    pub opaque: bool,
}

impl DecodedImage {
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Self {
        let opaque = data.chunks_exact(4).all(|px| px[3] == 255);
        Self {
            width,
            height,
            data,
            opaque,
        }
    }
}

impl std::fmt::Debug for DecodedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// Resolve a notification/tray image path: strip a `file://` scheme and
/// percent-decode escaped bytes so `file:///tmp/My%20Shot.png` loads.
pub fn decode_path_uri(raw: &str) -> String {
    let Some(rest) = raw.strip_prefix("file://") else {
        return raw.to_string();
    };
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct HeroKey {
    image: Arc<DecodedImage>,
    width: u32,
    height: u32,
    radius_bits: u32,
    dim_bits: u32,
}

impl HeroKey {
    fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.image, &other.image)
            && self.width == other.width
            && self.height == other.height
            && self.radius_bits == other.radius_bits
            && self.dim_bits == other.dim_bits
    }
}

struct HeroSprite {
    key: HeroKey,
    pixmap: Pixmap,
}

struct CardKey {
    image: Arc<DecodedImage>,
    width: u32,
    height: u32,
    radius_bits: u32,
}

impl CardKey {
    fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.image, &other.image)
            && self.width == other.width
            && self.height == other.height
            && self.radius_bits == other.radius_bits
    }
}

struct CardSprite {
    key: CardKey,
    pixmap: Pixmap,
    last_use: u64,
}

const MAX_CARD_SPRITES: usize = 6;

pub struct ImageStore {
    index: HashMap<String, PathBuf>,
    lookup: HashMap<String, Option<PathBuf>>,
    /// target size -> image name -> decoded image (or a negative cache entry)
    cache: HashMap<u32, HashMap<String, Option<Arc<DecodedImage>>>>,
    cache_len: usize,
    indexed: bool,
    /// Last album-art sprite rendered at its exact displayed size, rounded
    /// corners and paused-state dim included. The media panel redraws the
    /// artwork every frame while its progress/controls animate; reusing the
    /// sprite turns that into a plain premultiplied blit instead of building a
    /// rounded mask and bilinear-resampling the source each frame.
    hero_sprite: Option<HeroSprite>,
    /// Geometry seen on the previous frame. While the hero is actively morphing
    /// every frame differs, so draw directly instead of paying for a sprite
    /// cache miss plus blit; only bake a sprite once the geometry repeats.
    hero_pending: Option<HeroKey>,
    /// Scaled + rounded wallpaper card rasters keyed by image identity and
    /// display size. Card geometry is constant while the carousel reveals and
    /// slides, so reusing these turns the expensive per-frame bilinear resample
    /// into a clipped blit without affecting the on-demand palette extraction.
    card_sprites: Vec<CardSprite>,
    card_tick: u64,
}

impl ImageStore {
    pub fn new() -> Self {
        Self {
            index: HashMap::new(),
            lookup: HashMap::new(),
            cache: HashMap::new(),
            cache_len: 0,
            indexed: false,
            hero_sprite: None,
            hero_pending: None,
            card_sprites: Vec::new(),
            card_tick: 0,
        }
    }

    fn ensure_index(&mut self) {
        if self.indexed {
            return;
        }
        self.indexed = true;
        self.index = build_index();
    }

    /// Install the icon index built off the UI thread at startup. Ignored if
    /// the synchronous fallback already built one.
    pub fn install_index(&mut self, index: HashMap<String, PathBuf>) {
        if self.indexed {
            return;
        }
        self.index = index;
        self.indexed = true;
    }

    pub fn is_indexed(&self) -> bool {
        self.indexed
    }

    pub fn resolve(&mut self, name: &str) -> Option<PathBuf> {
        if name.is_empty() {
            return None;
        }
        if let Some(cached) = self.lookup.get(name) {
            return cached.clone();
        }
        let decoded_uri = decode_path_uri(name);
        let cleaned = decoded_uri.as_str();
        let direct = PathBuf::from(cleaned);
        let result = if direct.is_absolute() && direct.exists() {
            Some(direct)
        } else {
            self.ensure_index();
            // Desktop entries commonly use reverse-DNS icon names
            // (`com.obsproject.Studio`). `Path::file_stem()` would treat the
            // last dot-separated segment as an extension and miss them, so
            // only strip known image extensions.
            let name = Path::new(cleaned)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(cleaned);
            let path = Path::new(name);
            let stem = match path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .as_deref()
            {
                Some("png") | Some("svg") | Some("webp") | Some("jpg") | Some("jpeg")
                | Some("bmp") | Some("ico") | Some("gif") | Some("tif") | Some("tiff") => {
                    path.file_stem().and_then(|s| s.to_str()).unwrap_or(name)
                }
                _ => name,
            };
            self.index.get(stem).cloned().or_else(|| {
                let fallback = self.index.get("application-x-executable").cloned();
                fallback
            })
        };
        if self.lookup.len() >= MAX_LOOKUP_ENTRIES {
            self.lookup.clear();
        }
        self.lookup.insert(name.to_string(), result.clone());
        result
    }

    fn cache_get(&self, name: &str, target: u32) -> Option<&Option<Arc<DecodedImage>>> {
        self.cache
            .get(&target.max(1))
            .and_then(|by_name| by_name.get(name))
    }

    fn cache_put(&mut self, key: String, target: u32, value: Option<Arc<DecodedImage>>) {
        if self.cache_len >= MAX_CACHE_ENTRIES {
            self.cache.clear();
            self.cache_len = 0;
            self.card_sprites.clear();
        }
        let by_name = self.cache.entry(target.max(1)).or_default();
        if by_name.insert(key, value).is_none() {
            self.cache_len += 1;
        }
    }

    /// Only return an already cached image; never decode on the UI thread.
    pub fn cached_image(&self, name: &str, target: u32) -> Option<Arc<DecodedImage>> {
        self.cache_get(name, target).and_then(|entry| entry.clone())
    }

    pub fn has_cached(&self, name: &str, target: u32) -> bool {
        self.cached_image(name, target).is_some()
    }

    /// Whether this key already has a positive or negative cache entry.
    pub fn is_known(&self, name: &str, target: u32) -> bool {
        self.cache_get(name, target).is_some()
    }

    /// Store an image decoded off the UI thread under the same key `image()`
    /// uses, so later lookups are cache hits.
    pub fn insert_cached(&mut self, name: &str, target: u32, image: Option<Arc<DecodedImage>>) {
        self.cache_put(name.to_string(), target, image);
    }

    pub fn insert_thumbnail(&mut self, name: &str, target: u32, image: Arc<DecodedImage>) {
        self.insert_cached(name, target, Some(image));
    }

    pub fn image(&mut self, name: &str, target: u32) -> Option<Arc<DecodedImage>> {
        if name.is_empty() {
            return None;
        }
        if let Some(cached) = self.cache_get(name, target) {
            return cached.clone();
        }
        let path = self.resolve(name);
        let decoded = path.and_then(|p| load_image(&p, target));
        let decoded = decoded.map(Arc::new);
        let large = decoded
            .as_ref()
            .is_some_and(|img| img.data.len() >= 256 * 1024);
        self.cache_put(name.to_string(), target, decoded.clone());
        // Large decodes (especially JPEG album art) temporarily allocate
        // several full-resolution buffers; hand the freed pages straight back
        // to the OS. Tiny icons are not worth a global malloc trim.
        if large {
            unsafe { libc::malloc_trim(0); }
        }
        decoded
    }

    /// Drop cached decodes of an absolute path above `keep_target` (used for
    /// media art, where the 40 px thumbnail only needs a small decode and the
    /// full-size art is only needed while the panel/morph is open).
    pub fn drop_path_above(&mut self, path: &str, keep_target: u32) {
        if path.is_empty() {
            return;
        }
        let before = self.cache_len;
        self.cache.retain(|target, by_name| {
            if *target > keep_target {
                by_name.remove(path);
            }
            !by_name.is_empty()
        });
        self.cache_len = self.cache.values().map(|m| m.len()).sum();
        if self.cache_len != before {
            self.hero_sprite = None;
            self.hero_pending = None;
            unsafe { libc::malloc_trim(0); }
        }
    }

    /// Draw album-art style cover images through a one-entry sprite cache.
    /// The artwork size changes during the hero morph, so only the most recent
    /// rasterisation is kept; once the panel settles every frame becomes a
    /// clipped blit. Falls back to the direct path for degenerate rectangles.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_cover_dim_cached(
        &mut self,
        dst: &mut PixmapMut,
        img: &Arc<DecodedImage>,
        rect: (f32, f32, f32, f32),
        radius: f32,
        alpha: f32,
        clip: Clip,
        dim: f32,
    ) {
        let (dx, dy, dw, dh) = rect;
        let dim = dim.clamp(0.0, 1.0);
        if dw <= 0.0 || dh <= 0.0 || alpha <= 0.0 || img.width == 0 || img.height == 0 {
            return;
        }
        let iw = dw.round().max(1.0) as u32;
        let ih = dh.round().max(1.0) as u32;
        if !valid_dimensions(iw, ih) {
            draw_image_cover_dim(dst, img, rect, radius, alpha, clip, dim);
            return;
        }
        let key = HeroKey {
            image: img.clone(),
            width: iw,
            height: ih,
            radius_bits: radius.to_bits(),
            dim_bits: dim.to_bits(),
        };
        let hit = self
            .hero_sprite
            .as_ref()
            .is_some_and(|s| s.key.matches(&key));
        if !hit {
            let repeated = self
                .hero_pending
                .as_ref()
                .is_some_and(|k| k.matches(&key));
            if !repeated {
                // Still animating: paint straight into the surface and avoid
                // allocating a throwaway sprite for a geometry used once.
                self.hero_pending = Some(key);
                draw_image_mode(dst, img, rect, radius, alpha, clip, true, dim, None);
                return;
            }
            let Some(mut sprite) = Pixmap::new(iw, ih) else {
                return;
            };
            draw_image_mode(
                &mut sprite.as_mut(),
                img,
                (0.0, 0.0, iw as f32, ih as f32),
                radius,
                1.0,
                None,
                true,
                dim,
                None,
            );
            self.hero_sprite = Some(HeroSprite { key, pixmap: sprite });
            self.hero_pending = None;
        }
        let Some(sprite) = self.hero_sprite.as_ref() else {
            return;
        };
        blit_premultiplied(
            dst,
            sprite.pixmap.data(),
            iw,
            ih,
            dx.round() as i32,
            dy.round() as i32,
            alpha,
            clip,
        );
    }

    /// Draw a wallpaper card through the scaled-sprite cache, applying the
    /// reveal alpha, viewport clip and optional rounded viewport mask at blit
    /// time. The palette itself is still extracted from the source image on
    /// demand by the caller.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_cover_rounded_cached(
        &mut self,
        dst: &mut PixmapMut,
        img: &Arc<DecodedImage>,
        rect: (f32, f32, f32, f32),
        radius: f32,
        alpha: f32,
        clip: Clip,
        round_clip: Option<(f32, f32, f32, f32, f32)>,
    ) {
        let (dx, dy, dw, dh) = rect;
        if dw <= 0.0
            || dh <= 0.0
            || alpha <= 0.0
            || img.width == 0
            || img.height == 0
        {
            return;
        }
        let iw = dw.round().max(1.0) as u32;
        let ih = dh.round().max(1.0) as u32;
        if !valid_dimensions(iw, ih) || img.width > 16384 || img.height > 16384 {
            draw_image_mode(
                dst,
                img,
                rect,
                radius,
                alpha,
                clip,
                true,
                0.0,
                round_clip,
            );
            return;
        }
        let key = CardKey {
            image: img.clone(),
            width: iw,
            height: ih,
            radius_bits: radius.to_bits(),
        };
        self.card_tick = self.card_tick.wrapping_add(1);
        let tick = self.card_tick;
        if let Some(sprite) = self.card_sprites.iter_mut().find(|s| s.key.matches(&key)) {
            sprite.last_use = tick;
            blit_premultiplied_rounded(
                dst,
                sprite.pixmap.data(),
                iw,
                ih,
                dx.round() as i32,
                dy.round() as i32,
                alpha,
                clip,
                round_clip,
            );
            return;
        }
        let Some(mut sprite) = Pixmap::new(iw, ih) else {
            draw_image_mode(
                dst,
                img,
                rect,
                radius,
                alpha,
                clip,
                true,
                0.0,
                round_clip,
            );
            return;
        };
        draw_image_mode(
            &mut sprite.as_mut(),
            img,
            (0.0, 0.0, iw as f32, ih as f32),
            radius,
            1.0,
            None,
            true,
            0.0,
            None,
        );
        if self.card_sprites.len() >= MAX_CARD_SPRITES {
            if let Some((idx, _)) = self
                .card_sprites
                .iter()
                .enumerate()
                .min_by_key(|(_, s)| s.last_use)
            {
                self.card_sprites.swap_remove(idx);
            }
        }
        blit_premultiplied_rounded(
            dst,
            sprite.data(),
            iw,
            ih,
            dx.round() as i32,
            dy.round() as i32,
            alpha,
            clip,
            round_clip,
        );
        self.card_sprites.push(CardSprite {
            key,
            pixmap: sprite,
            last_use: tick,
        });
    }

    /// A tray pixmap arrives as ARGB32 (network byte order, premultiplied or
    /// straight depending on the sender). Convert it to straight RGBA.
    pub fn from_argb32(width: i32, height: i32, data: &[u8]) -> Option<DecodedImage> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let (width, height) = (width as u32, height as u32);
        if !valid_dimensions(width, height) {
            return None;
        }
        let needed = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if data.len() < needed {
            return None;
        }
        let mut out = Vec::with_capacity(needed);
        for px in data[..needed].chunks_exact(4) {
            let a = px[0];
            let r = px[1];
            let g = px[2];
            let b = px[3];
            if a > 0 && a < 255 {
                out.push(((r as u16 * 255 / a as u16).min(255)) as u8);
                out.push(((g as u16 * 255 / a as u16).min(255)) as u8);
                out.push(((b as u16 * 255 / a as u16).min(255)) as u8);
            } else {
                out.push(r);
                out.push(g);
                out.push(b);
            }
            out.push(a);
        }
        Some(DecodedImage::new(width, height, out))
    }
}

/// Build the icon-name -> best-file index. Called off the UI thread at
/// startup so opening the launcher does not stall on walking /usr/share/icons.
pub fn build_index() -> HashMap<String, PathBuf> {
    let mut index = HashMap::new();
    let mut roots: Vec<PathBuf> = vec![
        PathBuf::from("/usr/share/icons"),
        PathBuf::from("/usr/local/share/icons"),
        PathBuf::from("/usr/share/pixmaps"),
        PathBuf::from("/var/lib/flatpak/exports/share/icons"),
        PathBuf::from("/var/lib/snapd/desktop/icons"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.join(".local/share/icons"));
        roots.push(home.join(".icons"));
        roots.push(home.join(".local/share/flatpak/exports/share/icons"));
    }
    for root in roots {
        walk_icon_dir(&root, 0, &mut index);
    }
    index
}

fn walk_icon_dir(dir: &Path, depth: usize, index: &mut HashMap<String, PathBuf>) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            walk_icon_dir(&path, depth + 1, index);
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if !matches!(ext.as_deref(), Some("png") | Some("svg") | Some("webp")) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.contains("symbolic") {
            continue;
        }
        let score = icon_score(&path);
        match index.get(stem) {
            Some(existing) if icon_score(existing) >= score => {}
            _ => {
                index.insert(stem.to_string(), path);
            }
        }
    }
}

fn icon_score(path: &Path) -> i32 {
    let p = path.to_string_lossy();
    let mut score = 0;
    if p.contains("/apps/") {
        score += 30;
    }
    if p.contains("scalable") {
        score += 25;
    }
    for size in ["512x512", "256x256", "128x128", "96x96", "64x64", "48x48", "32x32", "24x24", "22x22", "16x16"] {
        if p.contains(size) {
            let n: i32 = size.split('x').next().unwrap().parse().unwrap_or(0);
            score += n / 4;
            break;
        }
    }
    if p.ends_with(".svg") {
        score += 5;
    }
    if p.contains("hicolor") {
        score += 4;
    }
    if p.contains("Adwaita") {
        score += 2;
    }
    score
}

pub(crate) fn load_image(path: &Path, target: u32) -> Option<DecodedImage> {
    let target = target.clamp(1, 2048);
    image_file_size(path, MAX_IMAGE_FILE_BYTES)?;
    if path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("svg")).unwrap_or(false) {
        return load_svg(path, target);
    }
    // Guess the format from magic bytes: MPD/rmpc often writes JPEG bytes to
    // an extensionless path (or a `.png` name), and attachment/tray files can
    // be extensionless too.
    let mut reader = image::ImageReader::open(path).ok()?;
    reader.limits(decode_limits());
    let img = reader
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    if !valid_dimensions(w, h) {
        return None;
    }
    let scale = (target as f32 / w.max(h) as f32).min(2.0);
    if scale < 0.999 {
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        let resized = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
        return Some(DecodedImage::new(nw, nh, resized.into_raw()));
    }
    Some(DecodedImage::new(w, h, rgba.into_raw()))
}

fn load_svg(path: &Path, target: u32) -> Option<DecodedImage> {
    image_file_size(path, MAX_SVG_FILE_BYTES)?;
    let data = std::fs::read(path).ok()?;
    let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default(), &resvg::usvg::Resolvers::default()).ok()?;
    let size = tree.size();
    let max_side = size.width().max(size.height());
    if !size.width().is_finite()
        || !size.height().is_finite()
        || size.width() < 0.0
        || size.height() < 0.0
        || !max_side.is_finite()
        || max_side <= 0.0
    {
        return None;
    }
    let scale = target as f32 / max_side;
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let w = (size.width() * scale).round().max(1.0) as u32;
    let h = (size.height() * scale).round().max(1.0) as u32;
    if !valid_dimensions(w, h) {
        return None;
    }
    let mut pixmap = Pixmap::new(w, h)?;
    resvg::render(
        &tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for px in pixmap.data().chunks_exact(4) {
        let a = px[3];
        if a == 0 {
            data.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            data.push(((px[0] as u16 * 255 / a as u16).min(255)) as u8);
            data.push(((px[1] as u16 * 255 / a as u16).min(255)) as u8);
            data.push(((px[2] as u16 * 255 / a as u16).min(255)) as u8);
            data.push(a);
        }
    }
    Some(DecodedImage::new(w, h, data))
}

fn push_rounded_contour(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    // Circular corners need cubic Beziers with the magic kappa constant. A
    // quadratic corner (control point in the square's corner) is noticeably
    // squarer, which makes 8px dots look like rounded boxes.
    let k = r * 0.552_284_8;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    if r > 0.0 {
        pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    }
    pb.line_to(x + w, y + h - r);
    if r > 0.0 {
        pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    }
    pb.line_to(x + r, y + h);
    if r > 0.0 {
        pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    }
    pb.line_to(x, y + r);
    if r > 0.0 {
        pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    }
    pb.close();
}

pub fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    push_rounded_contour(&mut pb, x, y, w, h, r);
    pb.finish()
}

/// Draw an inset rounded-rectangle outline (a ring) clipped to `clip`.
#[allow(clippy::too_many_arguments)]
pub fn stroke_rounded_clipped(
    pixmap: &mut PixmapMut,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    thickness: f32,
    color: Rgba,
    clip: Clip,
) {
    if !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || !r.is_finite()
        || !thickness.is_finite()
        || w <= 0.0
        || h <= 0.0
        || r < 0.0
        || thickness <= 0.0
        || color.a == 0
    {
        return;
    }
    let t = thickness.min(w / 2.0).min(h / 2.0);
    if t <= 0.0 {
        return;
    }
    let mut pb = PathBuilder::new();
    push_rounded_contour(&mut pb, x, y, w, h, r);
    push_rounded_contour(
        &mut pb,
        x + t,
        y + t,
        w - 2.0 * t,
        h - 2.0 * t,
        (r - t).max(0.0),
    );
    if let Some(path) = pb.finish() {
        fill_path_clipped(pixmap, &path, FillRule::EvenOdd, color, clip);
    }
}

pub fn fill_rounded(pixmap: &mut PixmapMut, x: f32, y: f32, w: f32, h: f32, r: f32, color: Rgba) {
    if !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || !r.is_finite()
        || w <= 0.0
        || h <= 0.0
        || color.a == 0
    {
        return;
    }
    let mut paint = tiny_skia::Paint::default();
    paint.set_color(color.to_color());
    paint.anti_alias = true;
    if r <= 0.0 {
        // Axis-aligned rectangles do not need path tessellation. Many
        // elements (tracks, separators, fade masks) have radius 0; drawing
        // them through the rect scan converter avoids a path + edge setup
        // on every animation frame.
        if let Some(rect) = tiny_skia::Rect::from_ltrb(x, y, x + w, y + h) {
            pixmap.fill_rect(rect, &paint, Transform::identity(), None);
        }
        return;
    }
    // Use the direct scanline fill for every rounded rectangle. It bulk-fills
    // the opaque interior and only antialiases the curved edge rows, avoiding
    // tiny-skia path allocation/rasterisation even for small palette dots.
    fill_rounded_scanline(pixmap, x, y, w, h, r, color);
}

#[inline(always)]
fn blend_rgba(data: &mut [u8], di: usize, r: u32, g: u32, b: u32, a8: u32) {
    if a8 == 0 {
        return;
    }
    let inv = 255 - a8;
    data[di] = ((r * a8 + data[di] as u32 * inv + 127) / 255) as u8;
    data[di + 1] = ((g * a8 + data[di + 1] as u32 * inv + 127) / 255) as u8;
    data[di + 2] = ((b * a8 + data[di + 2] as u32 * inv + 127) / 255) as u8;
    data[di + 3] = ((a8 * 255 + data[di + 3] as u32 * inv + 127) / 255) as u8;
}

#[inline(always)]
fn fill_row_full(
    data: &mut [u8],
    stride: usize,
    py: usize,
    px0: i32,
    px1: i32,
    r: u32,
    g: u32,
    b: u32,
    color_a: u32,
    cov: u32,
) {
    if px1 <= px0 {
        return;
    }
    let a8 = (cov * color_a + 127) / 255;
    if a8 == 0 {
        return;
    }
    let start = py * stride + px0 as usize * 4;
    let end = py * stride + px1 as usize * 4;
    let row = &mut data[start..end];
    let n = row.len() / 4;
    let ptr = row.as_mut_ptr() as *mut u32;
    if a8 == 255 {
        let px = (r | (g << 8) | (b << 16) | (255 << 24)).to_le();
        for i in 0..n {
            unsafe { std::ptr::write_unaligned(ptr.add(i), px) };
        }
        return;
    }
    let inv = 255 - a8;
    let pr = (r * a8 + 127) / 255;
    let pg = (g * a8 + 127) / 255;
    let pb = (b * a8 + 127) / 255;
    let src_px = (pr | (pg << 8) | (pb << 16) | (a8 << 24)).to_le();
    // Interior rows of the pill/cards sit on a freshly cleared (fully
    // transparent) buffer. Detect that once per row so the write is a plain
    // pattern fill instead of blending every pixel.
    let mut transparent = true;
    for i in 0..n {
        let v = unsafe { std::ptr::read_unaligned(ptr.add(i)) };
        if (v.to_le() >> 24) != 0 {
            transparent = false;
            break;
        }
    }
    if transparent {
        for i in 0..n {
            unsafe { std::ptr::write_unaligned(ptr.add(i), src_px) };
        }
        return;
    }
    for i in 0..n {
        let v = unsafe { std::ptr::read_unaligned(ptr.add(i)) }.to_le();
        let dr = v & 0xff;
        let dg = (v >> 8) & 0xff;
        let db = (v >> 16) & 0xff;
        let da = (v >> 24) & 0xff;
        let or = (r * a8 + dr * inv + 127) / 255;
        let og = (g * a8 + dg * inv + 127) / 255;
        let ob = (b * a8 + db * inv + 127) / 255;
        let oa = (a8 * 255 + da * inv + 127) / 255;
        let out = (or | (og << 8) | (ob << 16) | (oa << 24)).to_le();
        unsafe { std::ptr::write_unaligned(ptr.add(i), out) };
    }
}

fn fill_rounded_scanline(
    pixmap: &mut PixmapMut,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: Rgba,
) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    if pw <= 0 || ph <= 0 || color.a == 0 {
        return;
    }
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let (r32, g32, b32, ca) = (color.r as u32, color.g as u32, color.b as u32, color.a as u32);
    let row0 = (y.floor() as i32).max(0);
    let row1 = ((y + h).ceil() as i32).min(ph);
    if row1 <= row0 {
        return;
    }
    let stride = pw as usize * 4;
    let data = pixmap.data_mut();
    let top = y + r;
    let bot = y + h - r;
    const N: usize = 8;

    let span_at = |yy: f32| -> (f32, f32) {
        if yy < top {
            let dy = top - yy;
            let dx = r - (r * r - dy * dy).max(0.0).sqrt();
            (x + dx, x + w - dx)
        } else if yy > bot {
            let dy = yy - bot;
            let dx = r - (r * r - dy * dy).max(0.0).sqrt();
            (x + dx, x + w - dx)
        } else {
            (x, x + w)
        }
    };

    for py in row0..row1 {
        let fy = py as f32;
        // Rows fully inside the straight vertical part of the rounded rect
        // have a constant horizontal span and full vertical coverage.
        if fy >= top - 1e-4 && fy + 1.0 <= bot + 1e-4 {
            let x0 = x;
            let x1 = x + w;
            let p0 = (x0.floor() as i32).clamp(0, pw);
            let p1 = (x1.ceil() as i32).clamp(0, pw);
            if p1 <= p0 {
                continue;
            }
            let f0 = (x0.ceil() as i32).clamp(p0, p1);
            let f1 = (((x1 - 1.0).floor() as i32) + 1).clamp(f0, p1);
            // left partial
            if p0 < f0 {
                let px = p0;
                let cov = ((x1.min(px as f32 + 1.0) - x0.max(px as f32)).clamp(0.0, 1.0)
                    * 255.0)
                    .round() as u32;
                let a8 = (cov * ca + 127) / 255;
                blend_rgba(data, py as usize * stride + px as usize * 4, r32, g32, b32, a8);
            }
            fill_row_full(data, stride, py as usize, f0, f1, r32, g32, b32, ca, 255);
            if f1 < p1 {
                let px = f1;
                let cov = ((x1.min(px as f32 + 1.0) - x0.max(px as f32)).clamp(0.0, 1.0)
                    * 255.0)
                    .round() as u32;
                let a8 = (cov * ca + 127) / 255;
                blend_rgba(data, py as usize * stride + px as usize * 4, r32, g32, b32, a8);
            }
            continue;
        }

        // Edge/corner row: average N vertical sub-samples, accumulating exact
        // horizontal overlap only for the narrow curved boundary bands.
        let mut ls = [0.0f32; N];
        let mut rs = [0.0f32; N];
        let mut active = 0usize;
        let mut lmin = f32::INFINITY;
        let mut lmax = f32::NEG_INFINITY;
        let mut rmin = f32::INFINITY;
        let mut rmax = f32::NEG_INFINITY;
        for k in 0..N {
            let yy = fy + (k as f32 + 0.5) / N as f32;
            if yy < y || yy >= y + h {
                continue;
            }
            let (l, rr) = span_at(yy);
            if rr <= l {
                continue;
            }
            ls[active] = l;
            rs[active] = rr;
            active += 1;
            lmin = lmin.min(l);
            lmax = lmax.max(l);
            rmin = rmin.min(rr);
            rmax = rmax.max(rr);
        }
        if active == 0 {
            continue;
        }
        let row_base = py as usize * stride;
        let f0 = lmax.ceil() as i32;
        let f1 = ((rmin - 1.0).floor() as i32) + 1;
        let band_cov = |px: i32| -> u32 {
            let pxf = px as f32;
            let mut sum = 0.0f32;
            for i in 0..active {
                let ov = rs[i].min(pxf + 1.0) - ls[i].max(pxf);
                if ov > 0.0 {
                    sum += ov.min(1.0);
                }
            }
            ((sum / N as f32).clamp(0.0, 1.0) * 255.0).round() as u32
        };
        let blend_cov_px = |data: &mut [u8], px: i32, cov: u32| {
            if cov == 0 {
                return;
            }
            let a8 = (cov * ca + 127) / 255;
            blend_rgba(data, row_base + px as usize * 4, r32, g32, b32, a8);
        };

        let l_band0 = (lmin.floor() as i32).clamp(0, pw);
        let l_band1 = f0.clamp(0, pw);
        let r_band0 = f1.clamp(0, pw);
        let r_band1 = (rmax.ceil() as i32).clamp(0, pw);
        if f1 > f0 {
            for px in l_band0..l_band1 {
                let cov = band_cov(px);
                blend_cov_px(data, px, cov);
            }
            let m0 = f0.clamp(0, pw);
            let m1 = f1.clamp(0, pw);
            let full_cov = (active as u32 * 255 + (N as u32) / 2) / N as u32;
            fill_row_full(data, stride, py as usize, m0, m1, r32, g32, b32, ca, full_cov);
            for px in r_band0..r_band1 {
                let cov = band_cov(px);
                blend_cov_px(data, px, cov);
            }
        } else {
            // Narrow corner tip: no fully covered middle span.
            let b0 = (lmin.floor() as i32).clamp(0, pw);
            let b1 = (rmax.ceil() as i32).clamp(0, pw);
            for px in b0..b1 {
                let cov = band_cov(px);
                blend_cov_px(data, px, cov);
            }
        }
    }
}

fn fill_path(
    pixmap: &mut PixmapMut,
    path: &tiny_skia::Path,
    fill_rule: FillRule,
    color: Rgba,
) {
    let mut paint = tiny_skia::Paint::default();
    paint.set_color(color.to_color());
    paint.anti_alias = true;
    pixmap.fill_path(path, &paint, fill_rule, Transform::identity(), None);
}

/// Colour type used for clip rectangles: (left, top, right, bottom) in the
/// same coordinates as the pixmap being drawn into.
pub type Clip = Option<(f32, f32, f32, f32)>;

fn fill_path_clipped(
    pixmap: &mut PixmapMut,
    path: &tiny_skia::Path,
    fill_rule: FillRule,
    color: Rgba,
    clip: Clip,
) {
    let Some((cl, ct, cr, cb)) = clip else {
        fill_path(pixmap, path, fill_rule, color);
        return;
    };
    let pw = pixmap.width() as f32;
    let ph = pixmap.height() as f32;
    let ix0 = cl.floor().clamp(0.0, pw);
    let iy0 = ct.floor().clamp(0.0, ph);
    let ix1 = cr.ceil().clamp(0.0, pw);
    let iy1 = cb.ceil().clamp(0.0, ph);
    if ix1 <= ix0 || iy1 <= iy0 {
        return;
    }
    let mw = (ix1 - ix0) as u32;
    let mh = (iy1 - iy0) as u32;
    if mw == 0 || mh == 0 {
        return;
    }
    let Some(mut mask) = Mask::new(mw, mh) else {
        return;
    };
    mask.fill_path(
        path,
        fill_rule,
        true,
        Transform::from_translate(-ix0, -iy0),
    );
    // tiny_skia samples masks in absolute pixmap coordinates, so a clip-sized
    // mask cannot be passed to `fill_rect` at an offset. Blit the local mask
    // coverage ourselves; otherwise clipped rounded shapes at x/y != 0 vanish.
    let ix0 = ix0 as i32;
    let iy0 = iy0 as i32;
    let stride = pixmap.width() as usize * 4;
    let data = pixmap.data_mut();
    let coverage = mask.data();
    let (cr, cg, cb, ca) = (
        color.r as u32,
        color.g as u32,
        color.b as u32,
        color.a as u32,
    );
    for my in 0..mh as usize {
        let py = iy0 as usize + my;
        if py * stride >= data.len() {
            break;
        }
        for mx in 0..mw as usize {
            let cov = coverage[my * mw as usize + mx] as u32;
            if cov == 0 {
                continue;
            }
            let px = ix0 as usize + mx;
            let idx = py * stride + px * 4;
            if idx + 3 >= data.len() {
                continue;
            }
            let a8 = (cov * ca + 127) / 255;
            blend_rgba(data, idx, cr, cg, cb, a8);
        }
    }
}

/// `fill_rounded` with an optional clip rectangle. Shapes that already sit
/// inside the clip take the fast unmasked path.
pub fn fill_rounded_clipped(
    pixmap: &mut PixmapMut,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: Rgba,
    clip: Clip,
) {
    if w <= 0.0 || h <= 0.0 || color.a == 0 {
        return;
    }
    if let Some((cl, ct, cr, cb)) = clip {
        // A square-clipped rectangle is just a rectangle: intersect with the
        // viewport and take the direct fill_rect path instead of allocating a
        // clip mask (important for the full-width notification/volume masks).
        if r <= 0.0 {
            let x0 = x.max(cl);
            let y0 = y.max(ct);
            let x1 = (x + w).min(cr);
            let y1 = (y + h).min(cb);
            if x1 > x0 && y1 > y0 {
                fill_rounded(pixmap, x0, y0, x1 - x0, y1 - y0, 0.0, color);
            }
            return;
        }
        if x < cl || y < ct || x + w > cr || y + h > cb {
            if let Some(path) = rounded_rect_path(x, y, w, h, r) {
                fill_path_clipped(pixmap, &path, FillRule::Winding, color, clip);
            }
            return;
        }
    }
    fill_rounded(pixmap, x, y, w, h, r, color);
}

/// Draw an image into `rect` (x, y, w, h is the destination box). The image is
/// scaled to contain inside the box, then clipped to a rounded rectangle.
#[allow(clippy::too_many_arguments)]
pub fn draw_image(
    dst: &mut PixmapMut,
    img: &DecodedImage,
    rect: (f32, f32, f32, f32),
    radius: f32,
    alpha: f32,
    clip: Clip,
) {
    draw_image_mode(dst, img, rect, radius, alpha, clip, false, 0.0, None);
}

/// Draw an image with `PreserveAspectCrop` semantics (fill the whole rect and
/// crop the overflow). Used for album art so the 40 px thumbnail stays a true
/// circle instead of shrinking to the artwork's letterboxed height.
pub fn draw_image_cover(
    dst: &mut PixmapMut,
    img: &DecodedImage,
    rect: (f32, f32, f32, f32),
    radius: f32,
    alpha: f32,
    clip: Clip,
) {
    draw_image_mode(dst, img, rect, radius, alpha, clip, true, 0.0, None);
}

/// Album-art variant with an animated paused-state effect. `dim` runs from 0
/// (full colour) to 1 (fully grayscale and slightly darkened), matching QML's
/// MultiEffect saturation -1 / brightness -0.16 treatment.
pub fn draw_image_cover_dim(
    dst: &mut PixmapMut,
    img: &DecodedImage,
    rect: (f32, f32, f32, f32),
    radius: f32,
    alpha: f32,
    clip: Clip,
    dim: f32,
) {
    draw_image_mode(dst, img, rect, radius, alpha, clip, true, dim.clamp(0.0, 1.0), None);
}

/// Antialiased coverage (0..1) of a pixel centre inside a rounded rectangle.
#[inline(always)]
fn rounded_clip_coverage(px: f32, py: f32, clip: (f32, f32, f32, f32, f32)) -> f32 {
    let (x, y, w, h, r) = clip;
    if w <= 0.0 || h <= 0.0 {
        return 0.0;
    }
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    // Straight middle bands are fully inside; skip the SDF work there.
    if (px >= x + r && px <= x + w - r && py >= y && py <= y + h)
        || (py >= y + r && py <= y + h - r && px >= x && px <= x + w)
    {
        return 1.0;
    }
    let qx = (px - (x + w * 0.5)).abs() - (w * 0.5 - r);
    let qy = (py - (y + h * 0.5)).abs() - (h * 0.5 - r);
    let dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
    (0.5 - dist).clamp(0.0, 1.0)
}

/// Bilinear sample of four opaque RGBA source pixels, returning packed
/// little-endian RGBA. On x86-64 the four channels are interpolated in
/// parallel with 16-bit SSE2 lanes; the weighted sums stay below 65536.
#[inline(always)]
unsafe fn bilinear_packed(
    src: *const u8,
    i00: usize,
    i01: usize,
    i10: usize,
    i11: usize,
    fx: u32,
    ix: u32,
    fy: u32,
    iy: u32,
) -> u32 {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::*;
        let zero = _mm_setzero_si128();
        let load = |i: usize| -> __m128i {
            let px = std::ptr::read_unaligned(src.add(i) as *const i32);
            _mm_unpacklo_epi8(_mm_cvtsi32_si128(px), zero)
        };
        let w_ix = _mm_set1_epi16(ix as i16);
        let w_fx = _mm_set1_epi16(fx as i16);
        let w_iy = _mm_set1_epi16(iy as i16);
        let w_fy = _mm_set1_epi16(fy as i16);
        let round = _mm_set1_epi16(128);
        let top = _mm_add_epi16(
            _mm_add_epi16(
                _mm_mullo_epi16(load(i00), w_ix),
                _mm_mullo_epi16(load(i01), w_fx),
            ),
            round,
        );
        let bottom = _mm_add_epi16(
            _mm_add_epi16(
                _mm_mullo_epi16(load(i10), w_ix),
                _mm_mullo_epi16(load(i11), w_fx),
            ),
            round,
        );
        let top = _mm_srli_epi16(top, 8);
        let bottom = _mm_srli_epi16(bottom, 8);
        let mixed = _mm_add_epi16(
            _mm_add_epi16(
                _mm_mullo_epi16(top, w_iy),
                _mm_mullo_epi16(bottom, w_fy),
            ),
            round,
        );
        let mixed = _mm_srli_epi16(mixed, 8);
        let bytes = _mm_packus_epi16(mixed, mixed);
        return _mm_cvtsi128_si32(bytes) as u32;
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        unsafe fn lerp(a: usize, b: usize, wb: u32, wa: u32) -> u32 {
            (src.add(a) as u32 * wa + src.add(b) as u32 * wb + 128) >> 8
        }
        let mut out = 0u32;
        for c in 0..4 {
            let top = lerp(i00 + c, i01 + c, fx, ix);
            let bottom = lerp(i10 + c, i11 + c, fx, ix);
            let v = (top * iy + bottom * fy + 128) >> 8;
            out |= (v & 0xff) << (c * 8);
        }
        out
    }
}

/// Desaturate/darken a packed opaque pixel using fixed-point arithmetic.
#[inline(always)]
fn dim_packed(p: u32, dim_q8: u32, inv_q8: u32, dark_q8: u32) -> u32 {
    let r = p & 0xff;
    let g = (p >> 8) & 0xff;
    let b = (p >> 16) & 0xff;
    let gray = (r * 54 + g * 183 + b * 19 + 128) >> 8;
    let mix = |c: u32| -> u32 {
        let v = (gray * dim_q8 + c * inv_q8 + 128) >> 8;
        ((v * dark_q8 + 128) >> 8).min(255)
    };
    mix(r) | (mix(g) << 8) | (mix(b) << 16) | (255 << 24)
}

#[inline(always)]
fn store_packed_rgba(dst: *mut u8, packed: u32) {
    unsafe {
        std::ptr::write_unaligned(dst as *mut [u8; 4], packed.to_le_bytes());
    }
}

#[inline(always)]
fn unpack_rgb(p: u32) -> (u32, u32, u32) {
    (p & 0xff, (p >> 8) & 0xff, (p >> 16) & 0xff)
}

#[allow(clippy::too_many_arguments)]
fn draw_image_mode(
    dst: &mut PixmapMut,
    img: &DecodedImage,
    rect: (f32, f32, f32, f32),
    radius: f32,
    alpha: f32,
    clip: Clip,
    cover: bool,
    dim: f32,
    round_clip: Option<(f32, f32, f32, f32, f32)>,
) {
    let (dx, dy, dw, dh) = rect;
    if !dx.is_finite()
        || !dy.is_finite()
        || !dw.is_finite()
        || !dh.is_finite()
        || !radius.is_finite()
        || !alpha.is_finite()
        || !dim.is_finite()
        || dw <= 0.0
        || dh <= 0.0
        || alpha <= 0.0
        || img.width == 0
        || img.height == 0
    {
        return;
    }
    let (iw, ih, x0, y0, sx0, sy0, sw_view, sh_view) = if cover {
        let iw = dw.round().max(1.0) as u32;
        let ih = dh.round().max(1.0) as u32;
        let rect_ratio = iw as f32 / ih as f32;
        let src_ratio = img.width as f32 / img.height as f32;
        let (sx0, sy0, sw_view, sh_view) = if src_ratio > rect_ratio {
            let vis_w = img.height as f32 * rect_ratio;
            ((img.width as f32 - vis_w) / 2.0, 0.0, vis_w, img.height as f32)
        } else {
            let vis_h = img.width as f32 / rect_ratio;
            (0.0, (img.height as f32 - vis_h) / 2.0, img.width as f32, vis_h)
        };
        (
            iw,
            ih,
            dx.round() as i32,
            dy.round() as i32,
            sx0,
            sy0,
            sw_view,
            sh_view,
        )
    } else {
        let scale = (dw / img.width as f32).min(dh / img.height as f32);
        let w = (img.width as f32 * scale).max(1.0);
        let h = (img.height as f32 * scale).max(1.0);
        let x = dx + (dw - w) / 2.0;
        let y = dy + (dh - h) / 2.0;
        (
            w.round().max(1.0) as u32,
            h.round().max(1.0) as u32,
            x.round() as i32,
            y.round() as i32,
            0.0,
            0.0,
            img.width as f32,
            img.height as f32,
        )
    };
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

    // Fast path: icons are decoded at their exact display size and have no
    // rounded mask. Blit them directly instead of allocating a Mask, running
    // a path fill and bilinear-sampling every pixel on every frame.
    if !cover && radius <= 0.0 && dim <= 0.0 && iw == img.width && ih == img.height {
        blit_1to1(dst, img, x0, y0, alpha, (cx0, cy0, cx1, cy1));
        return;
    }

    let dst_w = dst.width() as i32;
    let dst_h = dst.height() as i32;
    let src_w = img.width as usize;
    let src_h = img.height as usize;
    if src_w == 0
        || src_h == 0
        || img.data.len() < src_w.saturating_mul(src_h).saturating_mul(4)
        || dst_w <= 0
        || dst_h <= 0
    {
        return;
    }
    let src = &img.data;
    let max_x = (src_w - 1) as f32;
    let max_y = (src_h - 1) as f32;
    let alpha255 = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    let dim = dim.clamp(0.0, 1.0);
    let dim_q8 = (dim * 256.0).round() as u32;
    let dim_inv_q8 = 256 - dim_q8;
    let dark_q8 = ((1.0 - 0.16 * dim) * 256.0).round().min(256.0) as u32;
    let data = dst.data_mut();
    let src_ptr = src.as_ptr();
    let data_ptr = data.as_mut_ptr();
    let du = sw_view / iw as f32;
    let dv = sh_view / ih as f32;

    // Clamp the loops to the visible destination rectangle instead of testing
    // every pixel for out-of-bounds or clipping. Peeking wallpaper cards are
    // mostly outside the viewport, so this skips most of their pixels.
    let px_min = x0.max(0).max(cx0);
    let py_min = y0.max(0).max(cy0);
    let px_max = (x0 + iw as i32).min(dst_w).min(cx1);
    let py_max = (y0 + ih as i32).min(dst_h).min(cy1);
    if px_max <= px_min || py_max <= py_min {
        return;
    }
    let col_start = (px_min - x0) as usize;
    let col_end = (px_max - x0) as usize;
    let row_start = (py_min - y0) as usize;
    let row_end = (py_max - y0) as usize;

    // Horizontal source taps depend only on the column, so compute them once
    // instead of repeating clamps/rounds for every row of a scaled image.
    struct Tap {
        a: usize,
        b: usize,
        fwd: u32,
        inv: u32,
    }
    let mut xtaps = Vec::with_capacity(col_end - col_start);
    for col in col_start..col_end {
        let u = (sx0 + (col as f32 + 0.5) * du - 0.5).clamp(0.0, max_x);
        let s0 = u.floor() as usize;
        let s1 = (s0 + 1).min(src_w - 1);
        let fx = ((u - s0 as f32) * 256.0).round() as u32;
        xtaps.push(Tap {
            a: s0 * 4,
            b: s1 * 4,
            fwd: fx,
            inv: 256 - fx,
        });
    }

    let card_radius = radius.min(iw as f32 * 0.5).min(ih as f32 * 0.5).max(0.0);
    let card_bounds = (0.0f32, 0.0f32, iw as f32, ih as f32, card_radius);
    let card_corner = card_radius.ceil() as i32;
    let corner_x0 = card_corner.min(iw as i32);
    let corner_x1 = (iw as i32 - card_corner).max(0);
    let corner_y0 = card_corner.min(ih as i32);
    let corner_y1 = (ih as i32 - card_corner).max(0);

    let round = round_clip.map(|(x, y, w, h, r)| {
        let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
        (x, y, w, h, r, x + r, x + w - r, y + r, y + h - r)
    });
    let opaque = img.opaque;
    let round_covers_cols = match round {
        Some((rx, _, rw, _, _, _, _, _, _)) => {
            px_min as f32 + 0.5 >= rx && px_max as f32 - 0.5 <= rx + rw
        }
        None => true,
    };

    for row in row_start..row_end {
        let py = y0 + row as i32;
        let v = (sy0 + (row as f32 + 0.5) * dv - 0.5).clamp(0.0, max_y);
        let sy0i = v.floor() as usize;
        let sy1i = (sy0i + 1).min(src_h - 1);
        let fy = ((v - sy0i as f32) * 256.0).round() as u32;
        let iy = 256 - fy;
        let row0 = sy0i * src_w * 4;
        let row1 = sy1i * src_w * 4;
        let row_has_card_edge = card_radius > 0.0
            && ((row as i32) < corner_y0 || (row as i32) >= corner_y1);
        let round_row_mid = match round {
            Some((_, _, _, _, _, _, _, iy0, iy1)) => {
                let fy_center = py as f32 + 0.5;
                fy_center >= iy0 && fy_center <= iy1
            }
            None => false,
        };
        let simple_row =
            !row_has_card_edge && (round.is_none() || (round_row_mid && round_covers_cols));
        if simple_row && opaque && alpha255 == 255 {
            let row_dst = py as usize * dst_w as usize * 4 + (x0 + col_start as i32) as usize * 4;
            for col in col_start..col_end {
                let tap = unsafe { xtaps.get_unchecked(col - col_start) };
                let mut packed = unsafe {
                    bilinear_packed(
                        src_ptr,
                        row0 + tap.a,
                        row0 + tap.b,
                        row1 + tap.a,
                        row1 + tap.b,
                        tap.fwd,
                        tap.inv,
                        fy,
                        iy,
                    )
                };
                if dim > 0.0 {
                    packed = dim_packed(packed, dim_q8, dim_inv_q8, dark_q8);
                }
                let idx = row_dst + (col - col_start) * 4;
                store_packed_rgba(unsafe { data_ptr.add(idx) }, packed);
            }
            continue;
        }
        for col in col_start..col_end {
            let px = x0 + col as i32;
            let mut cover = 255u32;
            if row_has_card_edge
                && !((col as i32) >= corner_x0 && (col as i32) < corner_x1)
            {
                let cov =
                    rounded_clip_coverage(col as f32 + 0.5, row as f32 + 0.5, card_bounds);
                if cov <= 0.0 {
                    continue;
                }
                if cov < 1.0 {
                    cover = (cov * 255.0).round() as u32;
                }
            }
            if let Some((rx, ry, rw, rh, rr, ix0, ix1, _, _)) = round {
                let fx_center = px as f32 + 0.5;
                let covered = if round_row_mid {
                    fx_center >= rx && fx_center <= rx + rw
                } else {
                    fx_center >= ix0 && fx_center <= ix1
                };
                if !covered {
                    let cov = rounded_clip_coverage(
                        fx_center,
                        py as f32 + 0.5,
                        (rx, ry, rw, rh, rr),
                    );
                    if cov <= 0.0 {
                        continue;
                    }
                    if cov < 1.0 {
                        cover = ((cover as f32 * cov).round() as u32).min(255);
                        if cover == 0 {
                            continue;
                        }
                    }
                }
            }
            let tap = unsafe { xtaps.get_unchecked(col - col_start) };
            let i00 = row0 + tap.a;
            let i01 = row0 + tap.b;
            let i10 = row1 + tap.a;
            let i11 = row1 + tap.b;
            let fx = tap.fwd;
            let ix = tap.inv;
            let (mut pr, mut pg, mut pb, aa);
            if opaque {
                let mut packed = unsafe {
                    bilinear_packed(
                        src_ptr,
                        i00,
                        i01,
                        i10,
                        i11,
                        fx,
                        ix,
                        fy,
                        iy,
                    )
                };
                if dim > 0.0 {
                    packed = dim_packed(packed, dim_q8, dim_inv_q8, dark_q8);
                }
                let (r, g, b) = unpack_rgb(packed);
                pr = r;
                pg = g;
                pb = b;
                aa = 255;
            } else {
                let a00 = unsafe { *src_ptr.add(i00 + 3) as u32 };
                let a01 = unsafe { *src_ptr.add(i01 + 3) as u32 };
                let a10 = unsafe { *src_ptr.add(i10 + 3) as u32 };
                let a11 = unsafe { *src_ptr.add(i11 + 3) as u32 };
                // Interpolate premultiplied RGBA in 8.8 fixed point.
                let at = (a00 * ix + a01 * fx + 128) >> 8;
                let ab = (a10 * ix + a11 * fx + 128) >> 8;
                aa = (at * iy + ab * fy + 128) >> 8;
                if aa == 0 {
                    continue;
                }
                let sample = |px: usize, a: u32| unsafe { *src_ptr.add(px) as u32 * a };
                let rt = (sample(i00, a00) * ix + sample(i01, a01) * fx + 128) >> 8;
                let rb = (sample(i10, a10) * ix + sample(i11, a11) * fx + 128) >> 8;
                let rq = (rt * iy + rb * fy + 128) >> 8;
                let gt = (sample(i00 + 1, a00) * ix + sample(i01 + 1, a01) * fx + 128) >> 8;
                let gb = (sample(i10 + 1, a10) * ix + sample(i11 + 1, a11) * fx + 128) >> 8;
                let gq = (gt * iy + gb * fy + 128) >> 8;
                let bt = (sample(i00 + 2, a00) * ix + sample(i01 + 2, a01) * fx + 128) >> 8;
                let bb = (sample(i10 + 2, a10) * ix + sample(i11 + 2, a11) * fx + 128) >> 8;
                let bq = (bt * iy + bb * fy + 128) >> 8;
                pr = (rq + 127) / 255;
                pg = (gq + 127) / 255;
                pb = (bq + 127) / 255;
            }
            if dim > 0.0 {
                let packed = pr | (pg << 8) | (pb << 16) | (aa << 24);
                let packed = dim_packed(packed, dim_q8, dim_inv_q8, dark_q8);
                let (r, g, b) = unpack_rgb(packed);
                pr = r;
                pg = g;
                pb = b;
            }
            let idx = ((py * dst_w + px) * 4) as usize;
            if opaque && alpha255 == 255 && cover == 255 {
                unsafe {
                    *data_ptr.add(idx) = pr as u8;
                    *data_ptr.add(idx + 1) = pg as u8;
                    *data_ptr.add(idx + 2) = pb as u8;
                    *data_ptr.add(idx + 3) = 255;
                }
                continue;
            }
            let e = if opaque {
                if alpha255 == 255 {
                    cover
                } else {
                    (cover * alpha255 + 127) / 255
                }
            } else if alpha255 == 255 {
                (aa * cover + 127) / 255
            } else {
                (((aa * cover + 127) / 255) * alpha255 + 127) / 255
            };
            if e == 0 {
                continue;
            }
            let inv = 255 - e;
            unsafe {
                let dr = *data_ptr.add(idx) as u32;
                let dg = *data_ptr.add(idx + 1) as u32;
                let db = *data_ptr.add(idx + 2) as u32;
                let da = *data_ptr.add(idx + 3) as u32;
                *data_ptr.add(idx) = ((pr * e + dr * inv + 127) / 255).min(255) as u8;
                *data_ptr.add(idx + 1) = ((pg * e + dg * inv + 127) / 255).min(255) as u8;
                *data_ptr.add(idx + 2) = ((pb * e + db * inv + 127) / 255).min(255) as u8;
                *data_ptr.add(idx + 3) =
                    ((e * 255 + da * inv + 127) / 255).min(255) as u8;
            }
        }
    }
}

/// Integer 1:1 blit of a straight-alpha RGBA image onto a premultiplied
/// destination, clipped to a rectangle. Used for icon-sized images whose
/// decoded size already matches the destination box.
fn blit_1to1(
    dst: &mut PixmapMut,
    img: &DecodedImage,
    x0: i32,
    y0: i32,
    alpha: f32,
    clip: (i32, i32, i32, i32),
) {
    let dst_w = dst.width() as i32;
    let dst_h = dst.height() as i32;
    let iw = img.width as i32;
    let ih = img.height as i32;
    let Some(needed) = (img.width as usize)
        .checked_mul(img.height as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return;
    };
    if iw <= 0 || ih <= 0 || img.data.len() < needed {
        return;
    }
    let (cx0, cy0, cx1, cy1) = clip;
    let px0 = x0.max(0).max(cx0);
    let py0 = y0.max(0).max(cy0);
    let px1 = (x0 + iw).min(dst_w).min(cx1);
    let py1 = (y0 + ih).min(dst_h).min(cy1);
    if px1 <= px0 || py1 <= py0 {
        return;
    }
    let col0 = (px0 - x0) as usize;
    let col1 = (px1 - x0) as usize;
    let row0 = (py0 - y0) as usize;
    let row1 = (py1 - y0) as usize;
    let src = &img.data;
    let sw = img.width as usize;
    let dw = dst.width() as usize;
    let data = dst.data_mut();

    if alpha == 1.0 {
        for sy in row0..row1 {
            let py = y0 + sy as i32;
            let src_row = sy * sw * 4;
            let dst_row = py as usize * dw * 4;
            for sx in col0..col1 {
                let si = src_row + sx * 4;
                let sa = src[si + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let inv = 255 - sa;
                let di = dst_row + (x0 + sx as i32) as usize * 4;
                data[di] = ((src[si] as u32 * sa + data[di] as u32 * inv + 127) / 255) as u8;
                data[di + 1] =
                    ((src[si + 1] as u32 * sa + data[di + 1] as u32 * inv + 127) / 255) as u8;
                data[di + 2] =
                    ((src[si + 2] as u32 * sa + data[di + 2] as u32 * inv + 127) / 255) as u8;
                data[di + 3] =
                    ((sa * 255 + data[di + 3] as u32 * inv + 127) / 255) as u8;
            }
        }
    } else {
        let f = (alpha.clamp(0.0, 1.0) * 256.0).round().clamp(0.0, 256.0) as u32;
        if f == 0 {
            return;
        }
        for sy in row0..row1 {
            let py = y0 + sy as i32;
            let src_row = sy * sw * 4;
            let dst_row = py as usize * dw * 4;
            for sx in col0..col1 {
                let si = src_row + sx * 4;
                let sa = src[si + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let a8 = (sa * f + 127) / 256;
                if a8 == 0 {
                    continue;
                }
                let inv = 255 - a8;
                let di = dst_row + (x0 + sx as i32) as usize * 4;
                data[di] =
                    ((src[si] as u32 * a8 + data[di] as u32 * inv + 127) / 255).min(255) as u8;
                data[di + 1] = ((src[si + 1] as u32 * a8
                    + data[di + 1] as u32 * inv
                    + 127)
                    / 255)
                    .min(255) as u8;
                data[di + 2] = ((src[si + 2] as u32 * a8
                    + data[di + 2] as u32 * inv
                    + 127)
                    / 255)
                    .min(255) as u8;
                data[di + 3] =
                    ((a8 * 255 + data[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
            }
        }
    }
}

/// Blit a premultiplied RGBA sprite onto `dst` with an extra alpha and clip.
/// Used by the hero-sprite cache where the rounded mask and scaling have
/// already been baked into the source.
#[allow(clippy::too_many_arguments)]
fn blit_premultiplied(
    dst: &mut PixmapMut,
    src: &[u8],
    sw: u32,
    sh: u32,
    x0: i32,
    y0: i32,
    alpha: f32,
    clip: Clip,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    let f = (alpha * 256.0).round() as u32;
    if f == 0 || sw == 0 || sh == 0 {
        return;
    }
    let needed = match (sw as usize)
        .checked_mul(sh as usize)
        .and_then(|n| n.checked_mul(4))
    {
        Some(n) => n,
        None => return,
    };
    if src.len() < needed {
        return;
    }
    let dst_w = dst.width() as i32;
    let dst_h = dst.height() as i32;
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
    let px0 = x0.max(0).max(cx0);
    let py0 = y0.max(0).max(cy0);
    let px1 = (x0 + sw as i32).min(dst_w).min(cx1);
    let py1 = (y0 + sh as i32).min(dst_h).min(cy1);
    if px1 <= px0 || py1 <= py0 {
        return;
    }
    let col0 = (px0 - x0) as usize;
    let col1 = (px1 - x0) as usize;
    let row0 = (py0 - y0) as usize;
    let row1 = (py1 - y0) as usize;
    let sw_usize = sw as usize;
    let dw = dst.width() as usize;
    let data = dst.data_mut();
    if f >= 256 {
        for sy in row0..row1 {
            let py = y0 + sy as i32;
            let src_row = sy * sw_usize * 4;
            let dst_row = py as usize * dw * 4;
            for sx in col0..col1 {
                let si = src_row + sx * 4;
                let sa = src[si + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let di = dst_row + (x0 + sx as i32) as usize * 4;
                if sa == 255 {
                    // Opaque interior of the rounded sprite: straight copy.
                    data[di..di + 4].copy_from_slice(&src[si..si + 4]);
                    continue;
                }
                let inv = 255 - sa;
                data[di] = (src[si] as u32 + (data[di] as u32 * inv + 127) / 255).min(255) as u8;
                data[di + 1] =
                    (src[si + 1] as u32 + (data[di + 1] as u32 * inv + 127) / 255).min(255) as u8;
                data[di + 2] =
                    (src[si + 2] as u32 + (data[di + 2] as u32 * inv + 127) / 255).min(255) as u8;
                data[di + 3] =
                    (sa + (data[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
            }
        }
    } else {
        for sy in row0..row1 {
            let py = y0 + sy as i32;
            let src_row = sy * sw_usize * 4;
            let dst_row = py as usize * dw * 4;
            for sx in col0..col1 {
                let si = src_row + sx * 4;
                let sa = src[si + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let sa8 = (sa * f + 127) / 256;
                let inv = 256 - sa8;
                let sr = (src[si] as u32 * f + 127) / 256;
                let sg = (src[si + 1] as u32 * f + 127) / 256;
                let sb = (src[si + 2] as u32 * f + 127) / 256;
                let di = dst_row + (x0 + sx as i32) as usize * 4;
                if sa8 == 255 {
                    data[di] = sr as u8;
                    data[di + 1] = sg as u8;
                    data[di + 2] = sb as u8;
                    data[di + 3] = 255;
                    continue;
                }
                data[di] = (sr + (data[di] as u32 * inv + 128) / 256).min(255) as u8;
                data[di + 1] =
                    (sg + (data[di + 1] as u32 * inv + 128) / 256).min(255) as u8;
                data[di + 2] =
                    (sb + (data[di + 2] as u32 * inv + 128) / 256).min(255) as u8;
                data[di + 3] =
                    (sa8 + (data[di + 3] as u32 * inv + 128) / 256).min(255) as u8;
            }
        }
    }
}

/// Blit a premultiplied RGBA sprite with an extra alpha, rectangle clip, and
/// optional rounded outer clip (the wallpaper viewport silhouette).
#[allow(clippy::too_many_arguments)]
fn blit_premultiplied_rounded(
    dst: &mut PixmapMut,
    src: &[u8],
    sw: u32,
    sh: u32,
    x0: i32,
    y0: i32,
    alpha: f32,
    clip: Clip,
    round_clip: Option<(f32, f32, f32, f32, f32)>,
) {
    let Some((rx, ry, rw, rh, rr)) = round_clip else {
        blit_premultiplied(dst, src, sw, sh, x0, y0, alpha, clip);
        return;
    };
    let alpha = alpha.clamp(0.0, 1.0);
    let f = (alpha * 256.0).round() as u32;
    if f == 0 || sw == 0 || sh == 0 {
        return;
    }
    let needed = match (sw as usize)
        .checked_mul(sh as usize)
        .and_then(|n| n.checked_mul(4))
    {
        Some(n) => n,
        None => return,
    };
    if src.len() < needed {
        return;
    }
    let dst_w = dst.width() as i32;
    let dst_h = dst.height() as i32;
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
    let px0 = x0.max(0).max(cx0);
    let py0 = y0.max(0).max(cy0);
    let px1 = (x0 + sw as i32).min(dst_w).min(cx1);
    let py1 = (y0 + sh as i32).min(dst_h).min(cy1);
    if px1 <= px0 || py1 <= py0 {
        return;
    }
    let rr = rr.min(rw * 0.5).min(rh * 0.5).max(0.0);
    let rx0 = rx + rr;
    let rx1 = rx + rw - rr;
    let ry0 = ry + rr;
    let ry1 = ry + rh - rr;
    let bounds = (rx, ry, rw, rh, rr);
    let sw_usize = sw as usize;
    let dw = dst.width() as usize;
    let data = dst.data_mut();
    let src_ptr = src.as_ptr();
    let dst_ptr = data.as_mut_ptr();
    for sy in (py0 - y0) as usize..(py1 - y0) as usize {
        let py = y0 + sy as i32;
        let fy_center = py as f32 + 0.5;
        let mid_y = fy_center >= ry0 && fy_center <= ry1;
        let src_row = sy * sw_usize * 4;
        let dst_row = py as usize * dw * 4;
        for sx in (px0 - x0) as usize..(px1 - x0) as usize {
            let px = x0 + sx as i32;
            let fx_center = px as f32 + 0.5;
            let covered = if mid_y {
                fx_center >= rx && fx_center <= rx + rw
            } else {
                fx_center >= rx0 && fx_center <= rx1
            };
            let cover = if covered {
                255u32
            } else {
                let cov = rounded_clip_coverage(fx_center, fy_center, bounds);
                if cov <= 0.0 {
                    continue;
                }
                (cov * 255.0).round() as u32
            };
            let si = src_row + sx * 4;
            let sa = unsafe { *src_ptr.add(si + 3) as u32 };
            if sa == 0 {
                continue;
            }
            let e = if cover == 255 {
                (sa * f + 127) / 256
            } else {
                let sa2 = (sa * cover + 127) / 255;
                (sa2 * f + 127) / 256
            };
            if e == 0 {
                continue;
            }
            let di = dst_row + (x0 as usize + sx) * 4;
            unsafe {
                if e >= 255 {
                    *dst_ptr.add(di) = *src_ptr.add(si);
                    *dst_ptr.add(di + 1) = *src_ptr.add(si + 1);
                    *dst_ptr.add(di + 2) = *src_ptr.add(si + 2);
                    *dst_ptr.add(di + 3) = 255;
                    continue;
                }
                let sr = (*src_ptr.add(si) as u32 * f + 127) / 256;
                let sg = (*src_ptr.add(si + 1) as u32 * f + 127) / 256;
                let sb = (*src_ptr.add(si + 2) as u32 * f + 127) / 256;
                // Card sprites drawn during the reveal mostly land on the
                // freshly cleared viewport. Store the scaled premultiplied
                // sprite directly there instead of reading and blending four
                // zero bytes per pixel.
                if *dst_ptr.add(di + 3) == 0 {
                    if cover == 255 {
                        *dst_ptr.add(di) = sr as u8;
                        *dst_ptr.add(di + 1) = sg as u8;
                        *dst_ptr.add(di + 2) = sb as u8;
                        *dst_ptr.add(di + 3) = e as u8;
                    } else {
                        *dst_ptr.add(di) = ((sr * cover + 127) / 255).min(255) as u8;
                        *dst_ptr.add(di + 1) = ((sg * cover + 127) / 255).min(255) as u8;
                        *dst_ptr.add(di + 2) = ((sb * cover + 127) / 255).min(255) as u8;
                        *dst_ptr.add(di + 3) = e as u8;
                    }
                    continue;
                }
                let inv = 256 - e;
                *dst_ptr.add(di) =
                    (sr + (*dst_ptr.add(di) as u32 * inv + 128) / 256).min(255) as u8;
                *dst_ptr.add(di + 1) = (sg
                    + (*dst_ptr.add(di + 1) as u32 * inv + 128) / 256)
                    .min(255) as u8;
                *dst_ptr.add(di + 2) = (sb
                    + (*dst_ptr.add(di + 2) as u32 * inv + 128) / 256)
                    .min(255) as u8;
                *dst_ptr.add(di + 3) = (e
                    + (*dst_ptr.add(di + 3) as u32 * inv + 128) / 256)
                    .min(255) as u8;
            }
        }
    }
}

/// Composite a premultiplied RGBA pixmap onto `dst` with a vertical alpha ramp.
///
/// QML renders the pinned notification list into a layer and fades the older
/// end with a gradient mask (opaque above `hold`, then linear to transparent).
/// Painting an opaque rectangle over the cards cannot reproduce that; this
/// blends the list texture itself so text dissolves instead of being cut.
pub fn composite_fade(
    dst: &mut PixmapMut,
    src: &Pixmap,
    x: i32,
    y: i32,
    list_top: f32,
    list_height: f32,
    hold: f32,
) {
    let dw = dst.width() as i32;
    let dh = dst.height() as i32;
    let sw = src.width() as i32;
    let sh = src.height() as i32;
    if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 || list_height <= 0.0 {
        return;
    }
    let src_data = src.data();
    let dst_data = dst.data_mut();
    let span = (1.0 - hold).max(f32::EPSILON);
    let sx0 = (-x).max(0);
    let sx1 = (dw - x).min(sw);
    if sx1 <= sx0 {
        return;
    }
    for sy in 0..sh {
        let dy = y + sy;
        if dy < 0 || dy >= dh {
            continue;
        }
        let frac = (dy as f32 + 0.5 - list_top) / list_height;
        let a = if frac <= hold {
            1.0
        } else {
            (1.0 - (frac - hold) / span).clamp(0.0, 1.0)
        };
        // Fixed-point layer opacity (0..256): avoids four float conversions
        // per pixel while keeping the same premultiplied-over result.
        let f = (a * 256.0).round() as u32;
        if f == 0 {
            continue;
        }
        let src_row = (sy * sw) as usize * 4;
        let dst_row = (dy * dw) as usize * 4;
        let s0i = src_row + sx0 as usize * 4;
        let s1i = src_row + sx1 as usize * 4;
        let d0i = dst_row + (x + sx0) as usize * 4;
        let d1i = dst_row + (x + sx1) as usize * 4;
        let srow = &src_data[s0i..s1i];
        let drow = &mut dst_data[d0i..d1i];
        for (sp, dp) in srow.chunks_exact(4).zip(drow.chunks_exact_mut(4)) {
            let sa = sp[3] as u32;
            if sa == 0 {
                continue;
            }
            let inv = 256 - ((sa * f + 127) / 255).min(256);
            dp[0] = ((sp[0] as u32 * f + dp[0] as u32 * inv + 128) >> 8).min(255) as u8;
            dp[1] = ((sp[1] as u32 * f + dp[1] as u32 * inv + 128) >> 8).min(255) as u8;
            dp[2] = ((sp[2] as u32 * f + dp[2] as u32 * inv + 128) >> 8).min(255) as u8;
            dp[3] = ((sa * f + dp[3] as u32 * inv + 128) >> 8).min(255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Pixmap;

    #[test]
    fn rounded_corner_stays_transparent_with_partial_alpha() {
        let mut pixmap = Pixmap::new(200, 120).unwrap();
        let clip = Some((10.0, 20.0, 180.0, 100.0));
        fill_rounded_clipped(
            &mut pixmap.as_mut(),
            20.0,
            30.0,
            140.0,
            52.0,
            14.0,
            Rgba::new(88, 66, 50, 200),
            clip,
        );
        let corner = pixmap.pixel(21, 31).unwrap();
        assert_eq!(corner.alpha(), 0, "corner should stay transparent");
        let inside = pixmap.pixel(90, 50).unwrap();
        assert!(inside.alpha() > 0);
    }

    #[test]
    fn clipped_rounded_fill_paints_at_offset_clip() {
        let mut pixmap = Pixmap::new(200, 120).unwrap();
        let clip = Some((20.0, 20.0, 120.0, 80.0));
        // Deliberately overflow the clip bounds slightly so the clipped path
        // branch runs at a non-zero clip origin.
        fill_rounded_clipped(
            &mut pixmap.as_mut(),
            19.5,
            30.0,
            102.0,
            30.0,
            10.0,
            Rgba::new(255, 0, 0, 255),
            clip,
        );
        let inside = pixmap.pixel(60, 45).unwrap();
        assert_eq!((inside.red(), inside.green(), inside.blue(), inside.alpha()), (255, 0, 0, 255));
        let outside = pixmap.pixel(60, 15).unwrap();
        assert_eq!(outside.alpha(), 0);
    }
}
