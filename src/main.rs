mod config;
mod gl;
mod hyprland;
mod icons;
mod images;
mod ipc;
/// Read an environment flag once and cache it for the process lifetime.
/// These flags are diagnostic switches; hot render/input paths must not
/// allocate an `OsString` through `std::env::var_os` on every frame.
#[macro_export]
macro_rules! env_cached {
    ($name:literal) => {{
        static VALUE: std::sync::OnceLock<Option<std::ffi::OsString>> = std::sync::OnceLock::new();
        VALUE.get_or_init(|| std::env::var_os($name))
    }};
}

mod launcher;
mod media;
mod notifications;
mod palette;
mod render;
mod state;
mod text;
mod theme;
mod tray;
mod volume;
mod wallpaper;
mod wayland;

use std::sync::Arc;
use std::time::Duration;

use notifications::Notification;
use media::{MpdState, MprisState};
use hyprland::HyprEvent;
use tray::TrayEvent;
use volume::VolumeState;

pub enum AppEvent {
    Notification(Notification),
    NotificationRemoved(u32),
    Mpd(MpdState),
    Mpris(MprisState),
    Volume(VolumeState),
    Hypr(HyprEvent),
    Tray(TrayEvent),
    Theme,
    Ipc(String),
    Paste(String),
    Clipboard(Vec<u8>),
    WallpaperThumb {
        path: String,
        image: Arc<images::DecodedImage>,
    },
    LauncherData {
        apps: Vec<launcher::AppEntry>,
        frecency: std::collections::HashMap<String, launcher::Frecency>,
    },
    IconIndex(std::collections::HashMap<String, std::path::PathBuf>),
    PreloadedIcons(Vec<(String, u32, Arc<images::DecodedImage>)>),
    ImageLoaded {
        name: String,
        target: u32,
        image: Option<Arc<images::DecodedImage>>,
    },
    Tick,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() && args[0] != "--daemon" {
        let command = args.join(" ");
        if let Err(err) = ipc::send(&command) {
            eprintln!("halo: {err}");
            std::process::exit(1);
        }
        return;
    }
    // Many background service threads are spawned; a single glibc arena avoids
    // reserving per-thread heap arenas and trims freed startup buffers.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
    }
    if let Err(err) = wayland::run() {
        eprintln!("halo: {err}");
        std::process::exit(1);
    }
}

