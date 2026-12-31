use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::icons::Icon;
use crate::notifications::format_received_time;

const MAX_QUERY_BYTES: usize = 8192;
const MAX_EVAL_BYTES: usize = 512;

#[derive(Clone, Debug, PartialEq)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub name_lower: String,
    pub generic_lower: String,
    pub keywords: Vec<String>,
    pub exec: String,
    pub icon: String,
    pub terminal: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Menu,
    Calc,
    Emoji,
    Clipboard,
}

impl Mode {
    pub fn placeholder(self) -> &'static str {
        match self {
            Mode::Normal => "Search apps or the web",
            Mode::Calc => "Calculate",
            Mode::Emoji => "Search emoji",
            Mode::Clipboard => "Search clipboard",
            Mode::Menu => "Choose a tool",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    App,
    Calc,
    Emoji,
    Clipboard,
    ClipboardImage,
    Shutdown,
    Reboot,
    MenuCalc,
    MenuEmoji,
    MenuClipboard,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EntryIcon {
    Svg(Icon),
    Emoji(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub kind: EntryKind,
    pub name: String,
    pub generic: String,
    pub glyph: EntryIcon,
    pub value: String,
    pub app_index: Option<usize>,
    /// Index into `Launcher::clipboard` for clipboard rows.
    pub clipboard_index: Option<usize>,
    pub enter: Option<Mode>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Frecency {
    pub v: f64,
    pub t: f64,
}

#[derive(Clone, Debug)]
pub struct EmojiEntry {
    pub emoji: String,
    pub name: String,
    /// Precomputed ASCII-lowercased fields so each keystroke does not
    /// rebuild/lowercase the whole emoji table.
    name_lower: String,
    search_lower: String,
}

/// Clipboard history entry. `copied_at` is Unix milliseconds; legacy entries
/// loaded from older versions deserialize with `None` and omit copy time until
/// they are copied again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ClipboardItem {
    Text {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        copied_at: Option<i64>,
    },
    Image {
        image: String,
        mime: String,
        width: u32,
        height: u32,
        bytes: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        copied_at: Option<i64>,
    },
}

impl<'de> Deserialize<'de> for ClipboardItem {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::String(text) => Ok(ClipboardItem::Text {
                text,
                copied_at: None,
            }),
            serde_json::Value::Object(map) => {
                let copied_at = map.get("copied_at").and_then(|v| v.as_i64());
                if let Some(image) = map.get("image").and_then(|v| v.as_str()) {
                    let mime = map
                        .get("mime")
                        .and_then(|v| v.as_str())
                        .unwrap_or("image/png")
                        .to_string();
                    let width = map.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    let height = map.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    let bytes = map.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0);
                    Ok(ClipboardItem::Image {
                        image: image.to_string(),
                        mime,
                        width,
                        height,
                        bytes,
                        copied_at,
                    })
                } else if let Some(text) = map.get("text").and_then(|v| v.as_str()) {
                    Ok(ClipboardItem::Text {
                        text: text.to_string(),
                        copied_at,
                    })
                } else {
                    Err(serde::de::Error::custom("invalid clipboard item"))
                }
            }
            _ => Err(serde::de::Error::custom("invalid clipboard item")),
        }
    }
}

impl ClipboardItem {
    fn same_content(&self, other: &ClipboardItem) -> bool {
        match (self, other) {
            (ClipboardItem::Text { text: a, .. }, ClipboardItem::Text { text: b, .. }) => a == b,
            (
                ClipboardItem::Image { image: a, .. },
                ClipboardItem::Image { image: b, .. },
            ) => a == b,
            _ => false,
        }
    }
}

/// Short local-time suffix for clipboard rows. Legacy entries without a
/// recorded copy time return an empty string.
pub fn copy_time_suffix(copied_at: Option<i64>) -> String {
    let Some(ms) = copied_at else {
        return String::new();
    };
    format!(" · {}", format_received_time(ms, "copied "))
}

pub struct LaunchSplash {
    pub icon: String,
    pub glyph: Option<Icon>,
    pub origin: (f32, f32),
    pub started: std::time::Instant,
}

pub struct Launcher {
    pub apps: Vec<AppEntry>,
    pub emoji: Vec<EmojiEntry>,
    pub clipboard: Vec<ClipboardItem>,
    pub query: String,
    pub cursor: usize,
    anchor: Option<usize>,
    pub mode: Mode,
    pub results: Vec<Entry>,
    /// Bumped whenever the result list actually changes, so layout can detect
    /// content transitions in O(1) instead of hashing every row each frame.
    pub results_rev: u64,
    pub selected: usize,
    pub scroll: f32,
    pub calc_value: String,
    /// False while the current calculator expression is incomplete/invalid;
    /// `calc_value` keeps the last valid result for a dimmed preview.
    pub calc_valid: bool,
    pub pending_action: Option<EntryKind>,
    pub splash: Option<LaunchSplash>,
    pub frecency: HashMap<String, Frecency>,
    pub last_refresh: std::time::Instant,
    loaded: bool,
    emoji_loaded: bool,
    clipboard_loaded: bool,
}

