use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::images::DecodedImage;

const EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff"];
pub const THUMB_TARGET: u32 = 384;

static APPLY_TX: OnceLock<Sender<PathBuf>> = OnceLock::new();
static THUMB_QUEUE: OnceLock<Arc<ThumbQueue>> = OnceLock::new();

const THUMB_CACHE_MAGIC: &[u8; 4] = b"HLW1";
const THUMB_CACHE_MAX_BYTES: u64 = 8 * 1024 * 1024;

struct ThumbJob {
    path: PathBuf,
    tx: calloop::channel::Sender<crate::AppEvent>,
    background: bool,
}

struct ThumbState {
    urgent: VecDeque<ThumbJob>,
    background: VecDeque<ThumbJob>,
    active: HashSet<PathBuf>,
    background_running: bool,
}

struct ThumbQueue {
    state: Mutex<ThumbState>,
    ready: Condvar,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WallpaperEntry {
    pub path: PathBuf,
    pub name: String,
    pub filename: String,
    pub details: String,
    pub current: bool,
}

pub fn directory() -> PathBuf {
    crate::config::home().join("Pictures").join("Wallpapers")
}

fn current_wallpaper_file() -> PathBuf {
    crate::config::home().join(".cache").join("current_wallpaper")
}

fn canonical_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn current_wallpaper() -> Option<PathBuf> {
    let raw = std::fs::read_to_string(current_wallpaper_file()).ok()?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    Some(canonical_or_self(Path::new(raw)))
}

fn extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    EXTENSIONS.contains(&ext.as_str()).then_some(ext)
}

fn dimensions(path: &Path) -> Option<(u32, u32)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > crate::images::MAX_IMAGE_FILE_BYTES {
        return None;
    }
    let reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    reader.into_dimensions().ok()
}

pub fn scan() -> Vec<WallpaperEntry> {
    scan_dir(&directory(), current_wallpaper().as_deref())
}

fn scan_dir(dir: &Path, current: Option<&Path>) -> Vec<WallpaperEntry> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for entry in read.flatten() {
        let path = entry.path();
        let filename = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) if !name.starts_with('.') => name.to_string(),
            _ => continue,
        };
        let Some(ext) = extension(&path) else {
            continue;
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let is_current = current.is_some_and(|c| c == canonical_or_self(&path));
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&filename)
            .to_string();
        let mut details = Vec::new();
        if is_current {
            details.push("Current".to_string());
        }
        if let Some((width, height)) = dimensions(&path) {
            details.push(format!("{width}×{height}"));
        }
        details.push(ext.to_ascii_uppercase());
        entries.push(WallpaperEntry {
            path,
            name,
            filename,
            details: details.join(" · "),
            current: is_current,
        });
    }
    entries.sort_by(|a, b| {
        a.filename
            .to_ascii_lowercase()
            .cmp(&b.filename.to_ascii_lowercase())
            .then_with(|| a.filename.cmp(&b.filename))
    });
    entries
}

fn thumb_cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::home().join(".cache"));
    base.join("halo").join("wallpaper-thumbs")
}

fn thumb_cache_key(path: &Path, target: u32) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > crate::images::MAX_IMAGE_FILE_BYTES {
        return None;
    }
    let modified = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let canonical = canonical_or_self(path);
    let mut h1 = 0xcbf2_9ce4_8422_2325u64;
    let mut h2 = 0x8422_2325_cbf2_9ce4u64;
    let bytes = canonical.to_string_lossy();
    for byte in bytes
        .as_bytes()
        .iter()
        .copied()
        .chain(meta.len().to_le_bytes())
        .chain(modified.to_le_bytes())
        .chain(target.to_le_bytes())
    {
        let b = byte as u64;
        h1 = (h1 ^ b).wrapping_mul(0x0000_0100_0000_01b3);
        h2 = (h2 ^ (b.wrapping_add(0x9e37_79b9_7f4a_7c15)))
            .wrapping_mul(0x0000_0100_0000_01b3)
            .rotate_left(5);
    }
    Some(format!("{h1:016x}{h2:016x}"))
}

