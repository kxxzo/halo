use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use calloop::channel::Sender;
use zbus::zvariant::OwnedValue;

use crate::images::{decode_path_uri, file_image_dimensions, valid_dimensions, DecodedImage};
use crate::AppEvent;

const MAX_TEXT_CHARS: usize = 16_384;
const MAX_SUMMARY_CHARS: usize = 2048;
const MAX_NAME_CHARS: usize = 256;
const MAX_URL_CHARS: usize = 4096;
const MAX_ACTIONS: usize = 16;
const MAX_EXPIRE_MS: i64 = 86_400_000;

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => text[..end].to_string(),
        None => text.to_string(),
    }
}

#[derive(Clone, Debug)]
pub enum ImageRef {
    Path(String),
    Data(Arc<DecodedImage>),
}

#[derive(Clone, Debug)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub icon: Option<ImageRef>,
    pub attachment: Option<ImageRef>,
    pub actions: Vec<(String, String)>,
    pub desktop_entry: String,
    pub urgency: u8,
    pub attachment_dims: Option<(u32, u32)>,
    /// URL to open when the attachment is clicked. Local files leave this
    /// empty and are opened from their path instead.
    pub open_target: Option<String>,
    /// Halo receive time in Unix milliseconds. The freedesktop notification
    /// protocol has no sender-provided timestamp, so this is the earliest
    /// available time (0 for entries without one).
    pub received_at: i64,
    expiry_token: u64,
}

/// Format a stored Unix-millisecond timestamp in local time. Same-day values
/// show time only; older values include the date. Returns an empty string for
/// an invalid timestamp so callers can omit the field entirely.
pub fn format_received_time(ms: i64, prefix: &str) -> String {
    use chrono::TimeZone;
    if ms <= 0 {
        return String::new();
    }
    let Some(dt) = chrono::Local.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    let now = chrono::Local::now();
    let fmt = if dt.date_naive() == now.date_naive() {
        "%H:%M"
    } else {
        "%d %b %H:%M"
    };
    format!("{}{}", prefix, dt.format(fmt))
}

pub struct NotifShared {
    pub items: Mutex<Vec<Notification>>,
    next_id: AtomicU32,
    expiry_seq: AtomicU64,
    expiry_tx: mpsc::Sender<(Instant, u32, u64)>,
    pub conn: OnceLock<zbus::blocking::Connection>,
    pub tx: Sender<AppEvent>,
    pub limit: usize,
}

