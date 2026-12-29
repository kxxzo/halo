use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::images::DecodedImage;

const EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff"];
pub const THUMB_TARGET: u32 = 384;

static APPLY_TX: OnceLock<Sender<PathBuf>> = OnceLock::new();
static THUMB_TX: OnceLock<Sender<ThumbRequest>> = OnceLock::new();

struct ThumbRequest {
    path: PathBuf,
    tx: calloop::channel::Sender<crate::AppEvent>,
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
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    if w == 0 || h == 0 {
        return None;
    }
    let target = target.clamp(1, 1024);
    let scale = (target as f32 / w.max(h) as f32).min(1.0);
    if scale < 0.999 {
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        let resized = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
        drop(rgba);
        return Some(DecodedImage {
            width: nw,
            height: nh,
            data: resized.into_raw(),
        });
    }
    Some(DecodedImage {
        width: w,
        height: h,
        data: rgba.into_raw(),
    })
}

/// Queue an off-thread thumbnail decode for a wallpaper path. Requests are
/// processed sequentially by one worker so a folder of 4K/6K images cannot
/// multiply decode memory spikes.
pub fn request_thumbnail(path: &Path, tx: calloop::channel::Sender<crate::AppEvent>) {
    let queue = THUMB_TX.get_or_init(|| {
        let (queue, rx) = mpsc::channel::<ThumbRequest>();
        let spawned = std::thread::Builder::new()
            .name("wallpaper-thumb".into())
            .spawn(move || {
                while let Ok(req) = rx.recv() {
                    if let Some(image) = decode_thumbnail(&req.path, THUMB_TARGET) {
                        let _ = req.tx.send(crate::AppEvent::WallpaperThumb {
                            path: req.path.to_string_lossy().into_owned(),
                            image: Arc::new(image),
                        });
                    }
                    unsafe { libc::malloc_trim(0); }
                }
            });
        if spawned.is_err() {
            let (queue, _rx) = mpsc::channel::<ThumbRequest>();
            return queue;
        }
        queue
    });
    let _ = queue.send(ThumbRequest {
        path: path.to_path_buf(),
        tx,
    });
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
                    let _ = Command::new("awww-daemon")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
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