impl Launcher {
    pub fn new() -> Self {
        Self {
            apps: Vec::new(),
            emoji: Vec::new(),
            clipboard: Vec::new(),
            query: String::new(),
            cursor: 0,
            anchor: None,
            mode: Mode::Normal,
            results: Vec::new(),
            results_rev: 0,
            selected: 0,
            scroll: 0.0,
            calc_value: String::new(),
            calc_valid: true,
            pending_action: None,
            splash: None,
            frecency: HashMap::new(),
            last_refresh: std::time::Instant::now(),
            loaded: false,
            emoji_loaded: false,
            clipboard_loaded: false,
        }
    }

    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.apps = scan_apps();
        self.frecency = load_frecency();
    }

    /// Install an app list/frecency snapshot scanned on a background thread.
    /// Returns true when anything changed (or this was the first load) so the
    /// caller can refresh the visible results without redrawing needlessly.
    pub fn install_apps(
        &mut self,
        apps: Vec<AppEntry>,
        frecency: HashMap<String, Frecency>,
    ) -> bool {
        let changed = !self.loaded || self.apps != apps || self.frecency != frecency;
        if changed {
            self.apps = apps;
            self.frecency = frecency;
        }
        self.loaded = true;
        changed
    }

    fn set_results(&mut self, results: Vec<Entry>) {
        if self.results != results {
            self.results = results;
            self.results_rev = self.results_rev.wrapping_add(1);
        }
    }

    fn ensure_clipboard_loaded(&mut self) {
        if self.clipboard_loaded {
            return;
        }
        self.clipboard_loaded = true;
        self.clipboard = load_clipboard();
    }

    fn ensure_emoji(&mut self) {
        if self.emoji_loaded {
            return;
        }
        self.emoji_loaded = true;
        self.emoji = load_emoji();
    }

    pub fn add_clipboard(&mut self, data: Vec<u8>) {
        self.ensure_clipboard_loaded();
        if data.len() > 32 * 1024 * 1024 {
            return;
        }
        if let Some((ext, mime)) = detect_image(&data) {
            let Some((width, height)) = image_dimensions(&data) else {
                return;
            };
            if !crate::images::valid_dimensions(width, height) {
                return;
            }
            let filename = format!("{:016x}.{ext}", content_hash(&data));
            let dir = clipboard_images_dir();
            if crate::config::ensure_private_dir(&dir).is_err() {
                return;
            }
            let path = dir.join(&filename);
            if std::fs::symlink_metadata(&path).is_err() {
                if crate::config::write_private(&path, &data, true).is_err() {
                    return;
                }
            }
            let item = ClipboardItem::Image {
                image: filename,
                mime: mime.to_string(),
                width,
                height,
                bytes: data.len() as u64,
                copied_at: Some(now_ms()),
            };
            self.clipboard.retain(|entry| !entry.same_content(&item));
            self.clipboard.insert(0, item);
            self.clipboard.truncate(50);
            save_clipboard(&self.clipboard);
            cleanup_clipboard_images(&self.clipboard);
            if self.mode == Mode::Clipboard {
                self.refresh();
            }
            return;
        }
        let mut text = String::from_utf8_lossy(&data).into_owned();
        while text.ends_with('\0') {
            text.pop();
        }
        if text.trim().is_empty() {
            return;
        }
        if text.chars().count() > 8192 {
            let end = text
                .char_indices()
                .nth(8192)
                .map(|(i, _)| i)
                .unwrap_or(text.len());
            text.truncate(end);
        }
        let item = ClipboardItem::Text {
            text,
            copied_at: Some(now_ms()),
        };
        self.clipboard.retain(|entry| !entry.same_content(&item));
        self.clipboard.insert(0, item);
        self.clipboard.truncate(50);
        save_clipboard(&self.clipboard);
        cleanup_clipboard_images(&self.clipboard);
        if self.mode == Mode::Clipboard {
            self.refresh();
        }
    }

    pub fn reset(&mut self) {
        self.query.clear();
        self.cursor = 0;
        self.anchor = None;
        self.mode = Mode::Normal;
        self.pending_action = None;
        self.splash = None;
        self.selected = 0;
        self.scroll = 0.0;
        self.calc_value.clear();
        self.calc_valid = true;
        self.refresh();
    }

    pub fn builtin_mode(&self) -> bool {
        self.mode != Mode::Normal
    }

    pub fn show_list(&self) -> bool {
        self.mode != Mode::Calc
    }

    pub fn result_count(&self) -> usize {
        self.results.len()
    }

    pub fn selected_entry(&self) -> Option<&Entry> {
        self.results.get(self.selected)
    }

    pub fn move_selection(&mut self, delta: i32, visible: usize) {
        let n = self.results.len();
        if n == 0 {
            return;
        }
        let current = self.selected as i32;
        let next = ((current + delta).rem_euclid(n as i32)) as usize;
        if next != self.selected {
            self.pending_action = None;
            self.selected = next;
        }
        self.ensure_visible(visible.max(1));
    }

    /// Arrow-key navigation for the emoji grid. Left/Right move one cell,
    /// Up/Down keep the column and move one row.
    pub fn move_grid(&mut self, dx: i32, dy: i32, cols: usize, visible_rows: usize) {
        let n = self.results.len();
        if n == 0 {
            return;
        }
        let cols = cols.max(1);
        if dx != 0 {
            self.selected = (self.selected as i32 + dx).clamp(0, n as i32 - 1) as usize;
        } else if dy != 0 {
            let row = self.selected / cols;
            let col = self.selected % cols;
            let last_row = (n - 1) / cols;
            let next_row = (row as i32 + dy).clamp(0, last_row as i32) as usize;
            self.selected = (next_row * cols + col).min(n - 1);
        }
        self.ensure_grid_visible(cols, visible_rows.max(1));
    }

    pub fn ensure_grid_visible(&mut self, cols: usize, visible_rows: usize) {
        let n = self.results.len();
        if n == 0 {
            self.scroll = 0.0;
            return;
        }
        let cols = cols.max(1);
        let visible = visible_rows.max(1);
        let row = self.selected / cols;
        if row < self.scroll as usize {
            self.scroll = row as f32;
        } else if row >= self.scroll as usize + visible {
            self.scroll = (row + 1 - visible) as f32;
        }
        let total_rows = (n + cols - 1) / cols;
        let max_scroll = total_rows.saturating_sub(visible) as f32;
        self.scroll = self.scroll.clamp(0.0, max_scroll);
    }

    /// Wheel scrolling in the emoji grid: scroll by whole grid rows while
    /// keeping the selected cell's column stable.
    pub fn scroll_grid_rows(&mut self, delta_rows: f32, cols: usize, visible: usize) {
        let n = self.results.len();
        if n == 0 {
            self.scroll = 0.0;
            return;
        }
        let cols = cols.max(1);
        let visible = visible.max(1);
        let total_rows = (n + cols - 1) / cols;
        let max_scroll = total_rows.saturating_sub(visible) as f32;
        let old_scroll = self.scroll.clamp(0.0, max_scroll);
        let new_scroll = (old_scroll + delta_rows).clamp(0.0, max_scroll);
        let moved_cols = ((new_scroll - old_scroll) * cols as f32).round() as i32;
        let row = self.selected / cols;
        let col = self.selected % cols;
        let next_row = (row as i32 + moved_cols).clamp(0, total_rows as i32 - 1) as usize;
        self.selected = (next_row * cols + col).min(n - 1);
        self.scroll = new_scroll;
    }

    /// Delete the clipboard history entry backing result `index`.
    pub fn delete_clipboard_result(&mut self, index: usize) -> bool {
        let Some(entry) = self.results.get(index) else {
            return false;
        };
        let Some(cb_idx) = entry.clipboard_index else {
            return false;
        };
        if cb_idx >= self.clipboard.len() {
            return false;
        }
        self.clipboard.remove(cb_idx);
        save_clipboard(&self.clipboard);
        cleanup_clipboard_images(&self.clipboard);
        self.pending_action = None;
        self.refresh();
        true
    }

    /// Wheel scrolling moves the whole result container while keeping the
    /// selected row in the same visible slot (if it is the 2nd visible row
    /// before scrolling, it stays the 2nd visible row afterwards).
    pub fn scroll_rows(&mut self, delta_rows: f32, visible: usize) {
        let visible = visible.max(1);
        let n = self.results.len();
        if n == 0 {
            self.scroll = 0.0;
            return;
        }
        let max_scroll = n.saturating_sub(visible) as f32;
        let old_scroll = self.scroll.clamp(0.0, max_scroll);
        let new_scroll = (old_scroll + delta_rows).clamp(0.0, max_scroll);
        let moved = new_scroll - old_scroll;
        let new_selected = (self.selected as f32 + moved).round() as i32;
        self.selected = new_selected.clamp(0, n as i32 - 1) as usize;
        self.scroll = new_scroll;
    }

    pub fn ensure_visible(&mut self, visible: usize) {
        let visible = visible.max(1);
        if self.selected < (self.scroll as usize) {
            self.scroll = self.selected as f32;
        } else if self.selected >= self.scroll as usize + visible {
            self.scroll = (self.selected + 1 - visible) as f32;
        }
        let max_scroll = self.results.len().saturating_sub(visible) as f32;
        self.scroll = self.scroll.clamp(0.0, max_scroll);
    }

    pub fn set_query(&mut self, mut query: String, cursor: usize) {
        if query.len() > MAX_QUERY_BYTES {
            let end = query
                .char_indices()
                .map(|(i, _)| i)
                .take_while(|&i| i <= MAX_QUERY_BYTES)
                .last()
                .unwrap_or(0);
            query.truncate(end);
        }
        self.query = query;
        self.cursor = self.clamp_pos(cursor);
        if let Some(anchor) = self.anchor {
            self.anchor = Some(self.clamp_pos(anchor));
            if self.anchor == Some(self.cursor) {
                self.anchor = None;
            }
        }
        self.normalize_input();
        self.pending_action = None;
        self.refresh();
    }

    fn clamp_pos(&self, pos: usize) -> usize {
        let mut pos = pos.min(self.query.len());
        while pos > 0 && !self.query.is_char_boundary(pos) {
            pos -= 1;
        }
        pos
    }

    fn char_positions(&self) -> Vec<usize> {
        let mut positions: Vec<usize> = self.query.char_indices().map(|(i, _)| i).collect();
        positions.push(self.query.len());
        positions
    }

    fn normalize_input(&mut self) {
        if self.mode == Mode::Normal {
            let trimmed = self.query.trim_start();
            if let Some(rest) = trimmed.strip_prefix('>') {
                self.mode = Mode::Menu;
                self.query = rest.to_string();
                self.cursor = self.query.len();
                self.anchor = None;
            }
        }
        if self.mode == Mode::Menu {
            let lower = self.query.trim_start();
            let first = lower
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_calc = first == "calc" || first == "calculator";
            let is_emoji = first == "emoji" || first == "emojis";
            let is_clip = matches!(first.as_str(), "clipboard" | "clip" | "paste" | "clips");
            if is_calc || is_emoji || is_clip {
                if let Some(pos) = lower.find(char::is_whitespace) {
                    let rest = lower[pos..].trim_start().to_string();
                    self.mode = if is_calc {
                        Mode::Calc
                    } else if is_emoji {
                        Mode::Emoji
                    } else {
                        Mode::Clipboard
                    };
                    self.query = rest;
                    self.cursor = self.query.len();
                    self.anchor = None;
                }
            }
        }
        self.cursor = self.clamp_pos(self.cursor);
        if let Some(anchor) = self.anchor {
            self.anchor = Some(self.clamp_pos(anchor));
            if self.anchor == Some(self.cursor) {
                self.anchor = None;
            }
        }
    }

    pub fn leave_mode(&mut self) {
        self.mode = if self.mode == Mode::Menu {
            Mode::Normal
        } else {
            Mode::Menu
        };
        self.anchor = None;
        self.pending_action = None;
        self.refresh();
    }

    pub fn enter_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.anchor = None;
        self.pending_action = None;
        self.query.clear();
        self.cursor = 0;
        self.selected = 0;
        self.scroll = 0.0;
        self.refresh();
    }

    pub fn selection(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        let cursor = self.cursor.min(self.query.len());
        let anchor = anchor.min(self.query.len());
        let (a, b) = if anchor < cursor {
            (anchor, cursor)
        } else {
            (cursor, anchor)
        };
        if a == b {
            None
        } else {
            Some((a, b))
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        self.selection().map(|(a, b)| self.query[a..b].to_string())
    }

    pub fn delete_selection(&mut self) -> bool {
        let Some((a, b)) = self.selection() else {
            return false;
        };
        self.query.replace_range(a..b, "");
        self.anchor = None;
        let query = self.query.clone();
        self.set_query(query, a);
        true
    }

    pub fn insert_text(&mut self, text: &str) {
        let mut cursor = if let Some((a, b)) = self.selection() {
            self.query.replace_range(a..b, text);
            a + text.len()
        } else {
            let cursor = self.clamp_pos(self.cursor);
            self.query.insert_str(cursor, text);
            cursor + text.len()
        };
        self.anchor = None;
        cursor = self.clamp_pos(cursor);
        let query = self.query.clone();
        self.set_query(query, cursor);
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.cursor == 0 {
            if self.mode != Mode::Normal {
                self.leave_mode();
            }
            return;
        }
        let end = self.clamp_pos(self.cursor);
        if end == 0 {
            return;
        }
        let mut start = end - 1;
        while start > 0 && !self.query.is_char_boundary(start) {
            start -= 1;
        }
        self.query.replace_range(start..end, "");
        self.anchor = None;
        let query = self.query.clone();
        self.set_query(query, start);
    }

    pub fn word_backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        let positions = self.char_positions();
        let chars: Vec<char> = self.query.chars().collect();
        let end = self.clamp_pos(self.cursor);
        let mut idx = positions.iter().position(|p| *p >= end).unwrap_or(positions.len() - 1);
        if idx == 0 {
            if self.mode != Mode::Normal {
                self.leave_mode();
            }
            return;
        }
        while idx > 0 && chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        while idx > 0 && !chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        let start = positions[idx];
        self.query.replace_range(start..end, "");
        self.anchor = None;
        let query = self.query.clone();
        self.set_query(query, start);
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection() {
            return;
        }
        let start = self.clamp_pos(self.cursor);
        if start >= self.query.len() {
            return;
        }
        let positions = self.char_positions();
        let idx = positions.iter().position(|p| *p > start).unwrap_or(positions.len() - 1);
        let end = positions[idx];
        self.query.replace_range(start..end, "");
        self.anchor = None;
        let query = self.query.clone();
        self.set_query(query, start);
    }

    pub fn word_delete(&mut self) {
        if self.delete_selection() {
            return;
        }
        let start = self.clamp_pos(self.cursor);
        if start >= self.query.len() {
            return;
        }
        let positions = self.char_positions();
        let chars: Vec<char> = self.query.chars().collect();
        let mut idx = positions.iter().position(|p| *p >= start).unwrap_or(positions.len() - 1);
        let n = chars.len();
        while idx < n && chars[idx].is_whitespace() {
            idx += 1;
        }
        while idx < n && !chars[idx].is_whitespace() {
            idx += 1;
        }
        let end = positions[idx];
        self.query.replace_range(start..end, "");
        self.anchor = None;
        let query = self.query.clone();
        self.set_query(query, start);
    }

    pub fn delete_to_start(&mut self) {
        if self.delete_selection() {
            return;
        }
        let end = self.clamp_pos(self.cursor);
        if end == 0 {
            return;
        }
        self.query.replace_range(0..end, "");
        self.anchor = None;
        let query = self.query.clone();
        self.set_query(query, 0);
    }

    pub fn delete_to_end(&mut self) {
        if self.delete_selection() {
            return;
        }
        let start = self.clamp_pos(self.cursor);
        if start >= self.query.len() {
            return;
        }
        self.query.replace_range(start..self.query.len(), "");
        self.anchor = None;
        let query = self.query.clone();
        self.set_query(query, start);
    }

    pub fn move_cursor(&mut self, delta: i32, extend: bool) {
        let positions = self.char_positions();
        let current = positions
            .iter()
            .position(|p| *p >= self.cursor)
            .unwrap_or(positions.len() - 1);
        if extend {
            let anchor = self.anchor.unwrap_or(self.cursor);
            let next = (current as i32 + delta).clamp(0, positions.len() as i32 - 1) as usize;
            self.cursor = positions[next];
            self.anchor = if self.cursor == anchor {
                None
            } else {
                Some(anchor)
            };
        } else if let Some((a, b)) = self.selection() {
            self.cursor = if delta < 0 { a } else { b };
            self.anchor = None;
        } else {
            let next = (current as i32 + delta).clamp(0, positions.len() as i32 - 1) as usize;
            self.cursor = positions[next];
            self.anchor = None;
        }
    }

    pub fn move_word(&mut self, delta: i32, extend: bool) {
        if !extend {
            if let Some((a, b)) = self.selection() {
                self.cursor = if delta < 0 { a } else { b };
                self.anchor = None;
                return;
            }
        }
        let positions = self.char_positions();
        let chars: Vec<char> = self.query.chars().collect();
        let mut idx = positions
            .iter()
            .position(|p| *p >= self.cursor)
            .unwrap_or(positions.len() - 1);
        let n = chars.len();
        if delta < 0 {
            while idx > 0 && chars[idx - 1].is_whitespace() {
                idx -= 1;
            }
            while idx > 0 && !chars[idx - 1].is_whitespace() {
                idx -= 1;
            }
        } else {
            while idx < n && chars[idx].is_whitespace() {
                idx += 1;
            }
            while idx < n && !chars[idx].is_whitespace() {
                idx += 1;
            }
        }
        let target = positions[idx];
        if extend {
            let anchor = self.anchor.unwrap_or(self.cursor);
            self.cursor = target;
            self.anchor = if self.cursor == anchor {
                None
            } else {
                Some(anchor)
            };
        } else {
            self.cursor = target;
            self.anchor = None;
        }
    }

    pub fn move_home(&mut self, extend: bool) {
        if extend {
            let anchor = self.anchor.unwrap_or(self.cursor);
            self.cursor = 0;
            self.anchor = if anchor == 0 { None } else { Some(anchor) };
        } else {
            self.cursor = 0;
            self.anchor = None;
        }
    }

    pub fn move_end(&mut self, extend: bool) {
        if extend {
            let anchor = self.anchor.unwrap_or(self.cursor);
            self.cursor = self.query.len();
            self.anchor = if anchor == self.cursor {
                None
            } else {
                Some(anchor)
            };
        } else {
            self.cursor = self.query.len();
            self.anchor = None;
        }
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.query.len();
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    pub fn click_cursor(&mut self, pos: usize, extend: bool) {
        let pos = self.clamp_pos(pos);
        if extend {
            let anchor = self.anchor.unwrap_or(self.cursor);
            self.cursor = pos;
            self.anchor = if self.cursor == anchor {
                None
            } else {
                Some(anchor)
            };
        } else {
            self.cursor = pos;
            self.anchor = Some(pos);
        }
    }

    pub fn drag_cursor(&mut self, pos: usize) {
        self.cursor = self.clamp_pos(pos);
    }

    pub fn finish_selection(&mut self) {
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    pub fn refresh(&mut self) {
        self.ensure_loaded();
        self.last_refresh = std::time::Instant::now();
        if self.mode == Mode::Calc {
            let expr = self.query.trim();
            if expr.is_empty() {
                self.calc_value.clear();
                self.calc_valid = true;
            } else if let Some(value) = evaluate(expr) {
                self.calc_value = value;
                self.calc_valid = true;
            } else {
                // Incomplete/invalid expression: keep the last valid result
                // visible, marked stale, instead of dropping the answer.
                self.calc_valid = false;
            }
            if !self.results.is_empty() {
                self.results.clear();
                self.results_rev = self.results_rev.wrapping_add(1);
            }
            self.selected = 0;
            self.scroll = 0.0;
            return;
        }
        if self.mode != Mode::Normal {
            let query = self.query.clone();
            let results = self.builtin_results(&query);
            self.set_results(results);
            self.selected = self.selected.min(self.results.len().saturating_sub(1));
            if self.results.is_empty() {
                self.selected = 0;
            }
            self.scroll = 0.0;
            return;
        }

        let lower = self.query.trim().to_ascii_lowercase();
        let mut query = String::new();
        let mut excluded: Vec<&str> = Vec::new();
        for part in lower.split_whitespace() {
            if part.starts_with('!') && part.len() >= 4 {
                excluded.push(&part[1..]);
            } else {
                if !query.is_empty() {
                    query.push(' ');
                }
                query.push_str(part);
            }
        }

        let mut scored: Vec<(f64, usize)> = Vec::with_capacity(self.apps.len());
        for (idx, app) in self.apps.iter().enumerate() {
            if excluded.iter().any(|term| {
                app.name_lower.contains(term) || app.generic_lower.contains(term)
            }) {
                continue;
            }
            let mut score = 0.0;
            if query.is_empty() {
                score = 100.0;
            } else if app.name_lower == query {
                score = 1000.0;
            } else if app.name_lower.starts_with(&query) {
                score = 850.0;
            } else if app.name_lower.contains(&query) {
                score = 650.0;
            } else if app.generic_lower.contains(&query) {
                score = 350.0;
            } else if app.keywords.iter().any(|k| k.contains(&query)) {
                score = 300.0;
            } else if query.chars().count() >= 2 {
                score = fuzzy_score(&query, &app.name_lower);
                if score == 0.0 {
                    score = typo_score(&query, &app.name_lower);
                }
            }
            if score > 0.0 {
                let bonus = frecency_bonus(&self.frecency, &app.id);
                score += if query.is_empty() {
                    bonus
                } else {
                    (bonus * 0.6).round()
                };
                scored.push((score, idx));
            }
        }
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| self.apps[a.1].name.cmp(&self.apps[b.1].name))
        });
        let results = scored
            .into_iter()
            .map(|(_, idx)| {
                let app = &self.apps[idx];
                Entry {
                    kind: EntryKind::App,
                    name: app.name.clone(),
                    generic: app.generic_lower.clone(),
                    glyph: EntryIcon::Svg(Icon::Apps),
                    value: String::new(),
                    app_index: Some(idx),
                    clipboard_index: None,
                    enter: None,
                }
            })
            .collect();
        self.set_results(results);
        self.selected = 0;
        self.scroll = 0.0;
    }

    fn builtin_results(&mut self, raw: &str) -> Vec<Entry> {
        if self.mode == Mode::Emoji {
            self.ensure_emoji();
            return emoji_results(&self.emoji, raw);
        }
        if self.mode == Mode::Clipboard {
            self.ensure_clipboard_loaded();
            let clipboard = self.clipboard.clone();
            return clipboard_results(&clipboard, raw);
        }
        let lower = raw.trim_start().to_ascii_lowercase();
        let first = lower.split_whitespace().next().unwrap_or("");
        if first.is_empty() {
            return builtin_commands();
        }
        if lower.chars().any(|c| c.is_ascii_digit()) {
            if let Some(value) = evaluate(&lower) {
                return vec![Entry {
                    kind: EntryKind::Calc,
                    name: value.clone(),
                    generic: format!("Press Enter to copy  ·  {lower}"),
                    glyph: EntryIcon::Svg(Icon::Equals),
                    value,
                    app_index: None,
                    clipboard_index: None,
                    enter: None,
                }];
            }
        }
        builtin_commands()
            .into_iter()
            .filter(|entry| {
                builtin_names(entry.kind)
                    .iter()
                    .any(|name| name.starts_with(first))
            })
            .collect()
    }

    pub fn activate_selected(&mut self, cfg: &Config) {
        if self.mode == Mode::Calc {
            if self.calc_valid && !self.calc_value.is_empty() {
                copy_text(&self.calc_value);
                self.splash = None;
            }
            return;
        }
        let Some(entry) = self.selected_entry().cloned() else {
            if self.mode == Mode::Normal {
                search_web(&self.query, cfg);
            }
            return;
        };
        self.activate_entry(&entry, cfg);
    }

    pub fn activate_entry(&mut self, entry: &Entry, cfg: &Config) {
        match entry.kind {
            EntryKind::MenuCalc => self.enter_mode(Mode::Calc),
            EntryKind::MenuEmoji => self.enter_mode(Mode::Emoji),
            EntryKind::MenuClipboard => self.enter_mode(Mode::Clipboard),
            EntryKind::Calc | EntryKind::Emoji | EntryKind::Clipboard => {
                copy_text(&entry.value);
            }
            EntryKind::ClipboardImage => {
                copy_image(&entry.value);
            }
            EntryKind::Shutdown | EntryKind::Reboot => {
                if self.pending_action != Some(entry.kind) {
                    self.pending_action = Some(entry.kind);
                } else {
                    let arg = if entry.kind == EntryKind::Shutdown {
                        "poweroff"
                    } else {
                        "reboot"
                    };
                    let _ = Command::new("systemctl").arg(arg).spawn();
                    self.pending_action = None;
                }
            }
            EntryKind::App => {
                let Some(idx) = entry.app_index else {
                    return;
                };
                let app = &self.apps[idx];
                let icon = if app.icon.is_empty() {
                    String::new()
                } else {
                    app.icon.clone()
                };
                let glyph = if icon.is_empty() {
                    Some(Icon::Apps)
                } else {
                    None
                };
                self.splash = Some(LaunchSplash {
                    icon,
                    glyph,
                    origin: (0.0, 0.0),
                    started: std::time::Instant::now(),
                });
                launch_app(app, cfg);
                record_launch(&mut self.frecency, &app.id);
                save_frecency(&self.frecency);
            }
        }
    }

    pub fn splash_done(&self) -> bool {
        self.splash
            .as_ref()
            .map(|s| s.started.elapsed().as_millis() >= 340)
            .unwrap_or(false)
    }
}

