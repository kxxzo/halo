use serde::Deserialize;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub launcher: Launcher,
    pub notifications: Notifications,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct General {
    /// Output name to place the island on. Empty means the compositor's first output.
    pub monitor: String,
    /// Width of the transparent layer surface; the pill is centred inside it.
    /// It only needs to cover the widest panel plus the shadow ring: the surface
    /// is centred by the compositor, so unused width is just a larger SHM buffer
    /// and a wider blur region.
    pub window_width: i32,
    /// Height of the transparent layer surface. It only needs to be tall enough
    /// for the largest panel, because the layer is anchored to the top edge;
    /// transparent space still costs an SHM buffer allocation. Taller menus
    /// (tray) scroll once they exceed the derived max height.
    pub window_height: i32,
    pub top_margin: i32,
    pub bar_height: i32,
    pub motion: bool,
    /// Let the compositor blur show through the translucent island. When
    /// false the island is painted fully opaque regardless of `transparency`.
    pub blur: bool,
    /// Island background transparency, 0.0 (opaque) to 1.0 (fully
    /// transparent). Only takes effect while `blur` is enabled.
    pub transparency: f32,
    pub font_family: String,
    pub font_regular: String,
    pub font_bold: String,
    pub font_emoji: String,
    pub web_search: String,
    pub terminal: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Launcher {
    pub width: i32,
    pub max_items: i32,
    pub history_limit: i32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Notifications {
    pub preview_ms: u64,
    pub history_limit: usize,
    pub width: i32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            general: General::default(),
            launcher: Launcher::default(),
            notifications: Notifications::default(),
        }
    }
}

impl Default for General {
    fn default() -> Self {
        Self {
            monitor: String::new(),
            window_width: 660,
            window_height: 500,
            top_margin: 18,
            bar_height: 44,
            motion: true,
            blur: true,
            transparency: 0.10,
            font_family: "Maple Mono NL NF CN".into(),
            font_regular: String::new(),
            font_bold: String::new(),
            font_emoji: "Noto Color Emoji".into(),
            web_search: "https://www.google.com/search?q={}".into(),
            terminal: "foot".into(),
        }
    }
}

impl Default for Launcher {
    fn default() -> Self {
        Self {
            width: 620,
            max_items: 6,
            history_limit: 500,
        }
    }
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            preview_ms: 4200,
            history_limit: 20,
            width: 424,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let path = config_path();
        let text = match read_regular_text(&path, 1024 * 1024) {
            Some(text) => text,
            None => {
                let missing = std::fs::symlink_metadata(&path)
                    .err()
                    .is_some_and(|err| err.kind() == std::io::ErrorKind::NotFound);
                if missing {
                    if let Err(err) = write_private(&path, DEFAULT_CONFIG.as_bytes(), true) {
                        eprintln!("halo: could not write {}: {err}", path.display());
                    }
                } else {
                    eprintln!("halo: {}: not a readable regular config file", path.display());
                }
                let mut cfg = Config::default();
                cfg.sanitize();
                return cfg;
            }
        };
        let mut cfg = match toml::from_str(&text) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("halo: {}: {err}", path.display());
                Config::default()
            }
        };
        cfg.sanitize();
        cfg
    }

    fn sanitize(&mut self) {
        self.general.window_width = self.general.window_width.clamp(400, 4096);
        self.general.window_height = self.general.window_height.clamp(300, 4096);
        self.general.top_margin = self.general.top_margin.clamp(0, 400);
        self.general.bar_height = self.general.bar_height.clamp(24, 160);
        if !self.general.transparency.is_finite() {
            self.general.transparency = General::default().transparency;
        }
        self.general.transparency = self.general.transparency.clamp(0.0, 1.0);
        if self.general.font_family.trim().is_empty() {
            self.general.font_family = General::default().font_family;
        }
        self.launcher.width = self.launcher.width.clamp(320, 2000);
        self.launcher.max_items = self.launcher.max_items.clamp(1, 32);
        self.launcher.history_limit = self.launcher.history_limit.clamp(1, 5000);
        self.notifications.width = self.notifications.width.clamp(280, 2000);
        self.notifications.preview_ms = self.notifications.preview_ms.clamp(500, 60_000);
        self.notifications.history_limit = self.notifications.history_limit.clamp(1, 200);
        if !self.general.web_search.contains("{}") {
            self.general.web_search.push_str("{}");
        }
    }
}