fn read_thumbnail_cache_file(path: &Path) -> Option<DecodedImage> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() < 12 || meta.len() > THUMB_CACHE_MAX_BYTES {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    if data.len() < 12 || &data[0..4] != THUMB_CACHE_MAGIC {
        return None;
    }
    let width = u32::from_le_bytes(data[4..8].try_into().ok()?);
    let height = u32::from_le_bytes(data[8..12].try_into().ok()?);
    if width == 0 || height == 0 || width > 1024 || height > 1024 {
        return None;
    }
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if data.len() != 12 + expected {
        return None;
    }
    Some(DecodedImage {
        width,
        height,
        data: data[12..].to_vec(),
    })
}

fn write_thumbnail_cache_file(dir: &Path, key: &str, image: &DecodedImage) -> Option<()> {
    if image.width == 0
        || image.height == 0
        || image.data.len() != (image.width * image.height * 4) as usize
    {
        return None;
    }
    std::fs::create_dir_all(dir).ok()?;
    let mut bytes = Vec::with_capacity(12 + image.data.len());
    bytes.extend_from_slice(THUMB_CACHE_MAGIC);
    bytes.extend_from_slice(&image.width.to_le_bytes());
    bytes.extend_from_slice(&image.height.to_le_bytes());
    bytes.extend_from_slice(&image.data);
    let final_path = dir.join(format!("{key}.rgba"));
    let tmp_path = dir.join(format!(
        ".{key}.{}.{}.tmp",
        std::process::id(),
        std::thread::current().name().unwrap_or("thumb")
    ));
    std::fs::write(&tmp_path, &bytes).ok()?;
    std::fs::rename(&tmp_path, &final_path).ok()?;
    Some(())
}

fn load_cached_thumbnail(path: &Path, target: u32) -> Option<DecodedImage> {
    let key = thumb_cache_key(path, target)?;
    read_thumbnail_cache_file(&thumb_cache_dir().join(format!("{key}.rgba")))
}

fn store_thumbnail_cache(path: &Path, target: u32, image: &DecodedImage) {
    let Some(key) = thumb_cache_key(path, target) else {
        return;
    };
    let _ = write_thumbnail_cache_file(&thumb_cache_dir(), &key, image);
}

/// Decode a wallpaper off the UI thread into a small preview. Wallpaper
/// sources can be much larger than the shell's generic image limits (4K/6K),
/// so they get their own bounded decode budget and are immediately resized.
pub fn decode_thumbnail(path: &Path, target: u32) -> Option<DecodedImage> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > crate::images::MAX_IMAGE_FILE_BYTES {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(512 * 1024 * 1024);
    let mut reader = image::ImageReader::open(path).ok()?;
    reader.limits(limits);
    let img = reader.with_guessed_format().ok()?.decode().ok()?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return None;
    }
    let target = target.clamp(1, 1024);
    let scale = (target as f32 / w.max(h) as f32).min(1.0);
    if scale < 0.999 {
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        // Fast integer block averaging on the native channels avoids turning a
        // full 6K image into RGBA just to shrink it, and is substantially
        // cheaper than a floating-point Triangle resample from full size.
        let resized = img.thumbnail_exact(nw, nh).to_rgba8();
        return Some(DecodedImage {
            width: nw,
            height: nh,
            data: resized.into_raw(),
        });
    }
    let rgba = img.to_rgba8();
    Some(DecodedImage {
        width: w,
        height: h,
        data: rgba.into_raw(),
    })
}

fn cached_or_decode_thumbnail(path: &Path, target: u32) -> Option<DecodedImage> {
    if let Some(image) = load_cached_thumbnail(path, target) {
        return Some(image);
    }
    let image = decode_thumbnail(path, target)?;
    store_thumbnail_cache(path, target, &image);
    Some(image)
}