fn builtin_names(kind: EntryKind) -> &'static [&'static str] {
    match kind {
        EntryKind::MenuCalc => &["calc", "calculator"],
        EntryKind::MenuEmoji => &["emoji", "emojis"],
        EntryKind::MenuClipboard => &["clipboard", "clip", "paste", "clips"],
        EntryKind::Shutdown => &["shutdown", "poweroff"],
        EntryKind::Reboot => &["reboot", "restart"],
        _ => &[],
    }
}

fn builtin_commands() -> Vec<Entry> {
    vec![
        Entry {
            kind: EntryKind::MenuCalc,
            name: "Calculator".into(),
            generic: "Evaluate an expression".into(),
            glyph: EntryIcon::Svg(Icon::Calculator),
            value: String::new(),
            app_index: None,
            clipboard_index: None,
            enter: Some(Mode::Calc),
        },
        Entry {
            kind: EntryKind::MenuEmoji,
            name: "Emoji picker".into(),
            generic: "Search and copy an emoji".into(),
            glyph: EntryIcon::Svg(Icon::Smile),
            value: String::new(),
            app_index: None,
            clipboard_index: None,
            enter: Some(Mode::Emoji),
        },
        Entry {
            kind: EntryKind::MenuClipboard,
            name: "Clipboard".into(),
            generic: "Search and copy clipboard history".into(),
            glyph: EntryIcon::Svg(Icon::Clipboard),
            value: String::new(),
            app_index: None,
            clipboard_index: None,
            enter: Some(Mode::Clipboard),
        },
        Entry {
            kind: EntryKind::Shutdown,
            name: "Shutdown".into(),
            generic: "Power off the computer".into(),
            glyph: EntryIcon::Svg(Icon::Power),
            value: String::new(),
            app_index: None,
            clipboard_index: None,
            enter: None,
        },
        Entry {
            kind: EntryKind::Reboot,
            name: "Reboot".into(),
            generic: "Restart the computer".into(),
            glyph: EntryIcon::Svg(Icon::Restart),
            value: String::new(),
            app_index: None,
            clipboard_index: None,
            enter: None,
        },
    ]
}

