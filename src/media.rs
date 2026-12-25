use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use calloop::channel::Sender;
use zbus::blocking::Connection;
use zbus::zvariant::OwnedValue;

use crate::AppEvent;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MpdState {
    pub connected: bool,
    pub active: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: String,
    pub length: f64,
    pub position: f64,
    pub volume: i32,
    pub playlist_length: i32,
    pub song_index: i32,
    pub repeat: bool,
    pub song_id: String,
    pub stopped: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MprisState {
    pub bus_name: String,
    pub active: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub art_url: String,
    pub length: f64,
    pub position: f64,
    pub track_id: String,
    pub can_seek: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_toggle: bool,
}

fn mpd_socket() -> PathBuf {
    crate::config::runtime_dir().join("mpd/socket")
}

fn cap_chars(text: String, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => text[..end].to_string(),
        None => text,
    }
}

const MAX_MPD_LINE_BYTES: usize = 64 * 1024;
const MAX_MPD_LINES: usize = 4096;
const MAX_MEDIA_SECONDS: f64 = 1.0e9;

/// Parse a media duration/position from untrusted player metadata. Reject
/// NaN/infinity/negative values so they never reach the progress animation
/// (where they would cause NaN geometry and loops/panics in the renderer).
fn parse_seconds(value: &str) -> Option<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.min(MAX_MEDIA_SECONDS))
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

struct MpdConnection {
    reader: BufReader<Box<dyn ReadWrite>>,
}

impl MpdConnection {
    fn connect() -> Option<Self> {
        let timeout = Some(Duration::from_millis(1200));
        // Prefer the Unix socket when MPD is configured for one, but many
        // setups (including rmpc's default config) only listen on the
        // localhost TCP socket.
        let stream: Box<dyn ReadWrite> = match UnixStream::connect(mpd_socket()) {
            Ok(stream) => {
                stream.set_read_timeout(timeout).ok();
                Box::new(stream)
            }
            Err(_) => {
                let addr: SocketAddr = ([127, 0, 0, 1], 6600).into();
                let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(800)).ok()?;
                stream.set_read_timeout(timeout).ok();
                Box::new(stream)
            }
        };
        let reader = BufReader::new(stream);
        Some(Self { reader })
    }

    fn read_limited_line(&mut self, limit: usize) -> Option<String> {
        let mut line = Vec::new();
        loop {
            let buf = self.reader.fill_buf().ok()?;
            if buf.is_empty() {
                if line.is_empty() {
                    return None;
                }
                break;
            }
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                if line.len() + pos + 1 > limit {
                    return None;
                }
                line.extend_from_slice(&buf[..=pos]);
                self.reader.consume(pos + 1);
                break;
            }
            let n = buf.len();
            if line.len() + n > limit {
                return None;
            }
            line.extend_from_slice(buf);
            self.reader.consume(n);
        }
        if line.last() == Some(&b'\n') {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
        }
        Some(String::from_utf8_lossy(&line).into_owned())
    }

    fn command(&mut self, command: &str) -> Option<Vec<String>> {
        {
            let stream = self.reader.get_mut();
            stream.write_all(command.as_bytes()).ok()?;
            stream.write_all(b"\n").ok()?;
            stream.flush().ok()?;
        }
        let mut lines = Vec::new();
        let mut total_bytes = 0usize;
        loop {
            let line = self.read_limited_line(MAX_MPD_LINE_BYTES)?;
            total_bytes += line.len();
            if lines.len() >= MAX_MPD_LINES || total_bytes > 1024 * 1024 {
                return None;
            }
            if line == "OK" {
                return Some(lines);
            }
            if line.starts_with("ACK") {
                return None;
            }
            lines.push(line);
        }
    }
}

fn parse_pairs(lines: &[String]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(": ") {
            if k == "Artist" && map.contains_key(k) {
                let old = map.get(k).cloned().unwrap_or_default();
                map.insert(k.to_string(), format!("{old}, {v}"));
            } else {
                map.entry(k.to_string()).or_insert_with(|| v.to_string());
            }
        }
    }
    map
}