fn thumb_queue() -> &'static Arc<ThumbQueue> {
    THUMB_QUEUE.get_or_init(|| {
        let queue = Arc::new(ThumbQueue {
            state: Mutex::new(ThumbState {
                urgent: VecDeque::new(),
                background: VecDeque::new(),
                active: HashSet::new(),
                background_running: false,
            }),
            ready: Condvar::new(),
        });
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(2, 3);
        for index in 0..workers {
            let queue = Arc::clone(&queue);
            let spawned = std::thread::Builder::new()
                .name(format!("wallpaper-thumb-{index}"))
                .spawn(move || loop {
                    let job = {
                        let mut state = queue.state.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(job) = state.urgent.pop_front() {
                                break job;
                            }
                            // Keep one worker reserved for background warming
                            // so opening the wallpaper panel never waits behind
                            // speculative decodes.
                            if !state.background_running {
                                if let Some(job) = state.background.pop_front() {
                                    state.background_running = true;
                                    break job;
                                }
                            }
                            state = queue.ready.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    if let Some(image) = cached_or_decode_thumbnail(&job.path, THUMB_TARGET) {
                        let _ = job.tx.send(crate::AppEvent::WallpaperThumb {
                            path: job.path.to_string_lossy().into_owned(),
                            image: Arc::new(image),
                        });
                    }
                    {
                        let mut state = queue.state.lock().unwrap_or_else(|e| e.into_inner());
                        state.active.remove(&job.path);
                        if job.background {
                            state.background_running = false;
                        }
                    }
                    queue.ready.notify_all();
                    unsafe { libc::malloc_trim(0); }
                });
            if spawned.is_err() {
                break;
            }
        }
        queue
    })
}

/// Queue an off-thread thumbnail decode for a wallpaper path. A small worker
/// pool decodes the few visible cards in parallel while deduplicating requests
/// and prioritizing the focused wallpaper over its peeking neighbours.
pub fn request_thumbnail(
    path: &Path,
    tx: calloop::channel::Sender<crate::AppEvent>,
    urgent: bool,
) {
    let queue = thumb_queue();
    let mut state = queue.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.active.contains(path) {
        // A visible card supersedes the same path waiting in the speculative
        // background queue.
        if urgent {
            if let Some(pos) = state.background.iter().position(|job| job.path == path) {
                let mut job = state.background.remove(pos).unwrap();
                job.background = false;
                state.urgent.push_back(job);
                queue.ready.notify_one();
            }
        }
        return;
    }
    state.active.insert(path.to_path_buf());
    let job = ThumbJob {
        path: path.to_path_buf(),
        tx,
        background: !urgent,
    };
    if urgent {
        state.urgent.push_back(job);
    } else {
        state.background.push_back(job);
    }
    queue.ready.notify_one();
}

/// Populate the in-memory cache from previously generated on-disk thumbnails
/// on startup, then warm anything still missing on a single low-priority
/// worker after a short idle delay. Opening the wallpaper panel is immediate
/// once thumbnails have been generated, and visible cards always take priority
/// over speculative background decoding.
pub fn preload_cached(tx: calloop::channel::Sender<crate::AppEvent>) {
    let spawned = std::thread::Builder::new()
        .name("wallpaper-cache".into())
        .spawn(move || {
            let mut missing = Vec::new();
            for entry in scan() {
                let key = match thumb_cache_key(&entry.path, THUMB_TARGET) {
                    Some(key) => key,
                    None => continue,
                };
                let cache_path = thumb_cache_dir().join(format!("{key}.rgba"));
                if let Some(image) = read_thumbnail_cache_file(&cache_path) {
                    let _ = tx.send(crate::AppEvent::WallpaperThumb {
                        path: entry.path.to_string_lossy().into_owned(),
                        image: Arc::new(image),
                    });
                } else {
                    missing.push(entry.path);
                }
            }
            if missing.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(800));
            for path in missing {
                request_thumbnail(&path, tx.clone(), false);
            }
        });
    let _ = spawned;
}

/// Queue a wallpaper application. A single worker coalesces rapid hover
/// updates so only the newest pending selection is applied next.
pub fn apply(path: &Path) {
    let tx = APPLY_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<PathBuf>();
        let spawned = std::thread::Builder::new()
            .name("wallpaper-apply".into())
            .spawn(move || {
                while let Ok(mut path) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        path = newer;
                    }
                    apply_blocking(&path);
                    unsafe { libc::malloc_trim(0); }
                }
            });
        if spawned.is_err() {
            // Keep a sender whose receiver is gone; sends simply fail.
            let (tx, _rx) = mpsc::channel::<PathBuf>();
            return tx;
        }
        tx
    });
    let _ = tx.send(path.to_path_buf());
}