impl NotifShared {
    pub fn new(tx: Sender<AppEvent>, limit: usize) -> Arc<Self> {
        let (expiry_tx, expiry_rx) = mpsc::channel::<(Instant, u32, u64)>();
        let shared = Arc::new(Self {
            items: Mutex::new(Vec::new()),
            next_id: AtomicU32::new(1),
            expiry_seq: AtomicU64::new(1),
            expiry_tx,
            conn: OnceLock::new(),
            tx,
            limit,
        });
        // One worker handles every expiry deadline instead of spawning a
        // sleeping thread per notification (a spammed notification could
        // otherwise exhaust threads/memory).
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("notif-expiry".into())
            .spawn(move || {
                let mut pending: Vec<(Instant, u32, u64)> = Vec::new();
                loop {
                    while let Ok(item) = expiry_rx.try_recv() {
                        pending.push(item);
                    }
                    // Notifications are capped in `items`; drop deadlines for
                    // notifications that were replaced/dismissed/evicted so a
                    // stream of long-timeout notifications cannot grow this
                    // list without bound for up to 24 hours.
                    if pending.len() > 32 {
                        let items = worker.items.lock().unwrap();
                        pending.retain(|(_, id, token)| {
                            items.iter().any(|n| n.id == *id && n.expiry_token == *token)
                        });
                    }
                    let now = Instant::now();
                    let mut next_deadline: Option<Instant> = None;
                    let mut i = 0;
                    while i < pending.len() {
                        if pending[i].0 <= now {
                            let (_, id, token) = pending.swap_remove(i);
                            worker.expire(id, token);
                        } else {
                            next_deadline = Some(
                                next_deadline.map_or(pending[i].0, |d| d.min(pending[i].0)),
                            );
                            i += 1;
                        }
                    }
                    let wait = next_deadline
                        .map(|deadline| deadline.saturating_duration_since(Instant::now()))
                        .unwrap_or(Duration::from_secs(3600));
                    match expiry_rx.recv_timeout(wait) {
                        Ok(item) => pending.push(item),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .ok();
        shared
    }

    fn expire(&self, id: u32, token: u64) {
        let removed = {
            let mut items = self.items.lock().unwrap();
            items
                .iter()
                .position(|n| n.id == id && n.expiry_token == token)
                .map(|pos| items.remove(pos))
        };
        if removed.is_some() {
            self.emit_closed(id, 2);
            let _ = self.tx.send(AppEvent::NotificationRemoved(id));
        }
    }

    fn schedule_expiry(&self, id: u32, timeout_ms: i32, token: u64) {
        if timeout_ms <= 0 || token == 0 {
            return;
        }
        let ms = (timeout_ms as i64).clamp(1, MAX_EXPIRE_MS) as u64;
        let deadline = Instant::now() + Duration::from_millis(ms);
        let _ = self.expiry_tx.send((deadline, id, token));
    }

    pub fn snapshot(&self) -> Vec<Notification> {
        self.items.lock().unwrap().clone()
    }

    pub fn dismiss(&self, id: u32) {
        let removed = {
            let mut items = self.items.lock().unwrap();
            let pos = items.iter().position(|n| n.id == id);
            pos.map(|p| items.remove(p))
        };
        if removed.is_some() {
            self.emit_closed(id, 2);
            let _ = self.tx.send(AppEvent::NotificationRemoved(id));
        }
    }

    pub fn clear(&self) {
        let ids: Vec<u32> = {
            let mut items = self.items.lock().unwrap();
            let ids = items.iter().map(|n| n.id).collect();
            items.clear();
            ids
        };
        for id in ids {
            self.emit_closed(id, 2);
            let _ = self.tx.send(AppEvent::NotificationRemoved(id));
        }
    }

    pub fn emit_closed(&self, id: u32, reason: u32) {
        if let Some(conn) = self.conn.get() {
            let _ = conn.emit_signal(
                None::<&str>,
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "NotificationClosed",
                &(id, reason),
            );
        }
    }

    pub fn emit_action(&self, id: u32, action: &str) {
        if let Some(conn) = self.conn.get() {
            let _ = conn.emit_signal(
                None::<&str>,
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "ActionInvoked",
                &(id, action),
            );
        }
    }
}

struct NotificationService {
    shared: Arc<NotifShared>,
}

fn clean_markup(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for c in input.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

fn hint_string(hints: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    hints
        .get(key)
        .and_then(|v| v.downcast_ref::<String>().ok())
        .or_else(|| {
            hints
                .get(key)
                .and_then(|v| v.downcast_ref::<&str>().ok().map(|s| s.to_string()))
        })
}

fn hint_u8(hints: &HashMap<String, OwnedValue>, key: &str) -> Option<u8> {
    hints.get(key).and_then(|v| v.downcast_ref::<u8>().ok())
}

fn decode_image_data(hints: &HashMap<String, OwnedValue>) -> Option<Arc<DecodedImage>> {
    let value = hints.get("image-data").or_else(|| hints.get("image_data"))?;
    // Modern signature: (iiibiiay)
    if let Ok((w, h, stride, has_alpha, _bits, _channels, data)) =
        value.downcast_ref::<(i32, i32, i32, bool, i32, i32, Vec<u8>)>()
    {
        return decode_pixels(w, h, stride, has_alpha, &data);
    }
    // Legacy icon_data: (iiibiiay) with five leading fields.
    if let Ok((w, h, stride, has_alpha, _bits, data)) =
        value.downcast_ref::<(i32, i32, i32, bool, i32, Vec<u8>)>()
    {
        return decode_pixels(w, h, stride, has_alpha, &data);
    }
    None
}

fn decode_pixels(
    width: i32,
    height: i32,
    stride: i32,
    has_alpha: bool,
    data: &[u8],
) -> Option<Arc<DecodedImage>> {
    if width <= 0 || height <= 0 || stride <= 0 {
        return None;
    }
    let (width, height, stride) = (width as u32, height as u32, stride as usize);
    if !valid_dimensions(width, height) {
        return None;
    }
    let (w, h) = (width as usize, height as usize);
    let row_bytes = w.checked_mul(4)?;
    if stride < row_bytes {
        return None;
    }
    let total = stride.checked_mul(h)?;
    if total > data.len() {
        return None;
    }
    let pixels = w.checked_mul(h)?;
    let mut out = Vec::with_capacity(pixels.checked_mul(4)?);
    for y in 0..h {
        let row = &data[y * stride..y * stride + row_bytes];
        for px in row.chunks_exact(4) {
            let a = if has_alpha { px[0] } else { 255 };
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
    }
    Some(Arc::new(DecodedImage {
        width,
        height,
        data: out,
    }))
}

fn is_remote(path: &str) -> bool {
    path.starts_with("http://") || path.starts_with("https://")
}

fn notification_cache_dir() -> PathBuf {
    crate::config::state_dir().join("notification-images")
}

fn url_hash(url: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut hasher);
    hasher.finish()
}

fn prune_notification_cache(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !matches!(path.extension().and_then(|e| e.to_str()), Some("img") | Some("tmp")) {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    files.sort_by_key(|(modified, _)| *modified);
    let img_count = files
        .iter()
        .filter(|(_, path)| path.extension().and_then(|e| e.to_str()) == Some("img"))
        .count();
    let mut remove = img_count.saturating_sub(keep);
    for (_, path) in files {
        let is_tmp = path.extension().and_then(|e| e.to_str()) == Some("tmp");
        if is_tmp || remove > 0 {
            let _ = std::fs::remove_file(path);
            if !is_tmp {
                remove = remove.saturating_sub(1);
            }
        }
    }
}

/// Download a remote notification image (Discord passes attachment URLs via
/// `image-path`) into the notification cache. Runs on the D-Bus notification
/// thread so the render loop never blocks on the network.
fn fetch_remote_image(url: &str) -> Option<PathBuf> {
    let dir = notification_cache_dir();
    crate::config::ensure_private_dir(&dir).ok()?;
    let hash = url_hash(url);
    let dest = dir.join(format!("{hash:016x}.img"));
    if file_image_dimensions(&dest).is_some() {
        return Some(dest);
    }
    let tmp = dir.join(format!("{hash:016x}.{}.tmp", std::process::id()));
    let status = Command::new("curl")
        .args([
            "-fsSL",
            "--proto",
            "=http,https",
            "--proto-redir",
            "=http,https",
            "--max-redirs",
            "3",
            "--connect-timeout",
            "1",
            "--max-time",
            "3",
            "--max-filesize",
            "16777216",
            "-o",
        ])
        .arg(&tmp)
        .arg("--")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let downloaded =
        matches!(status, Ok(s) if s.success()) && file_image_dimensions(&tmp).is_some();
    if downloaded && std::fs::rename(&tmp, &dest).is_ok() {
        prune_notification_cache(&dir, 32);
        return Some(dest);
    }
    let _ = std::fs::remove_file(&tmp);
    None
}

/// Chat notifications normally carry the sender's avatar in `image-path`.
/// Discord picture messages instead put the attachment there while the sender
/// avatar lives in `app_icon`, so use path hints and image geometry to tell
/// the two apart before deciding whether the image is the icon or attachment.
fn looks_like_avatar(
    image: &ImageRef,
    raw: Option<&str>,
    open: Option<&str>,
    app_icon_is_image: bool,
) -> bool {
    match image {
        ImageRef::Data(data) => data.width == data.height && data.width <= 256,
        ImageRef::Path(path) => {
            let raw = open.or(raw).unwrap_or(path);
            let lower = raw.to_ascii_lowercase();
            if lower.contains("/notification-icons/")
                || lower.contains("/avatars/")
                || lower.contains("embed/avatars")
            {
                return true;
            }
            if lower.contains("/attachments/") || lower.contains("/attachment/") {
                return false;
            }
            // Cached avatars are small squares; larger or non-square images are
            // message pictures and belong in the attachment slot.
            let local = decode_path_uri(path);
            let dims = file_image_dimensions(Path::new(&local));
            if let Some((w, h)) = dims {
                if w != h || w > 256 || h > 256 {
                    return false;
                }
            }
            if is_remote(raw) {
                // A separate image in `app_icon` is the sender's avatar, so the
                // remote image in `image-path` is a message attachment.
                return !app_icon_is_image;
            }
            if !raw.contains('/') && !raw.starts_with("file:") {
                return true;
            }
            // Local small square: avatar unless the app icon already holds one.
            dims.is_some() && !app_icon_is_image
        }
    }
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationService {
    fn get_capabilities(&self) -> Vec<String> {
        vec![
            "body".to_string(),
            "actions".to_string(),
            "icon-static".to_string(),
        ]
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let id = if replaces_id != 0 {
            self.shared.dismiss(replaces_id);
            replaces_id
        } else {
            self.shared.next_id.fetch_add(1, Ordering::Relaxed)
        };
        let app_name = truncate_chars(&app_name, MAX_NAME_CHARS);
        let app_icon = truncate_chars(&app_icon, MAX_URL_CHARS);
        let summary = truncate_chars(&summary, MAX_SUMMARY_CHARS);
        let body = truncate_chars(&body, MAX_TEXT_CHARS);
        let desktop_entry = truncate_chars(
            &hint_string(&hints, "desktop-entry").unwrap_or_default(),
            MAX_NAME_CHARS,
        );
        let category = truncate_chars(
            &hint_string(&hints, "category").unwrap_or_default(),
            128,
        );
        let is_chat_category = category.starts_with("im.") || category.starts_with("call.");
        let raw_image_path = hint_string(&hints, "image-path")
            .or_else(|| hint_string(&hints, "image_path"))
            .map(|path| truncate_chars(&path, MAX_URL_CHARS))
            .filter(|s| !s.is_empty());
        let image_is_theme_icon = raw_image_path
            .as_deref()
            .map(|p| !p.contains('/') && !p.starts_with("file:") && !is_remote(p))
            .unwrap_or(false);
        let mut open_target = None;
        let image_ref = if let Some(data) = decode_image_data(&hints) {
            Some(ImageRef::Data(data))
        } else if let Some(raw) = raw_image_path.as_deref() {
            if is_remote(raw) {
                fetch_remote_image(raw).map(|local| {
                    open_target = Some(raw.to_string());
                    ImageRef::Path(local.to_string_lossy().into_owned())
                })
            } else {
                Some(ImageRef::Path(raw.to_string()))
            }
        } else {
            None
        };
        let app_icon_ref = if app_icon.is_empty() {
            None
        } else if is_remote(&app_icon) {
            fetch_remote_image(&app_icon).map(|local| ImageRef::Path(local.to_string_lossy().into_owned()))
        } else {
            Some(ImageRef::Path(app_icon.clone()))
        };
        let app_icon_is_image = !app_icon.is_empty()
            && (app_icon.starts_with('/')
                || app_icon.starts_with("file:")
                || is_remote(&app_icon)
                || app_icon.contains('/'));
        let is_avatar = is_chat_category
            && image_ref
                .as_ref()
                .map(|image| {
                    looks_like_avatar(
                        image,
                        raw_image_path.as_deref(),
                        open_target.as_deref(),
                        app_icon_is_image,
                    )
                })
                .unwrap_or(false);

        let icon = if is_avatar {
            image_ref.clone().or_else(|| app_icon_ref.clone())
        } else if app_icon_ref.is_some() {
            app_icon_ref
        } else if image_is_theme_icon {
            raw_image_path.clone().map(ImageRef::Path)
        } else if !desktop_entry.is_empty() {
            Some(ImageRef::Path(desktop_entry.clone()))
        } else {
            None
        };

        let attachment = if !is_avatar && !image_is_theme_icon {
            image_ref
        } else {
            None
        };

        let action_pairs: Vec<(String, String)> = actions
            .chunks(2)
            .filter_map(|pair| {
                if pair.len() == 2 {
                    Some((
                        truncate_chars(&pair[0], MAX_NAME_CHARS),
                        truncate_chars(&pair[1], MAX_NAME_CHARS),
                    ))
                } else {
                    None
                }
            })
            .take(MAX_ACTIONS)
            .collect();

        let attachment_dims = attachment.as_ref().and_then(|image| match image {
            ImageRef::Data(data) => Some((data.width, data.height)),
            ImageRef::Path(path) => {
                let clean = decode_path_uri(path);
                file_image_dimensions(Path::new(&clean))
            }
        });
        let expiry_token = if expire_timeout > 0 {
            self.shared.expiry_seq.fetch_add(1, Ordering::Relaxed)
        } else {
            0
        };
        let received_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let notification = Notification {
            id,
            app_name,
            app_icon,
            summary: clean_markup(&summary),
            body: clean_markup(&body),
            icon,
            attachment,
            actions: action_pairs,
            desktop_entry,
            urgency: hint_u8(&hints, "urgency").unwrap_or(1),
            attachment_dims,
            open_target,
            received_at,
            expiry_token,
        };

        {
            let mut items = self.shared.items.lock().unwrap();
            items.retain(|n| n.id != id);
            items.insert(0, notification.clone());
            items.truncate(self.shared.limit);
        }
        let _ = self.shared.tx.send(AppEvent::Notification(notification));
        self.shared.schedule_expiry(id, expire_timeout, expiry_token);
        id
    }

    fn close_notification(&self, id: u32) {
        self.shared.dismiss(id);
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        (
            "halo".to_string(),
            "kxxzo".to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
            "1.2".to_string(),
        )
    }
}

pub fn start(tx: Sender<AppEvent>, limit: usize) -> Arc<NotifShared> {
    let shared = NotifShared::new(tx, limit);
    let service = NotificationService {
        shared: shared.clone(),
    };
    let shared_thread = shared.clone();
    std::thread::Builder::new()
        .name("notifications-dbus".into())
        .spawn(move || {
            let result = zbus::blocking::connection::Builder::session()
                .and_then(|b| b.name("org.freedesktop.Notifications"))
                .and_then(|b| b.serve_at("/org/freedesktop/Notifications", service))
                .and_then(|b| b.build());
            match result {
                Ok(conn) => {
                    let _ = shared_thread.conn.set(conn);
                    log("notification server registered on org.freedesktop.Notifications");
                    loop {
                        std::thread::park();
                    }
                }
                Err(err) => {
                    log(&format!("notification server unavailable: {err}"));
                }
            }
        })
        .ok();
    shared
}

pub fn log(message: &str) {
    eprintln!("halo: {message}");
}