fn emoji_results(data: &[EmojiEntry], raw: &str) -> Vec<Entry> {
    let lower = raw.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    let mut scored: Vec<(f64, usize)> = Vec::with_capacity(data.len());
    for (index, item) in data.iter().enumerate() {
        let mut score = 1.0;
        if !tokens.is_empty() {
            let name = item.name_lower.as_str();
            if tokens.iter().all(|t| item.search_lower.contains(t)) {
                if name.starts_with(tokens[0]) {
                    score = 3.0;
                } else if name.contains(tokens[0]) {
                    score = 2.0;
                }
            } else if tokens.len() == 1
                && tokens[0].chars().count() >= 3
                && fuzzy_score(tokens[0], name) > 0.0
            {
                score = 0.5;
            } else {
                continue;
            }
        }
        scored.push((score, index));
    }
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });
    scored
        .into_iter()
        .map(|(_, idx)| {
            let item = &data[idx];
            Entry {
                kind: EntryKind::Emoji,
                name: item.name.clone(),
                generic: String::new(),
                glyph: EntryIcon::Emoji(item.emoji.clone()),
                value: item.emoji.clone(),
                app_index: None,
                clipboard_index: None,
                enter: None,
            }
        })
        .collect()
}

fn clipboard_results(data: &[ClipboardItem], raw: &str) -> Vec<Entry> {
    let lower = raw.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    data.iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            ClipboardItem::Text { text, copied_at } => {
                if !tokens.is_empty() {
                    let haystack = text.to_ascii_lowercase();
                    if !tokens.iter().all(|t| haystack.contains(t)) {
                        return None;
                    }
                }
                let count = text.chars().count();
                let base = if count == 1 {
                    "1 character".to_string()
                } else {
                    format!("{count} characters")
                };
                Some(Entry {
                    kind: EntryKind::Clipboard,
                    name: clipboard_preview(text),
                    generic: format!("{base}{}", copy_time_suffix(*copied_at)),
                    glyph: EntryIcon::Svg(Icon::Clipboard),
                    value: text.clone(),
                    app_index: None,
                    clipboard_index: Some(index),
                    enter: None,
                })
            }
            ClipboardItem::Image {
                image,
                mime,
                width,
                height,
                bytes,
                copied_at,
            } => {
                let name = format!("Image · {width}×{height}");
                let base = format!("{} · {}", mime_label(mime), human_size(*bytes));
                let generic = format!("{base}{}", copy_time_suffix(*copied_at));
                if !tokens.is_empty() {
                    let haystack = format!(
                        "{} {} {} {}x{}",
                        name.to_ascii_lowercase(),
                        generic.to_ascii_lowercase(),
                        mime.to_ascii_lowercase(),
                        width,
                        height
                    );
                    if !tokens.iter().all(|t| haystack.contains(t)) {
                        return None;
                    }
                }
                let path = clipboard_image_path(image)?;
                let value = path.to_string_lossy().into_owned();
                Some(Entry {
                    kind: EntryKind::ClipboardImage,
                    name,
                    generic,
                    glyph: EntryIcon::Svg(Icon::Clipboard),
                    value,
                    app_index: None,
                    clipboard_index: Some(index),
                    enter: None,
                })
            }
        })
        .collect()
}