pub const DEFAULT_CONFIG: &str = r#"# Halo configuration.
# Edit and restart the daemon to apply changes.

[general]
# Output name to place the island on (e.g. "DP-1"). Empty = first output.
monitor = ""
# Transparent layer surface size; the pill is centred inside it.
window_width = 660
window_height = 500
# Distance from the top edge of the screen, and height of the pill's top bar.
top_margin = 18
bar_height = 44
# Enable animations.
motion = true
# Keep the compositor blur behind the translucent island (false = opaque).
blur = true
# Island background transparency, 0.0 (opaque) to 1.0 (fully transparent).
transparency = 0.10
# Font family used with fontconfig when font_regular/font_bold are empty.
font_family = "Maple Mono NL NF CN"
# Explicit font files; leave empty to resolve font_family with fc-match.
font_regular = ""
font_bold = ""
# Emoji font family (fontconfig).
font_emoji = "Noto Color Emoji"
# URL template for web search; "{}" is replaced with the query.
web_search = "https://www.google.com/search?q={}"
# Terminal used for terminal applications.
terminal = "foot"

[launcher]
width = 620
# Maximum number of result rows shown at once.
max_items = 6
history_limit = 500

[notifications]
# How long a notification preview stays visible, in milliseconds.
preview_ms = 4200
history_limit = 20
# Shared compact width for hover, notifications and tray; media can shrink
# around its artwork down to the 340 px minimum.
width = 424
"#;

/// Create or validate a user-private directory (0700, owned by this uid,
/// never following a symlink at the final component). State files such as
/// clipboard history, notification image downloads and MPD artwork live here.
pub fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    if path.as_os_str().is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "empty directory path",
        ));
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(path)?;
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.uid() != uid() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "private directory is not owned by this user",
        ));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Write a private file atomically replacing any existing file: parent
/// directories are user-private, existing symlinks are refused with
/// O_NOFOLLOW, and new files are created 0600. Overwrites write a sibling
/// temporary file and rename it over the target so a crash can never leave a
/// truncated clipboard/frecency file behind.
pub fn write_private(path: &Path, data: &[u8], create_new: bool) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        ensure_private_dir(parent)?;
    }
    let open_new = |p: &Path| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let mut file = options.open(p)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(data)?;
        file.flush()?;
        file.sync_all().ok();
        Ok::<(), std::io::Error>(())
    };
    if create_new {
        return open_new(path);
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::IsADirectory,
                "refusing to replace a directory",
            ));
        }
    }
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = match parent {
        Some(parent) => parent.join(format!(".{}.{}.{}.tmp", path.file_name().and_then(|n| n.to_str()).unwrap_or("state"), std::process::id(), seq)),
        None => PathBuf::from(format!(".halo.{}.{}.tmp", std::process::id(), seq)),
    };
    match open_new(&tmp).and_then(|_| std::fs::rename(&tmp, path)) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            Err(err)
        }
    }
}

/// Read a bounded regular file without ever blocking on a FIFO or device.
/// Opening with O_NONBLOCK lets a raced special file be rejected safely, then
/// the opened descriptor is re-checked and read with a hard byte limit.
pub fn read_regular(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    Some(buf)
}

pub fn read_regular_text(path: &Path, max_bytes: u64) -> Option<String> {
    String::from_utf8(read_regular(path, max_bytes)?).ok()
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| home().join(".config"))
        .join("halo")
}

pub fn config_path() -> PathBuf {
    config_dir().join("configuration.toml")
}

pub fn uid() -> u32 {
    // SAFETY: getuid() is always safe and has no preconditions.
    unsafe { libc::getuid() }
}