fn mpd_poll(conn: &mut MpdConnection, previous: &MpdState) -> Option<MpdState> {
    let status_lines = conn.command("status")?;
    let current_lines = conn.command("currentsong")?;
    let status = parse_pairs(&status_lines);
    let current = parse_pairs(&current_lines);
    let state = status.get("state").cloned().unwrap_or_else(|| "stop".into());
    let title = current
        .get("Title")
        .cloned()
        .or_else(|| {
            current
                .get("file")
                .map(|f| f.rsplit('/').next().unwrap_or(f).to_string())
        })
        .unwrap_or_default();
    let artist = current
        .get("Artist")
        .or_else(|| current.get("AlbumArtist"))
        .cloned()
        .unwrap_or_default();
    let song_id = current
        .get("Id")
        .or_else(|| status.get("songid"))
        .cloned()
        .unwrap_or_default();
    let mut next = MpdState {
        connected: true,
        active: !title.is_empty() || current.contains_key("file"),
        playing: state == "play",
        title,
        artist,
        album: current.get("Album").cloned().unwrap_or_default(),
        art_url: previous.art_url.clone(),
        length: status
            .get("duration")
            .or_else(|| current.get("duration"))
            .and_then(|v| parse_seconds(v))
            .unwrap_or(0.0),
        position: status
            .get("elapsed")
            .and_then(|v| parse_seconds(v))
            .unwrap_or(0.0),
        volume: status
            .get("volume")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        playlist_length: status
            .get("playlistlength")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        song_index: status
            .get("song")
            .and_then(|v| v.parse().ok())
            .unwrap_or(-1),
        repeat: status.get("repeat").map(|v| v == "1").unwrap_or(false),
        song_id,
        stopped: state == "stop",
    };
    if next.song_id != previous.song_id {
        next.art_url.clear();
    }
    next.title = cap_chars(next.title, 1024);
    next.artist = cap_chars(next.artist, 1024);
    next.album = cap_chars(next.album, 1024);
    next.song_id = cap_chars(next.song_id, 256);
    Some(next)
}

static MPD_CMD_TX: OnceLock<mpsc::Sender<String>> = OnceLock::new();