fn mime_label(mime: &str) -> String {
    mime.rsplit('/').next().unwrap_or(mime).to_ascii_uppercase()
}

fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn detect_image(data: &[u8]) -> Option<(&'static str, &'static str)> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("png", "image/png"))
    } else if data.starts_with(b"\xff\xd8\xff") {
        Some(("jpg", "image/jpeg"))
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(("gif", "image/gif"))
    } else if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else if data.starts_with(b"BM") {
        Some(("bmp", "image/bmp"))
    } else if data.starts_with(b"II*\0") || data.starts_with(b"MM\0*") {
        Some(("tif", "image/tiff"))
    } else {
        None
    }
}

fn image_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    reader.into_dimensions().ok()
}

fn content_hash(data: &[u8]) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hasher.write(data);
    hasher.finish()
}

pub fn clipboard_images_dir() -> PathBuf {
    crate::config::state_dir().join("clipboard-images")
}

fn cleanup_clipboard_images(clipboard: &[ClipboardItem]) {
    let dir = clipboard_images_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let referenced: std::collections::HashSet<&str> = clipboard
        .iter()
        .filter_map(|item| match item {
            ClipboardItem::Image { image, .. } => Some(image.as_str()),
            ClipboardItem::Text { .. } => None,
        })
        .collect();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !referenced.contains(name.as_ref()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn copy_image(path: &str) {
    let path = path.to_string();
    std::thread::spawn(move || {
        use std::io::Write;
        let mime = match Path::new(&path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => "image/png",
            Some("jpg") | Some("jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            Some("bmp") => "image/bmp",
            Some("tif") | Some("tiff") => "image/tiff",
            _ => "image/png",
        };
        let Some(data) = crate::config::read_regular(Path::new(&path), crate::images::MAX_IMAGE_FILE_BYTES) else {
            return;
        };
        let Ok(mut child) = Command::new("wl-copy")
            .args(["--type", &mime])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&data);
        }
        drop(data);
        let _ = child.wait();
    });
}

fn clipboard_preview(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    for c in text.trim().chars() {
        if c.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space && count >= 80 {
            out.push('…');
            return out;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= 80 {
            out.push('…');
            return out;
        }
        out.push(c);
        count += 1;
    }
    if out.is_empty() {
        "…".into()
    } else {
        out
    }
}

fn clipboard_path() -> PathBuf {
    crate::config::state_dir().join("clipboard-history.json")
}

fn clipboard_image_path(image: &str) -> Option<PathBuf> {
    if image.is_empty() {
        return None;
    }
    let path = Path::new(image);
    if path.file_name().and_then(|name| name.to_str()) != Some(image) {
        return None;
    }
    Some(clipboard_images_dir().join(image))
}

fn load_clipboard() -> Vec<ClipboardItem> {
    let items: Vec<ClipboardItem> = crate::config::read_regular_text(&clipboard_path(), 8 * 1024 * 1024)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    items
        .into_iter()
        .filter(|item| match item {
            ClipboardItem::Text { .. } => true,
            ClipboardItem::Image { image, .. } => {
                clipboard_image_path(image).is_some_and(|path| path.is_file())
            }
        })
        .collect()
}

fn save_clipboard(clipboard: &[ClipboardItem]) {
    let path = clipboard_path();
    if let Ok(text) = serde_json::to_string(clipboard) {
        let _ = crate::config::write_private(&path, text.as_bytes(), false);
    }
}

fn frecency_value(frecency: &HashMap<String, Frecency>, id: &str) -> f64 {
    let Some(entry) = frecency.get(id) else {
        return 0.0;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0);
    let half_life = 14.0 * 24.0 * 3600.0 * 1000.0;
    entry.v * 0.5_f64.powf((now - entry.t) / half_life)
}

fn frecency_bonus(frecency: &HashMap<String, Frecency>, id: &str) -> f64 {
    let value = frecency_value(frecency, id);
    if value <= 0.0 {
        0.0
    } else {
        ((1.0 + value).ln() / std::f64::consts::LN_2 * 30.0)
            .round()
            .min(100.0)
    }
}

fn record_launch(frecency: &mut HashMap<String, Frecency>, id: &str) {
    let value = frecency_value(frecency, id) + 1.0;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0);
    frecency.insert(
        id.to_string(),
        Frecency {
            v: value,
            t: now,
        },
    );
}

fn frecency_path() -> PathBuf {
    crate::config::state_dir().join("launcher-frecency.json")
}

pub fn load_frecency() -> HashMap<String, Frecency> {
    crate::config::read_regular_text(&frecency_path(), 4 * 1024 * 1024)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_frecency(frecency: &HashMap<String, Frecency>) {
    let path = frecency_path();
    if let Ok(text) = serde_json::to_string(frecency) {
        let _ = crate::config::write_private(&path, text.as_bytes(), false);
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn copy_text(text: &str) {
    if let Ok(mut child) = Command::new("wl-copy")
        .args(["--", text])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn search_web(query: &str, cfg: &Config) {
    let query = query.trim();
    if query.is_empty() {
        return;
    }
    let encoded = url_encode(query);
    let url = cfg.general.web_search.replace("{}", &encoded);
    let _ = Command::new("xdg-open").arg(url).spawn();
}

fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn desktop_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".local/share/applications"));
    }
    let dirs = std::env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
    for dir in dirs.split(':') {
        if !dir.is_empty() {
            roots.push(PathBuf::from(dir).join("applications"));
        }
    }
    roots
}

/// Scan desktop entries and frecency off the UI thread and deliver them as a
/// `LauncherData` event. Called whenever the launcher opens so newly installed
/// applications show up without blocking the opening animation. At most one
/// scan is in flight at a time.
pub fn refresh_apps_async(tx: calloop::channel::Sender<crate::AppEvent>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    if ACTIVE.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("launcher-refresh".into())
        .spawn(move || {
            let apps = scan_apps();
            let frecency = load_frecency();
            ACTIVE.store(false, Ordering::Release);
            let _ = tx.send(crate::AppEvent::LauncherData { apps, frecency });
        });
    if spawned.is_err() {
        ACTIVE.store(false, Ordering::Release);
    }
}

pub fn scan_apps() -> Vec<AppEntry> {
    let mut entries = Vec::new();
    for root in desktop_roots() {
        walk_desktop(&root, &mut entries, 0);
    }
    entries.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
    // Deduplicate by id, keeping the first (user overrides system).
    let mut seen = std::collections::HashSet::new();
    entries.retain(|entry| seen.insert(entry.id.clone()));
    entries
}

fn walk_desktop(dir: &Path, out: &mut Vec<AppEntry>, depth: usize) {
    if depth > 3 {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_desktop(&path, out, depth + 1);
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        if let Some(app) = parse_desktop(&path) {
            out.push(app);
        }
    }
}

fn parse_desktop(path: &Path) -> Option<AppEntry> {
    let text = crate::config::read_regular_text(path, 1024 * 1024)?;
    let mut in_entry = false;
    let mut name = String::new();
    let mut generic = String::new();
    let mut keywords = String::new();
    let mut exec = String::new();
    let mut icon = String::new();
    let mut terminal = false;
    let mut hidden = false;
    let mut no_display = false;
    let mut kind = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.contains('[') {
            continue;
        }
        let value = value.trim();
        match key {
            "Type" => kind = value.to_string(),
            "Name" => name = value.to_string(),
            "GenericName" => generic = value.to_string(),
            "Keywords" => keywords = value.to_string(),
            "Exec" => exec = value.to_string(),
            "Icon" => icon = value.to_string(),
            "Terminal" => terminal = value.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = value.eq_ignore_ascii_case("true"),
            "NoDisplay" => no_display = value.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    if name.is_empty() || exec.is_empty() || hidden || no_display || kind != "Application" {
        return None;
    }
    let id = path.file_name()?.to_string_lossy().to_string();
    let keywords = keywords
        .split(';')
        .filter(|k| !k.is_empty())
        .map(|k| k.to_ascii_lowercase())
        .collect();
    Some(AppEntry {
        id,
        name_lower: name.to_ascii_lowercase(),
        name,
        generic_lower: generic.to_ascii_lowercase(),
        keywords,
        exec,
        icon,
        terminal,
    })
}

fn strip_field_codes(exec: &str) -> Vec<String> {
    let mut cleaned = String::new();
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            if let Some(&next) = chars.peek() {
                if next == '%' {
                    cleaned.push('%');
                    chars.next();
                    continue;
                }
                if next.is_ascii_alphabetic() {
                    chars.next();
                    // Leave a space so `app %U` does not glue arguments.
                    cleaned.push(' ');
                    continue;
                }
            }
        }
        cleaned.push(c);
    }
    split_command(&cleaned)
}