fn spawn_palette_generator(path: &Path) -> Option<std::process::Child> {
    let candidates = [
        OsString::from("spectrum"),
        crate::config::home()
            .join(".local/bin/spectrum")
            .into_os_string(),
        OsString::from("iris"),
    ];
    for program in candidates {
        if let Ok(child) = Command::new(&program)
            .arg("--image")
            .arg(path)
            .arg("--glass")
            .arg("--dark")
            .arg("1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            return Some(child);
        }
    }
    None
}

fn apply_blocking(path: &Path) {
    let path = canonical_or_self(path);
    if !path.is_file() {
        return;
    }
    let current = current_wallpaper_file();
    if let Some(parent) = current.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&current, format!("{}\n", path.display()));

    // Start the palette extraction immediately so the shell and other
    // consumers receive the new theme while the wallpaper is still animating.
    let mut palette_child = spawn_palette_generator(&path);

    let outputs = wait_for_awww();
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let transition = if seed % 2 == 0 { "wave" } else { "any" };
    let angle = 1 + (seed % 360);
    let mut args: Vec<OsString> = vec![
        "img".into(),
        path.as_os_str().to_os_string(),
        "--transition-duration".into(),
        "0.25".into(),
        "--transition-fps".into(),
        "165".into(),
        "--transition-bezier".into(),
        "0.2,0.4,0.8,0.6".into(),
        "--transition-type".into(),
        transition.into(),
        "--transition-wave".into(),
        "70,50".into(),
        "--transition-angle".into(),
        angle.to_string().into(),
    ];
    if !outputs.is_empty() {
        args.push("--outputs".into());
        args.push(outputs.into());
    }
    let _ = Command::new("awww")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Some(child) = palette_child.as_mut() {
        let _ = child.wait();
    }
}

fn active_outputs() -> Vec<String> {
    let Ok(out) = Command::new("hyprctl")
        .args(["monitors", "-j"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let Ok(list) = serde_json::from_slice::<Vec<serde_json::Value>>(&out.stdout) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|monitor| monitor.get("name").and_then(|v| v.as_str()))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

fn wait_for_awww() -> String {
    let mut spawned = false;
    let mut outputs = Vec::new();
    for _ in 0..50 {
        let query = Command::new("awww")
            .arg("query")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output();
        match query {
            Ok(out) if out.status.success() => {
                outputs = active_outputs();
                if outputs.is_empty() {
                    std::thread::sleep(Duration::from_millis(25));
                    continue;
                }
                let current = String::from_utf8_lossy(&out.stdout);
                if outputs
                    .iter()
                    .all(|name| current.contains(&format!(": {name}:")))
                {
                    break;
                }
            }
            _ => {
                if !spawned {
                    spawned = true;
                    let mut cmd = Command::new("awww-daemon");
                    let _ = crate::spawn_detached(&mut cmd);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    outputs.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_cache_roundtrips_and_validates() {
        let dir = std::env::temp_dir().join(format!(
            "halo-thumb-cache-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let image = DecodedImage {
            width: 2,
            height: 2,
            data: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        };
        write_thumbnail_cache_file(&dir, "key", &image).unwrap();
        let loaded = read_thumbnail_cache_file(&dir.join("key.rgba")).unwrap();
        assert_eq!(loaded.width, image.width);
        assert_eq!(loaded.height, image.height);
        assert_eq!(loaded.data, image.data);
        std::fs::write(dir.join("bad.rgba"), b"nope").unwrap();
        assert!(read_thumbnail_cache_file(&dir.join("bad.rgba")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_filters_images_and_marks_current() {
        let dir = std::env::temp_dir().join(format!("halo-wallpaper-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("folder.png")).unwrap();
        std::fs::write(dir.join("beta.jpg"), b"not an image").unwrap();
        std::fs::write(dir.join("alpha.PNG"), b"").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        std::fs::write(dir.join(".hidden.png"), b"x").unwrap();

        let current = canonical_or_self(&dir.join("alpha.PNG"));
        let entries = scan_dir(&dir, Some(&current));
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "beta"]);
        assert!(entries[0].current);
        assert!(entries[0].details.contains("Current"));
        assert!(entries[0].details.contains("PNG"));
        assert!(!entries[1].current);
        assert!(entries[1].details.contains("JPG"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