pub fn home() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(home);
    }
    let mut buf = vec![0u8; 4096];
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            uid(),
            &mut pwd,
            buf.as_mut_ptr() as *mut libc::c_char,
            buf.len(),
            &mut result,
        )
    };
    if rc == 0 && !result.is_null() && !pwd.pw_dir.is_null() {
        let dir = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) };
        if let Ok(dir) = dir.to_str() {
            if !dir.is_empty() {
                return PathBuf::from(dir);
            }
        }
    }
    PathBuf::from("/")
}

pub fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/state"))
        .join("halo")
}

pub fn runtime_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty()) {
        return PathBuf::from(dir);
    }
    let uid = uid();
    let standard = PathBuf::from(format!("/run/user/{uid}"));
    if standard.is_dir() {
        return standard;
    }
    state_dir().join("run")
}

pub fn ipc_socket() -> PathBuf {
    runtime_dir().join("halo.sock")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_template_parses() {
        let cfg: Config = toml::from_str(DEFAULT_CONFIG).expect("default config parses");
        let defaults = Config::default();
        assert_eq!(cfg.general.window_width, defaults.general.window_width);
        assert_eq!(cfg.general.bar_height, defaults.general.bar_height);
        assert_eq!(cfg.general.blur, defaults.general.blur);
        assert!((cfg.general.transparency - defaults.general.transparency).abs() < 1e-6);
        assert_eq!(cfg.general.monitor, defaults.general.monitor);
        assert_eq!(cfg.launcher.max_items, defaults.launcher.max_items);
        assert_eq!(cfg.notifications.preview_ms, defaults.notifications.preview_ms);
        assert_eq!(cfg.notifications.width, defaults.notifications.width);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("halo-test-{}-{}-{n}", tag, std::process::id()))
    }

    #[test]
    fn private_state_files_are_atomic_and_private() {
        let base = temp_dir("state");
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("nested");
        let path = dir.join("state.json");
        write_private(&path, b"one", false).unwrap();
        assert_eq!(read_regular(&path, 64).unwrap(), b"one");
        let file_meta = std::fs::symlink_metadata(&path).unwrap();
        assert_eq!(file_meta.mode() & 0o777, 0o600);
        let dir_meta = std::fs::symlink_metadata(&dir).unwrap();
        assert_eq!(dir_meta.mode() & 0o777, 0o700);
        // Overwrite is atomic replace and keeps permissions.
        write_private(&path, b"two", false).unwrap();
        assert_eq!(read_regular(&path, 64).unwrap(), b"two");
        assert_eq!(std::fs::symlink_metadata(&path).unwrap().mode() & 0o777, 0o600);
        // create_new refuses to clobber.
        assert!(write_private(&path, b"three", true).is_err());
        assert_eq!(read_regular(&path, 64).unwrap(), b"two");

        // A pre-planted symlink is replaced, never followed.
        let target = base.join("target");
        std::fs::write(&target, b"safe").unwrap();
        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        write_private(&link, b"private", false).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"safe");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_file());
        assert_eq!(read_regular(&link, 64).unwrap(), b"private");

        // Bounded reads reject oversize files.
        assert!(read_regular(&path, 1).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn transparency_is_clamped() {
        let mut cfg = Config::default();
        cfg.general.transparency = 4.0;
        cfg.sanitize();
        assert_eq!(cfg.general.transparency, 1.0);
        cfg.general.transparency = f32::NAN;
        cfg.sanitize();
        assert!(cfg.general.transparency.is_finite());
        assert!((0.0..=1.0).contains(&cfg.general.transparency));
        cfg.general.transparency = -1.0;
        cfg.sanitize();
        assert_eq!(cfg.general.transparency, 0.0);
    }

    #[test]
    fn regular_read_rejects_fifo() {
        let base = temp_dir("fifo");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let fifo = base.join("fifo");
        let cpath = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
        assert!(read_regular(&fifo, 1024).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