fn split_command(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in command.chars() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                current.push(c);
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            ' ' | '\t' => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn launch_app(app: &AppEntry, cfg: &Config) {
    let mut args = strip_field_codes(&app.exec);
    if args.is_empty() {
        return;
    }
    let program = args.remove(0);
    let mut cmd = if app.terminal && !cfg.general.terminal.is_empty() {
        let mut cmd = Command::new(&cfg.general.terminal);
        cmd.arg("-e").arg(program);
        cmd
    } else {
        Command::new(program)
    };
    cmd.args(args);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());
    match cmd.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(err) => {
            crate::notifications::log(&format!("launch {}: {err}", app.name));
        }
    }
}

fn load_emoji() -> Vec<EmojiEntry> {
    let path = crate::config::home().join(".config/quickshell/data/EmojiData.qml");
    let mut entries = Vec::new();
    if let Some(text) = crate::config::read_regular_text(&path, 16 * 1024 * 1024) {
        let mut inside = false;
        for line in text.lines() {
            let line = line.trim();
            if line.contains("readonly property var list") {
                inside = true;
                continue;
            }
            if !inside {
                continue;
            }
            if line.starts_with(']') {
                break;
            }
            let line = line.trim_end_matches(',');
            if !line.starts_with('[') {
                continue;
            }
            if let Ok(parts) = serde_json::from_str::<Vec<String>>(line) {
                if parts.len() >= 2 {
                    let name_lower = parts[1].to_ascii_lowercase();
                    let keywords = parts.get(2).cloned().unwrap_or_default();
                    let search_lower =
                        format!("{name_lower} {}", keywords.to_ascii_lowercase());
                    entries.push(EmojiEntry {
                        emoji: parts[0].clone(),
                        name: parts[1].clone(),
                        name_lower,
                        search_lower,
                    });
                }
            }
        }
    }
    if entries.is_empty() {
        for (emoji, name, keywords) in [
            ("😀", "Grinning face", "smile happy"),
            ("😂", "Tears of joy", "lol laugh cry"),
            ("😍", "Heart eyes", "love crush"),
            ("😎", "Sunglasses", "cool"),
            ("🤔", "Thinking", "hmm"),
            ("👍", "Thumbs up", "yes ok"),
            ("👎", "Thumbs down", "no"),
            ("❤️", "Red heart", "love"),
            ("🔥", "Fire", "hot lit"),
            ("✨", "Sparkles", "stars"),
            ("🎉", "Party", "celebrate"),
            ("💀", "Skull", "dead"),
            ("🚀", "Rocket", "launch"),
            ("☕", "Coffee", "drink"),
            ("🌙", "Moon", "night"),
            ("⭐", "Star", "favorite"),
        ] {
            let name_lower = name.to_ascii_lowercase();
            let search_lower = format!("{name_lower} {}", keywords.to_ascii_lowercase());
            entries.push(EmojiEntry {
                emoji: emoji.into(),
                name: name.into(),
                name_lower,
                search_lower,
            });
        }
    }
    entries
}