pub fn mpd_start(tx: Sender<AppEvent>) {
    // Commands share the poller thread and its MPD connection. The UI only
    // enqueues them (never blocks on socket I/O), and a command wakes the
    // poller immediately so play/pause and track changes reconcile promptly.
    let (cmd_tx, cmd_rx) = mpsc::channel::<String>();
    let _ = MPD_CMD_TX.set(cmd_tx);
    std::thread::Builder::new()
        .name("mpd-poller".into())
        .spawn(move || {
            let mut conn: Option<MpdConnection> = None;
            let mut last = MpdState::default();
            let mut art_song = String::new();
            let mut next_poll = Instant::now();
            loop {
                let now = Instant::now();
                if next_poll <= now {
                    if conn.is_none() {
                        conn = MpdConnection::connect();
                    }
                    if let Some(mpd) = conn.as_mut() {
                        match mpd_poll(mpd, &last) {
                            Some(next) => {
                                let mut next = next;
                                if !next.song_id.is_empty() && next.song_id != art_song {
                                    art_song = next.song_id.clone();
                                    // Keep album art in the user's private state
                                    // directory instead of world-writable /tmp. The
                                    // song id comes from the MPD server, so restrict
                                    // it to a conservative filename alphabet.
                                    let art_dir = crate::config::state_dir().join("mpd-art");
                                    if crate::config::ensure_private_dir(&art_dir).is_err() {
                                        next_poll = Instant::now() + Duration::from_millis(500);
                                        continue;
                                    }
                                    let safe_id: String = next
                                        .song_id
                                        .chars()
                                        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                                        .take(48)
                                        .collect();
                                    let safe_id = if safe_id.is_empty() {
                                        "song".to_string()
                                    } else {
                                        safe_id
                                    };
                                    let stamp = SystemTime::now()
                                        .duration_since(UNIX_EPOCH)
                                        .map(|d| d.as_millis())
                                        .unwrap_or(0);
                                    let out_path = art_dir.join(format!("{safe_id}-{stamp}.png"));
                                    let out = out_path.to_string_lossy().into_owned();
                                    let _ = std::fs::remove_file(&out_path);
                                    // Run rmpc on the poller thread so the file is
                                    // complete before the shell tries to decode it
                                    // (and before the image cache records a miss).
                                    let _ = Command::new("rmpc")
                                        .args(["albumart", "--output", &out])
                                        .stdin(std::process::Stdio::null())
                                        .stdout(std::process::Stdio::null())
                                        .stderr(std::process::Stdio::null())
                                        .status();
                                    if crate::images::file_image_dimensions(&out_path).is_some() {
                                        next.art_url = out;
                                        if let Ok(entries) = std::fs::read_dir(&art_dir) {
                                            for entry in entries.flatten() {
                                                if entry.path() != out_path {
                                                    let _ = std::fs::remove_file(entry.path());
                                                }
                                            }
                                        }
                                    }
                                }
                                if next != last {
                                    last = next.clone();
                                    let _ = tx.send(AppEvent::Mpd(next));
                                }
                            }
                            None => {
                                conn = None;
                                if last.connected {
                                    last.connected = false;
                                    let _ = tx.send(AppEvent::Mpd(last.clone()));
                                }
                            }
                        }
                    }
                    next_poll = Instant::now() + Duration::from_millis(500);
                    continue;
                }
                let wait = next_poll.saturating_duration_since(now);
                match cmd_rx.recv_timeout(wait) {
                    Ok(cmd) => {
                        let mut cmds = vec![cmd];
                        while let Ok(c) = cmd_rx.try_recv() {
                            cmds.push(c);
                        }
                        if conn.is_none() {
                            conn = MpdConnection::connect();
                        }
                        let mut failed = false;
                        for c in cmds {
                            let Some(mpd) = conn.as_mut() else {
                                failed = true;
                                break;
                            };
                            if mpd.command(&c).is_none() {
                                failed = true;
                                break;
                            }
                        }
                        if failed {
                            conn = None;
                        }
                        // Poll right after executing the command(s).
                        next_poll = Instant::now();
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {}
                }
            }
        })
        .ok();
}

fn mpd_command(command: &str) {
    if let Some(tx) = MPD_CMD_TX.get() {
        let _ = tx.send(command.to_string());
    }
}

pub fn mpd_set_volume(value: i32) {
    mpd_command(&format!("setvol {}", value.clamp(0, 100)));
}

pub fn mpd_toggle(state: &MpdState) {
    let cmd = if state.playing {
        "pause 1"
    } else if state.stopped || !state.active {
        "play"
    } else {
        "pause 0"
    };
    mpd_command(cmd);
}

pub fn mpd_next() {
    mpd_command("next");
}

pub fn mpd_previous() {
    mpd_command("previous");
}

pub fn mpd_seek(fraction: f64, length: f64) {
    let seconds = (fraction.clamp(0.0, 1.0) * length).floor() as i64;
    mpd_command(&format!("seekcur {seconds}"));
}

// ---------------------------------------------------------------------------
// MPRIS

fn variant_string(map: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    let value = map.get(key)?;
    value
        .downcast_ref::<String>()
        .ok()
        .or_else(|| value.downcast_ref::<&str>().ok().map(|s| s.to_string()))
        .or_else(|| value.downcast_ref::<zbus::zvariant::ObjectPath<'_>>().ok().map(|p| p.to_string()))
}

fn variant_bool(map: &HashMap<String, OwnedValue>, key: &str) -> bool {
    map.get(key)
        .and_then(|v| v.downcast_ref::<bool>().ok())
        .unwrap_or(false)
}

fn variant_i64(map: &HashMap<String, OwnedValue>, key: &str) -> i64 {
    map.get(key)
        .and_then(|v| v.downcast_ref::<i64>().ok())
        .unwrap_or(0)
}

fn mpris_players(conn: &Connection) -> Vec<String> {
    let Ok(reply) = conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "ListNames",
        &(),
    ) else {
        return Vec::new();
    };
    let names: Vec<String> = reply.body().deserialize().unwrap_or_default();
    names
        .into_iter()
        .filter(|n| n.starts_with("org.mpris.MediaPlayer2."))
        .collect()
}

fn mpris_props(
    conn: &Connection,
    bus: &str,
) -> Option<HashMap<String, OwnedValue>> {
    let reply = conn
        .call_method(
            Some(bus),
            "/org/mpris/MediaPlayer2",
            Some("org.freedesktop.DBus.Properties"),
            "GetAll",
            &("org.mpris.MediaPlayer2.Player",),
        )
        .ok()?;
    reply.body().deserialize().ok()
}

fn mpris_get(conn: &Connection, bus: &str, property: &str) -> Option<OwnedValue> {
    let reply = conn
        .call_method(
            Some(bus),
            "/org/mpris/MediaPlayer2",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.mpris.MediaPlayer2.Player", property),
        )
        .ok()?;
    reply.body().deserialize().ok()
}

fn mpris_snapshot(conn: &Connection, bus: &str) -> Option<MprisState> {
    let props = mpris_props(conn, bus)?;
    let status = variant_string(&props, "PlaybackStatus").unwrap_or_else(|| "Stopped".into());
    let metadata = props
        .get("Metadata")
        .and_then(|v| zbus::zvariant::Value::try_from(v).ok())
        .and_then(|v| v.downcast::<HashMap<String, OwnedValue>>().ok())
        .unwrap_or_default();
    let title = cap_chars(
        variant_string(&metadata, "xesam:title").unwrap_or_default(),
        1024,
    );
    let artist = cap_chars(
        metadata
            .get("xesam:artist")
            .and_then(|v| zbus::zvariant::Value::try_from(v).ok())
            .and_then(|v| v.downcast::<Vec<String>>().ok())
            .map(|v| v.join(", "))
            .or_else(|| variant_string(&metadata, "xesam:artist"))
            .unwrap_or_default(),
        1024,
    );
    let art_url = cap_chars(
        variant_string(&metadata, "mpris:artUrl").unwrap_or_default(),
        4096,
    );
    let length_us = variant_i64(&metadata, "mpris:length");
    let track_id = variant_string(&metadata, "mpris:trackid").unwrap_or_default();
    let position_us = mpris_get(conn, bus, "Position")
        .and_then(|v| v.downcast_ref::<i64>().ok())
        .unwrap_or(0);
    let can_control = variant_bool(&props, "CanControl");
    let length = (length_us.max(0) as f64 / 1_000_000.0).min(MAX_MEDIA_SECONDS);
    let position = (position_us.max(0) as f64 / 1_000_000.0).min(MAX_MEDIA_SECONDS);
    Some(MprisState {
        bus_name: bus.to_string(),
        active: !title.is_empty(),
        playing: status == "Playing",
        title,
        artist,
        art_url,
        length,
        position,
        track_id,
        can_seek: variant_bool(&props, "CanSeek") && length_us > 0,
        can_next: variant_bool(&props, "CanGoNext"),
        can_previous: variant_bool(&props, "CanGoPrevious"),
        can_toggle: can_control,
    })
}

enum MprisCmd {
    PlayPause(String),
    Next(String),
    Previous(String),
    Seek {
        bus: String,
        track_id: String,
        fraction: f64,
        length: f64,
    },
}

static MPRIS_CMD_TX: OnceLock<mpsc::Sender<MprisCmd>> = OnceLock::new();

fn mpris_exec(conn: &Connection, cmd: &MprisCmd) {
    match cmd {
        MprisCmd::PlayPause(bus) => {
            let _ = conn.call_method(
                Some(bus.as_str()),
                "/org/mpris/MediaPlayer2",
                Some("org.mpris.MediaPlayer2.Player"),
                "PlayPause",
                &(),
            );
        }
        MprisCmd::Next(bus) => {
            let _ = conn.call_method(
                Some(bus.as_str()),
                "/org/mpris/MediaPlayer2",
                Some("org.mpris.MediaPlayer2.Player"),
                "Next",
                &(),
            );
        }
        MprisCmd::Previous(bus) => {
            let _ = conn.call_method(
                Some(bus.as_str()),
                "/org/mpris/MediaPlayer2",
                Some("org.mpris.MediaPlayer2.Player"),
                "Previous",
                &(),
            );
        }
        MprisCmd::Seek {
            bus,
            track_id,
            fraction,
            length,
        } => {
            let Ok(path) = zbus::zvariant::ObjectPath::try_from(track_id.as_str()) else {
                return;
            };
            let position = (fraction.clamp(0.0, 1.0) * length * 1_000_000.0) as i64;
            let _ = conn.call_method(
                Some(bus.as_str()),
                "/org/mpris/MediaPlayer2",
                Some("org.mpris.MediaPlayer2.Player"),
                "SetPosition",
                &(path, position),
            );
        }
    }
}

pub fn mpris_start(tx: Sender<AppEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<MprisCmd>();
    let _ = MPRIS_CMD_TX.set(cmd_tx);
    std::thread::Builder::new()
        .name("mpris-poller".into())
        .spawn(move || {
            let mut last = MprisState::default();
            let mut next_poll = Instant::now();
            loop {
                let now = Instant::now();
                if next_poll <= now {
                    if let Ok(conn) = Connection::session() {
                        let players = mpris_players(&conn);
                        let mut chosen: Option<MprisState> = None;
                        for bus in &players {
                            if let Some(snapshot) = mpris_snapshot(&conn, bus) {
                                let replace = match &chosen {
                                    None => true,
                                    Some(current) => {
                                        (!current.playing && snapshot.playing)
                                            || (current.title.is_empty() && !snapshot.title.is_empty())
                                    }
                                };
                                if replace {
                                    chosen = Some(snapshot);
                                }
                            }
                        }
                        let next = chosen.unwrap_or_default();
                        if next != last {
                            last = next.clone();
                            let _ = tx.send(AppEvent::Mpris(next));
                        }
                    }
                    next_poll = Instant::now() + Duration::from_millis(700);
                    continue;
                }
                let wait = next_poll.saturating_duration_since(now);
                match cmd_rx.recv_timeout(wait) {
                    Ok(cmd) => {
                        let mut cmds = vec![cmd];
                        while let Ok(c) = cmd_rx.try_recv() {
                            cmds.push(c);
                        }
                        if let Ok(conn) = Connection::session() {
                            for cmd in &cmds {
                                mpris_exec(&conn, cmd);
                            }
                        }
                        next_poll = Instant::now();
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {}
                }
            }
        })
        .ok();
}

pub fn mpris_play_pause(bus: &str) {
    if let Some(tx) = MPRIS_CMD_TX.get() {
        let _ = tx.send(MprisCmd::PlayPause(bus.to_string()));
    }
}

pub fn mpris_next(bus: &str) {
    if let Some(tx) = MPRIS_CMD_TX.get() {
        let _ = tx.send(MprisCmd::Next(bus.to_string()));
    }
}

pub fn mpris_previous(bus: &str) {
    if let Some(tx) = MPRIS_CMD_TX.get() {
        let _ = tx.send(MprisCmd::Previous(bus.to_string()));
    }
}

pub fn mpris_seek(bus: &str, track_id: &str, fraction: f64, length: f64) {
    if let Some(tx) = MPRIS_CMD_TX.get() {
        let _ = tx.send(MprisCmd::Seek {
            bus: bus.to_string(),
            track_id: track_id.to_string(),
            fraction,
            length,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_seconds_rejects_bad_player_values() {
        assert_eq!(parse_seconds("12.5"), Some(12.5));
        assert_eq!(parse_seconds(" 0 "), Some(0.0));
        assert_eq!(parse_seconds("NaN"), None);
        assert_eq!(parse_seconds("inf"), None);
        assert_eq!(parse_seconds("-inf"), None);
        assert_eq!(parse_seconds("-1"), None);
        assert_eq!(parse_seconds("1e300"), Some(MAX_MEDIA_SECONDS));
        assert_eq!(parse_seconds("junk"), None);
    }
}