pub fn start_theme_watch(tx: calloop::channel::Sender<AppEvent>) {
    use notify::{RecursiveMode, Watcher};
    let dir = config::home().join(".cache/iris");
    let (ntx, nrx) = std::sync::mpsc::channel();
    let mut watcher = match notify::recommended_watcher(move |event| {
        let _ = ntx.send(event);
    }) {
        Ok(watcher) => watcher,
        Err(err) => {
            notifications::log(&format!("theme watcher unavailable: {err}"));
            return;
        }
    };
    if let Err(err) = watcher.watch(&dir, RecursiveMode::NonRecursive) {
        notifications::log(&format!("theme watch {}: {err}", dir.display()));
        return;
    }
    std::thread::Builder::new()
        .name("theme-watch".into())
        .spawn(move || {
            let _keep = watcher;
            while let Ok(Ok(event)) = nrx.recv() {
                // Ignore access/close events: reading the palette would
                // otherwise re-trigger the watcher in a tight reload loop.
                let changed = event.kind.is_modify()
                    || event.kind.is_create()
                    || event.kind.is_remove();
                let hit = changed
                    && event
                        .paths
                        .iter()
                        .any(|path| path.file_name().and_then(|n| n.to_str()) == Some("colors.json"));
                if hit {
                    // iris writes colors.json first and the generated Qt palette
                    // shortly after. Wait only until the Qt file catches up
                    // instead of sleeping a fixed debounce interval on every
                    // theme change.
                    let json = dir.join("colors.json");
                    let qml = dir.join("colors-quickshell.qml");
                    let json_modified = std::fs::metadata(&json)
                        .and_then(|m| m.modified())
                        .ok();
                    let started = std::time::Instant::now();
                    while started.elapsed() < Duration::from_millis(40) {
                        let qml_modified = std::fs::metadata(&qml)
                            .and_then(|m| m.modified())
                            .ok();
                        let ready = match (json_modified, qml_modified) {
                            (Some(j), Some(q)) => q >= j,
                            (Some(_), None) => false,
                            (None, _) => true,
                        };
                        if ready {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    while nrx.try_recv().is_ok() {}
                    if tx.send(AppEvent::Theme).is_err() {
                        break;
                    }
                }
            }
        })
        .ok();
}

fn decode_base64(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &byte in input {
        let value = match byte {
            b'A'..=b'Z' => (byte - b'A') as u32,
            b'a'..=b'z' => (byte - b'a') as u32 + 26,
            b'0'..=b'9' => (byte - b'0') as u32 + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => continue,
        };
        acc = (acc << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

/// Spawn a long-lived application in its own session and process group, with
/// no inherited terminal or standard streams. Closing or restarting Halo then
/// cannot deliver SIGHUP or process-group signals to apps it launched.
pub fn spawn_detached(command: &mut std::process::Command) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = command.spawn()?;
    let _ = std::thread::Builder::new()
        .name("child-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

pub fn start_clipboard_watch(tx: calloop::channel::Sender<AppEvent>) {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let lock = config::runtime_dir().join("halo-clip.lock");
    let lock = lock.to_string_lossy().into_owned();
    let mut command = Command::new("wl-paste");
    command.args([
            "--watch",
            "sh",
            "-c",
            "exec 9>\"$1\"; flock 9; printf '\\0'; base64 -w0; printf '\\0'",
            "sh",
            &lock,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let child = command.spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(_) => return,
    };
    let Some(mut stdout) = child.stdout.take() else {
        return;
    };
    std::thread::Builder::new()
        .name("clipboard-watch".into())
        .spawn(move || {
            let mut chunk = [0u8; 4096];
            let mut current: Vec<u8> = Vec::new();
            loop {
                match stdout.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        for &byte in &chunk[..n] {
                            if byte == 0 {
                                while current.last() == Some(&0) {
                                    current.pop();
                                }
                                if !current.is_empty() {
                                    let encoded = std::mem::take(&mut current);
                                    let data = decode_base64(&encoded);
                                    if !data.is_empty()
                                        && tx.send(AppEvent::Clipboard(data)).is_err()
                                    {
                                        let _ = child.kill();
                                        let _ = child.wait();
                                        return;
                                    }
                                }
                            } else if current.len() < 48 * 1024 * 1024 {
                                current.push(byte);
                            }
                        }
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        })
        .ok();
}

pub fn start_services(
    tx: calloop::channel::Sender<AppEvent>,
    cfg: &config::Config,
) -> Arc<notifications::NotifShared> {
    let notif = notifications::start(tx.clone(), cfg.notifications.history_limit);
    hyprland::start(tx.clone());
    media::mpd_start(tx.clone());
    media::mpris_start(tx.clone());
    volume::start(tx.clone());
    tray::start(tx.clone());
    start_theme_watch(tx.clone());
    start_clipboard_watch(tx.clone());
    wallpaper::preload_cached(tx.clone());
    // Walk the app list and icon tree and pre-decode the app icons off the UI
    // thread while Wayland and fonts are still starting, so opening the
    // launcher neither scans nor decodes synchronously.
    {
        let tx = tx.clone();
        let _ = std::thread::Builder::new()
            .name("launcher-scan".into())
            .spawn(move || {
                let apps = launcher::scan_apps();
                let frecency = launcher::load_frecency();
                let mut seen = std::collections::HashSet::new();
                let icon_names: Vec<String> = apps
                    .iter()
                    .filter(|app| !app.icon.is_empty() && seen.insert(app.icon.clone()))
                    .map(|app| app.icon.clone())
                    .collect();
                let _ = tx.send(AppEvent::LauncherData { apps, frecency });
                let index = images::build_index();
                let icon_paths: Vec<(String, std::path::PathBuf)> = icon_names
                    .into_iter()
                    .filter_map(|name| index.get(&name).map(|path| (name, path.clone())))
                    .collect();
                let _ = tx.send(AppEvent::IconIndex(index));
                let mut preloaded = Vec::with_capacity(icon_paths.len());
                for (name, path) in icon_paths {
                    if let Some(image) = images::load_image(&path, 28) {
                        preloaded.push((name, 28, Arc::new(image)));
                    }
                }
                let _ = tx.send(AppEvent::PreloadedIcons(preloaded));
                unsafe { libc::malloc_trim(0); }
            });
    }
    notif
}

#[cfg(test)]
mod tests {
    #[test]
    fn detached_child_starts_new_session() {
        let path = std::env::temp_dir().join(format!(
            "halo-detach-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut cmd = std::process::Command::new("sh");
        cmd.args([
            "-c",
            &format!("echo $$ > '{}'; exec sleep 5", path.display()),
        ]);
        crate::spawn_detached(&mut cmd).expect("spawn detached");
        let mut pid = String::new();
        for _ in 0..100 {
            if let Ok(text) = std::fs::read_to_string(&path) {
                pid = text.trim().to_string();
                if !pid.is_empty() {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&path);
        assert!(!pid.is_empty(), "child did not start");
        let pid: i32 = pid.parse().expect("pid");
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("proc stat");
        let after = stat.rsplit_once(')').expect("stat fields").1;
        let fields: Vec<&str> = after.split_whitespace().collect();
        let session: i32 = fields[3].parse().expect("session id");
        assert_eq!(session, pid, "child was not detached into its own session");
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
}