// ---- fuzzy -----------------------------------------------------------------

pub fn fuzzy_score(query: &str, target: &str) -> f64 {
    let mut needle_len = 0usize;
    let target_len = target.chars().count();
    let mut raw = 0.0;
    let mut from = 0usize;
    let mut prev: i32 = -2;
    for ch in query.chars().filter(|c| !c.is_whitespace()) {
        needle_len += 1;
        let mut found = None;
        let mut before = if from > 0 {
            target.chars().nth(from - 1)
        } else {
            None
        };
        for (i, c) in target.chars().enumerate().skip(from) {
            if c == ch {
                found = Some((i, before));
                break;
            }
            before = Some(c);
        }
        let Some((at, before)) = found else {
            return 0.0;
        };
        let mut gain = 1.0;
        if at as i32 == prev + 1 {
            gain += 3.0;
        }
        if at == 0 || matches!(before, Some(' ' | '-' | '_' | '.')) {
            gain += 4.0;
        }
        raw += gain;
        prev = at as i32;
        from = at + 1;
    }
    if needle_len == 0 {
        return 0.0;
    }
    let penalty = target_len as f64 - needle_len as f64;
    (20.0 + raw * 6.0 - penalty).clamp(1.0, 250.0)
}

fn edit_distance(a: &[char], b: &[char]) -> usize {
    let m = a.len();
    let n = b.len();
    if m.abs_diff(n) > 2 {
        return 3;
    }
    // Small stack DP (three rows keep the transposition row available).
    // Desktop app/emoji words are far below this; longer strings fall back.
    const MAX: usize = 96;
    if n < MAX {
        let mut d = [[0u32; MAX]; 3];
        for (i, cell) in d[0][..=n].iter_mut().enumerate() {
            *cell = i as u32;
        }
        for i in 1..=m {
            let cur = i % 3;
            let prev = (i + 2) % 3;
            let prev2 = (i + 1) % 3;
            d[cur][0] = i as u32;
            for j in 1..=n {
                let cost = u32::from(a[i - 1] != b[j - 1]);
                let mut value = (d[prev][j] + 1)
                    .min(d[cur][j - 1] + 1)
                    .min(d[prev][j - 1] + cost);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    value = value.min(d[prev2][j - 2] + 1);
                }
                d[cur][j] = value;
            }
        }
        return d[m % 3][n] as usize;
    }
    let mut d = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=n {
        d[0][j] = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            let mut value = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                value = value.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = value;
        }
    }
    d[m][n]
}

fn edit_distance_prefix(a: &[char], word: &str, len: usize) -> usize {
    const MAX: usize = 96;
    if len <= MAX {
        let mut buf = ['\0'; MAX];
        let mut n = 0usize;
        for c in word.chars().take(len) {
            buf[n] = c;
            n += 1;
        }
        edit_distance(a, &buf[..n])
    } else {
        let owned: Vec<char> = word.chars().take(len).collect();
        edit_distance(a, &owned)
    }
}

pub fn typo_score(query: &str, name: &str) -> f64 {
    let q: Vec<char> = query.chars().collect();
    if q.len() < 4 {
        return 0.0;
    }
    let max_dist = if q.len() >= 7 { 2 } else { 1 };
    let min_len = q.len().saturating_sub(1);
    let max_len = q.len() + 1;
    let mut best = 3;
    let mut check = |word: &str| {
        let word_len = word.chars().count();
        if word_len < min_len {
            return;
        }
        for len in min_len..=max_len.min(word_len) {
            best = best.min(edit_distance_prefix(&q, word, len));
        }
    };
    check(name);
    for word in name.split([' ', '-', '_', '.']) {
        if !word.is_empty() {
            check(word);
        }
    }
    if best <= max_dist {
        220.0 - best as f64 * 30.0
    } else {
        0.0
    }
}

// ---- calculator ------------------------------------------------------------

pub fn evaluate(expr: &str) -> Option<String> {
    if expr.len() > MAX_EVAL_BYTES {
        return None;
    }
    let mut s = expr
        .to_ascii_lowercase()
        .replace(',', ".")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if s.is_empty() {
        return None;
    }
    if s.chars()
        .any(|c| !(c.is_ascii_digit() || c.is_ascii_alphabetic() || "+-*/%^(). ".contains(c)))
    {
        return None;
    }
    let words: Vec<String> = split_identifiers(&s);
    for word in words {
        if !matches!(
            word.as_str(),
            "sqrt"
                | "sin"
                | "cos"
                | "tan"
                | "asin"
                | "acos"
                | "atan"
                | "abs"
                | "floor"
                | "ceil"
                | "round"
                | "exp"
                | "ln"
                | "log"
                | "pi"
                | "e"
                | "mod"
        ) {
            return None;
        }
    }
    s = apply_percent(&s)?;
    let mut parser = Parser::new(&s);
    let value = parser.parse_expression()?;
    parser.skip_space();
    if !parser.at_end() {
        return None;
    }
    if !value.is_finite() {
        return None;
    }
    let rounded = (value * 1e12).round() / 1e12;
    if rounded == 0.0 {
        return Some("0".into());
    }
    Some(format!("{rounded}"))
}

fn split_identifiers(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for c in s.chars() {
        if c.is_ascii_alphabetic() {
            current.push(c);
        } else if !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn apply_percent(input: &str) -> Option<String> {
    let mut s = input.to_string();
    while let Some(i) = s.find('%') {
        let bytes = s.as_bytes();
        let mut j = i as i32 - 1;
        while j >= 0 && bytes[j as usize] == b' ' {
            j -= 1;
        }
        let num_end = (j + 1) as usize;
        if j >= 0 && bytes[j as usize] == b')' {
            let mut depth = 0i32;
            while j >= 0 {
                if bytes[j as usize] == b')' {
                    depth += 1;
                } else if bytes[j as usize] == b'(' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j -= 1;
            }
            if j < 0 {
                return None;
            }
            j -= 1;
        } else {
            while j >= 0 && (bytes[j as usize].is_ascii_digit() || bytes[j as usize] == b'.') {
                j -= 1;
            }
        }
        let num_start = (j + 1) as usize;
        if num_start >= num_end {
            return None;
        }
        let num = &s[num_start..num_end];
        let mut k = num_start as i32 - 1;
        while k >= 0 && bytes[k as usize] == b' ' {
            k -= 1;
        }
        let mut left = String::new();
        let mut left_start = 0usize;
        if k >= 0 && (bytes[k as usize] == b'+' || bytes[k as usize] == b'-') {
            let mut depth = 0i32;
            let mut l = k - 1;
            while l >= 0 {
                if bytes[l as usize] == b')' {
                    depth += 1;
                } else if bytes[l as usize] == b'(' {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                l -= 1;
            }
            left_start = (l + 1) as usize;
            left = s[left_start..k as usize].to_string();
        }
        let op = if k >= 0 { bytes[k as usize] as char } else { ' ' };
        if !left.trim().is_empty() {
            s = format!(
                "{}({})*(1{}({}/100)){}",
                &s[..left_start],
                left,
                op,
                num,
                &s[i + 1..]
            );
        } else {
            s = format!("{}({}/100){}", &s[..num_start], num, &s[i + 1..]);
        }
    }
    Some(s)
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
}

const MAX_PARSE_DEPTH: usize = 64;

impl Parser {
    fn new(s: &str) -> Self {
        Self {
            chars: s.chars().collect(),
            pos: 0,
            depth: 0,
        }
    }

    fn enter(&mut self) -> Option<()> {
        if self.depth >= MAX_PARSE_DEPTH {
            None
        } else {
            self.depth += 1;
            Some(())
        }
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn at_end(&self) -> bool {
        self.pos >= self.chars.len()
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(c) if c.is_whitespace()) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, c: char) -> bool {
        self.skip_space();
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_expression(&mut self) -> Option<f64> {
        let mut value = self.parse_term()?;
        loop {
            self.skip_space();
            match self.peek() {
                Some('+') => {
                    self.pos += 1;
                    value += self.parse_term()?;
                }
                Some('-') => {
                    self.pos += 1;
                    value -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Some(value)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut value = self.parse_power()?;
        loop {
            self.skip_space();
            let save = self.pos;
            let is_mod = self.consume_word("mod");
            if !is_mod {
                self.pos = save;
            }
            match self.peek() {
                Some('*') if !is_mod => {
                    self.pos += 1;
                    value *= self.parse_power()?;
                }
                Some('/') if !is_mod => {
                    self.pos += 1;
                    value /= self.parse_power()?;
                }
                Some('%') if !is_mod => {
                    self.pos += 1;
                    value %= self.parse_power()?;
                }
                _ if is_mod => {
                    value %= self.parse_power()?;
                }
                _ => break,
            }
        }
        Some(value)
    }

    fn consume_word(&mut self, word: &str) -> bool {
        self.skip_space();
        let chars: Vec<char> = word.chars().collect();
        if self.pos + chars.len() <= self.chars.len()
            && self.chars[self.pos..self.pos + chars.len()] == chars[..]
        {
            let after = self.chars.get(self.pos + chars.len());
            if after.map(|c| !c.is_ascii_alphabetic()).unwrap_or(true) {
                self.pos += chars.len();
                return true;
            }
        }
        false
    }

    fn parse_power(&mut self) -> Option<f64> {
        let value = self.parse_unary()?;
        self.skip_space();
        if self.eat('^') {
            self.enter()?;
            let exponent = self.parse_power();
            self.leave();
            return Some(value.powf(exponent?));
        }
        Some(value)
    }

    fn parse_unary(&mut self) -> Option<f64> {
        self.skip_space();
        if self.eat('-') {
            self.enter()?;
            let value = self.parse_unary();
            self.leave();
            return Some(-value?);
        }
        if self.eat('+') {
            self.enter()?;
            let value = self.parse_unary();
            self.leave();
            return value;
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Option<f64> {
        self.skip_space();
        if self.eat('(') {
            self.enter()?;
            let value = self.parse_expression();
            self.leave();
            let value = value?;
            if !self.eat(')') {
                return None;
            }
            return Some(value);
        }
        if let Some(c) = self.peek() {
            if c.is_ascii_digit() || c == '.' {
                return self.parse_number();
            }
            if c.is_ascii_alphabetic() {
                return self.parse_identifier();
            }
        }
        None
    }

    fn parse_number(&mut self) -> Option<f64> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit() || c == '.') {
            self.pos += 1;
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        text.parse().ok()
    }

    fn parse_identifier(&mut self) -> Option<f64> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_alphabetic()) {
            self.pos += 1;
        }
        let name: String = self.chars[start..self.pos].iter().collect();
        match name.as_str() {
            "pi" => Some(std::f64::consts::PI),
            "e" => Some(std::f64::consts::E),
            "sqrt" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "abs" | "floor"
            | "ceil" | "round" | "exp" | "ln" | "log" => {
                self.skip_space();
                self.enter()?;
                let value = if self.eat('(') {
                    let v = self.parse_expression();
                    if v.is_none() || !self.eat(')') {
                        self.leave();
                        return None;
                    }
                    v?
                } else {
                    let v = self.parse_unary();
                    let v = v?;
                    v
                };
                self.leave();
                Some(match name.as_str() {
                    "sqrt" => value.sqrt(),
                    "sin" => value.sin(),
                    "cos" => value.cos(),
                    "tan" => value.tan(),
                    "asin" => value.asin(),
                    "acos" => value.acos(),
                    "atan" => value.atan(),
                    "abs" => value.abs(),
                    "floor" => value.floor(),
                    "ceil" => value.ceil(),
                    "round" => value.round(),
                    "exp" => value.exp(),
                    "ln" => value.ln(),
                    "log" => value.log10(),
                    _ => unreachable!(),
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> Entry {
        Entry {
            kind: EntryKind::App,
            name: name.to_string(),
            generic: String::new(),
            glyph: EntryIcon::Svg(Icon::Apps),
            value: String::new(),
            app_index: None,
            clipboard_index: None,
            enter: None,
        }
    }

    fn app(id: &str) -> AppEntry {
        AppEntry {
            id: id.to_string(),
            name: id.to_string(),
            name_lower: id.to_lowercase(),
            generic_lower: String::new(),
            keywords: Vec::new(),
            exec: id.to_string(),
            icon: String::new(),
            terminal: false,
        }
    }

    #[test]
    fn install_apps_refreshes_when_the_list_changes() {
        let mut l = Launcher::new();
        let first = vec![app("a"), app("b")];
        assert!(l.install_apps(first.clone(), HashMap::new()));
        assert!(!l.install_apps(first, HashMap::new()));
        let mut updated = vec![app("a"), app("b"), app("c")];
        assert!(l.install_apps(updated.clone(), HashMap::new()));
        assert_eq!(l.apps, updated);
        updated[0].name.push_str(" renamed");
        assert!(l.install_apps(updated.clone(), HashMap::new()));
        assert_eq!(l.apps, updated);
    }

    #[test]
    fn wheel_scroll_keeps_selected_visible_row() {
        let mut l = Launcher::new();
        l.results = (0..10).map(|i| entry(&format!("app{i}"))).collect();
        l.selected = 1; // 2nd visible row
        l.scroll = 0.0;
        l.scroll_rows(1.0, 6);
        assert_eq!(l.scroll, 1.0);
        assert_eq!(l.selected, 2);
        assert!(((l.selected as f32 - l.scroll) - 1.0).abs() < 0.001);
        l.scroll_rows(1.0, 6);
        assert_eq!(l.scroll, 2.0);
        assert_eq!(l.selected, 3);
        // Clamping at the bottom does not move the selection.
        l.scroll_rows(20.0, 6);
        assert_eq!(l.scroll, 4.0);
        assert_eq!(l.selected, 5);
        assert!(((l.selected as f32 - l.scroll) - 1.0).abs() < 0.001);
    }
}
