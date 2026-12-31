use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use calloop::channel::Sender;
use smithay_client_toolkit::seat::keyboard::{Keysym, Modifiers};

use crate::config::Config;
use crate::hyprland::{self, HyprEvent};
use crate::icons::{Icon, IconStore, WEIGHT_BOLD, WEIGHT_MEDIUM, WEIGHT_REGULAR};
use tiny_skia::Pixmap;

use crate::images::{DecodedImage, ImageStore};
use crate::launcher::{EntryIcon, EntryKind, Launcher, Mode};
use crate::media::{self, MpdState, MprisState};
use crate::notifications::{ImageRef, Notification, NotifShared};
use crate::text::FontSet;
use crate::theme::{self, Theme};
use crate::tray::{self, TrayEvent, TrayItem, TrayMenuEntry};
use crate::volume::{self, VolumeState};
use crate::wallpaper::WallpaperEntry;
use crate::AppEvent;

pub const INSET: f32 = 14.0;
pub const GAP: f32 = 8.0;
/// Material 3 extra-large island corner radius.
pub const RADIUS: f32 = 28.0;
/// Card, row and menu corner radius (M3 medium shape).
pub const CARD_RADIUS: f32 = 12.0;
pub const CLOSE_ZONE: f32 = 34.0;
pub const VOLUME_HEIGHT: f32 = 36.0;
pub const BOTTOM_INSET: f32 = 14.0;
/// Minimum compact-tier width. The configured notification width sets the
/// shared compact width for hover, notifications and tray; the media panel can
/// use an artwork-fitted width between this floor and that compact width.
pub const MEDIA_WIDTH: f32 = 340.0;
pub const TRAY_MENU_WIDTH: f32 = 340.0;
pub const ITEM_HEIGHT: f32 = 52.0;
pub const ITEM_SPACING: f32 = 4.0;
pub const PINNED_LIST_HEIGHT: f32 = 260.0;
pub const EMPTY_HINT_HEIGHT: f32 = 48.0;
/// Compact bar thumbnail / tray circle, matching the original shell geometry.
pub const TRAY_CARD: f32 = 28.0;
pub const TRAY_ICON: f32 = 20.0;
/// Gap between separate tray cards and the media thumbnail/close slot.
pub const TRAY_GAP: f32 = 6.0;
pub const TRAY_INSET: f32 = 8.0;
pub const WORKSPACE_INSET: f32 = 18.0;
/// Artwork corner radius when the hero has morphed into the media panel.
pub const ART_RADIUS: f32 = 12.0;
/// Height of the filled M3 launcher search bar.
pub const SEARCH_FIELD_HEIGHT: f32 = 44.0;
/// Launcher header block: the search bar sits directly under the bar so the
/// input is not pushed low in the panel.
const SEARCH_HEADER_HEIGHT: f32 = SEARCH_FIELD_HEIGHT;
/// Gap between the search header and the result list.
const SEARCH_LIST_GAP: f32 = 6.0;

// Material 3 typography/component metrics shared by layout and painting.
// Small copy is kept at 13 px or larger and the expanded clock/date pair is
// sized to read clearly at arm's length.
pub const CLOCK_PX: f32 = 17.0;
pub const DATE_PX: f32 = 16.0;
/// Workspaces are abstract morphing shapes: 8px dots that stretch into a
/// 20px pill for the focused workspace.
pub const WS_WIDTH_IDLE: f32 = 8.0;
pub const WS_WIDTH_ACTIVE: f32 = 20.0;
pub const WS_HEIGHT: f32 = 8.0;
pub const WS_GAP: f32 = 8.0;
pub const SEARCH_TEXT_PX: f32 = 17.0;
pub const SLIDER_TRACK_H: f32 = 6.0;
/// Extra pointer slop around slider tracks so the round handle (and its hover
/// halo) remains grabbable all the way to either end.
pub const SLIDER_HIT_RADIUS: f32 = 12.0;
pub const MEDIA_TITLE_PX: f32 = 17.0;
pub const MEDIA_ARTIST_PX: f32 = 14.0;
pub const MEDIA_TIME_PX: f32 = 13.0;
pub const OSD_PX: f32 = 38.0;
pub const NOTIF_TITLE_PX: f32 = 16.0;
pub const NOTIF_BODY_PX: f32 = 13.0;
pub const TRAY_ITEM_HEIGHT: f32 = 32.0;
/// Gap between the header bar and the tray menu card.
pub const TRAY_MENU_GAP: f32 = 6.0;
/// Matching top and bottom padding inside the tray menu card.
pub const TRAY_MENU_PAD: f32 = 6.0;
pub const TRAY_MENU_ROW_GAP: f32 = 4.0;
pub const CARD_PAD: f32 = 12.0;
pub const NOTIF_ICON: f32 = 18.0;
/// Timestamp shown at the right edge of a notification title row.
pub const NOTIF_META_PX: f32 = 12.0;
/// Emoji grid cell and gap; row pitch matches ITEM_HEIGHT + ITEM_SPACING.
pub const EMOJI_CELL: f32 = 48.0;
pub const EMOJI_GAP: f32 = 8.0;
pub const EMOJI_STEP: f32 = EMOJI_CELL + EMOJI_GAP;
/// Wallpaper carousel metrics: one large 16:9 card centered with the
/// neighbouring cards peeking in from both sides.
pub const WALLPAPER_GAP: f32 = 14.0;
pub const WALLPAPER_RADIUS: f32 = 12.0;
/// Gap between the centered wallpaper and its selection ring.
pub const WALLPAPER_RING_GAP: f32 = 4.0;
/// Thickness of the selection ring drawn around the centered wallpaper.
pub const WALLPAPER_RING_WIDTH: f32 = 3.0;
/// Vertical breathing room so the ring is never clipped.
const WALLPAPER_PAD: f32 = 8.0;
const WALLPAPER_CENTER_RATIO: f32 = 0.76;
pub const MEDIA_SLIDER_H: f32 = 18.0;
pub const MEDIA_CONTROLS_H: f32 = 36.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Pointer target for a slider track, expanded so dragging works from the
    /// handle even where it overhangs the track at 0% or 100%.
    pub fn slider_hit(track: Rect) -> Self {
        Self {
            x: track.x - SLIDER_HIT_RADIUS,
            y: track.y - SLIDER_HIT_RADIUS,
            w: track.w + 2.0 * SLIDER_HIT_RADIUS,
            h: track.h + 2.0 * SLIDER_HIT_RADIUS,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Integer row spans covering a rounded rectangle for a wl_region. Only the
/// curved corner bands are split per-row; the straight middle is one rect.
/// Spans are conservative (they never include pixels outside the silhouette)
/// so transparent corners stay click-through.
pub fn rounded_region_spans(rect: Rect, radius: f32) -> Vec<(i32, i32, i32, i32)> {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return Vec::new();
    }
    let r = radius.min(rect.w / 2.0).min(rect.h / 2.0).max(0.0);
    let y0 = rect.y.ceil() as i32;
    let y1 = (rect.y + rect.h).floor() as i32;
    let mut spans: Vec<(i32, i32, i32, i32)> = Vec::new();
    for py in y0..y1 {
        let cy = py as f32 + 0.5 - rect.y;
        let dy = if cy < r {
            r - cy
        } else if cy > rect.h - r {
            cy - (rect.h - r)
        } else {
            0.0
        };
        let inset = if dy > 0.0 {
            r - (r * r - dy * dy).max(0.0).sqrt()
        } else {
            0.0
        };
        let left = (rect.x + inset - 0.001).ceil() as i32;
        let right = (rect.x + rect.w - inset + 0.001).floor() as i32;
        let w = right - left;
        if w <= 0 {
            continue;
        }
        if let Some(last) = spans.last_mut() {
            if last.0 == left && last.2 == w && last.1 + last.3 == py {
                last.3 += 1;
                continue;
            }
        }
        spans.push((left, py, w, 1));
    }
    spans
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    None,
    Notifications,
    Launcher,
    Media,
    Wallpaper,
    Tray,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Bar,
    Workspace(i32),
    TrayIcon(usize),
    Thumb,
    NotificationClose(u32),
    NotificationBody(u32),
    NotificationAttachment(u32),
    VolumeMute,
    VolumeTrack,
    MediaPrevious,
    MediaPlay,
    MediaNext,
    MediaSeek,
    MediaClose,
    WallpaperCard(usize),
    WallpaperClose,
    LauncherRow(usize),
    LauncherDelete(usize),
    LauncherInput,
    TrayMenuRow(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drag {
    None,
    Volume,
    Seek,
    TextSelect,
}

/// Material 3 standard easing used by the launch splash reveal.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let curve_x = |t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * x1 + 3.0 * u * t * t * x2 + t * t * t
    };
    let curve_y = |t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * y1 + 3.0 * u * t * t * y2 + t * t * t
    };
    let slope_x = |t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * x1 + 6.0 * u * t * (x2 - x1) + 3.0 * t * t * (1.0 - x2)
    };
    let mut t = x;
    for _ in 0..6 {
        let dx = curve_x(t) - x;
        if dx.abs() < 1e-5 {
            break;
        }
        let d = slope_x(t);
        if d.abs() < 1e-5 {
            break;
        }
        t = (t - dx / d).clamp(0.0, 1.0);
    }
    curve_y(t).clamp(0.0, 1.0)
}

fn m3_standard(t: f32) -> f32 {
    cubic_bezier(0.2, 0.0, 0.0, 1.0, t)
}

#[derive(Clone, Copy, Debug)]
pub struct SpringConfig {
    pub damping: f32,
    pub stiffness: f32,
}

pub const ISLAND_SPRING: SpringConfig = SpringConfig {
    damping: 1.0,
    stiffness: 380.0,
};
pub const SELECTION_SPRING: SpringConfig = SpringConfig {
    damping: 1.0,
    stiffness: 800.0,
};
pub const OPACITY_SPRING: SpringConfig = SpringConfig {
    damping: 1.0,
    stiffness: 1600.0,
};
/// Media artwork card <-> avatar morph, tuned to settle in roughly 300-350 ms.
pub const MEDIA_MORPH_SPRING: SpringConfig = SpringConfig {
    damping: 1.0,
    stiffness: 600.0,
};
/// Launcher list scrolling needs to keep up with 25 Hz key repeat while still
/// easing between rows, so it is stiffer than the selection highlight.
pub const SCROLL_SPRING: SpringConfig = SpringConfig {
    damping: 1.0,
    stiffness: 2400.0,
};
/// Wallpaper carousel slide between centered cards. Critically damped so
/// card switches settle smoothly without overshooting or bouncing.
pub const CAROUSEL_SPRING: SpringConfig = SpringConfig {
    damping: 1.0,
    stiffness: 1700.0,
};

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    value: f32,
    velocity: f32,
    target: f32,
    time: Instant,
    delay_until: Option<Instant>,
    config: SpringConfig,
    /// Distance-based stiffness multiplier captured on each retarget. Keeping
    /// it fixed until the next retarget preserves analytic frame-rate
    /// independence while letting far jumps snap into motion faster.
    stiffness_scale: f32,
}

/// Stronger spring for targets further away; near targets keep the base feel.
/// The scale stays modest and capped so far jumps stay visibly animated
/// instead of snapping/teleporting.
fn spring_distance_scale(distance: f32) -> f32 {
    if !distance.is_finite() || distance <= 0.0 {
        return 1.0;
    }
    (1.0 + distance * 0.008).min(2.5)
}

impl Spring {
    pub fn new(config: SpringConfig, value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
            target: value,
            time: Instant::now(),
            delay_until: None,
            config,
            stiffness_scale: 1.0,
        }
    }

    pub fn island(value: f32) -> Self {
        Self::new(ISLAND_SPRING, value)
    }

    pub fn selection(value: f32) -> Self {
        Self::new(SELECTION_SPRING, value)
    }

    pub fn opacity(value: f32) -> Self {
        Self::new(OPACITY_SPRING, value)
    }

    pub fn set(&mut self, target: f32, duration: f32, now: Instant) {
        self.set_delayed(target, duration, 0.0, now);
    }

    /// Delay is kept for reveals so the container can lead and its content
    /// can follow, while retargeting still preserves the spring velocity.
    pub fn set_delayed(&mut self, target: f32, duration: f32, delay: f32, now: Instant) {
        if !target.is_finite() {
            return;
        }
        if (target - self.target).abs() < 0.0005 {
            return;
        }
        if duration <= 0.0 {
            self.jump(target);
            return;
        }
        let (value, mut velocity) = self.eval(now);
        self.value = value;
        self.time = now;
        self.target = target;
        self.stiffness_scale = spring_distance_scale((target - value).abs());
        // At critical damping, a retarget can inherit more velocity than the
        // new target can absorb without crossing it. Cap the incoming speed
        // at the critical rate so retargets never rebound past the target.
        if (self.config.damping - 1.0).abs() < 1e-4 {
            let omega = (self.config.stiffness * self.stiffness_scale).sqrt();
            let x0 = value - target;
            let limit = -omega * x0;
            if x0 < 0.0 {
                velocity = velocity.min(limit);
            } else if x0 > 0.0 {
                velocity = velocity.max(limit);
            }
        }
        self.velocity = velocity;
        self.delay_until = if delay > 0.0 {
            Some(now + Duration::from_secs_f32(delay))
        } else {
            None
        };
    }

    pub fn set_linear(&mut self, target: f32, duration: f32, now: Instant) {
        self.set(target, duration, now);
    }

    pub fn jump(&mut self, target: f32) {
        if !target.is_finite() {
            return;
        }
        self.value = target;
        self.velocity = 0.0;
        self.target = target;
        self.stiffness_scale = 1.0;
        self.delay_until = None;
        self.time = Instant::now();
    }

    fn eval(&self, now: Instant) -> (f32, f32) {
        let elapsed = match self.delay_until {
            Some(until) if now < until => return (self.value, 0.0),
            Some(until) => {
                let dt = now.duration_since(until).as_secs_f32();
                if dt <= 0.0 {
                    return (self.value, self.velocity);
                }
                dt
            }
            None => {
                if now <= self.time {
                    return (self.value, self.velocity);
                }
                now.duration_since(self.time).as_secs_f32()
            }
        };
        let x0 = self.value - self.target;
        let v0 = self.velocity;
        let omega0 = (self.config.stiffness * self.stiffness_scale).sqrt();
        let zeta = self.config.damping;
        if (zeta - 1.0).abs() < 1e-4 {
            let e = (-omega0 * elapsed).exp();
            let a = v0 + omega0 * x0;
            let x = e * (x0 + a * elapsed);
            let v = e * (v0 - omega0 * a * elapsed);
            (self.target + x, v)
        } else if zeta < 1.0 {
            let omega_d = omega0 * (1.0 - zeta * zeta).max(1e-6).sqrt();
            let e = (-zeta * omega0 * elapsed).exp();
            let a = x0;
            let b = (v0 + zeta * omega0 * x0) / omega_d;
            let (sin, cos) = (omega_d * elapsed).sin_cos();
            let x = e * (a * cos + b * sin);
            let v = e
                * (-zeta * omega0 * (a * cos + b * sin)
                    + omega_d * (-a * sin + b * cos));
            (self.target + x, v)
        } else {
            // Overdamped (not used by the current tokens, kept well-defined).
            let root = omega0 * (zeta * zeta - 1.0).sqrt();
            let r1 = -zeta * omega0 + root;
            let r2 = -zeta * omega0 - root;
            let c1 = (v0 - r2 * x0) / (r1 - r2);
            let c2 = x0 - c1;
            let e1 = (r1 * elapsed).exp();
            let e2 = (r2 * elapsed).exp();
            let x = c1 * e1 + c2 * e2;
            let v = c1 * r1 * e1 + c2 * r2 * e2;
            (self.target + x, v)
        }
    }

    fn settled(value: f32, velocity: f32, target: f32) -> bool {
        (value - target).abs() < 0.005 && velocity.abs() < 0.05
    }

    pub fn step(&mut self, now: Instant) {
        let (value, velocity) = self.eval(now);
        if Self::settled(value, velocity, self.target) {
            self.value = self.target;
            self.velocity = 0.0;
            self.delay_until = None;
            self.time = now;
        } else {
            self.value = value;
            self.velocity = velocity;
            self.time = now;
            if self.delay_until.is_some_and(|until| now >= until) {
                self.delay_until = None;
            }
        }
    }

    pub fn value(&self, now: Instant) -> f32 {
        let (value, velocity) = self.eval(now);
        if Self::settled(value, velocity, self.target) {
            self.target
        } else {
            value
        }
    }

    pub fn active(&self, now: Instant) -> bool {
        let (value, velocity) = self.eval(now);
        !Self::settled(value, velocity, self.target)
    }
}

/// Signed shortest cyclic offset of `item` from `center`.
fn cyclic_offset(item: f32, center: f32, count: f32) -> f32 {
    if !(count > 0.0) {
        return 0.0;
    }
    let mut d = (item - center).rem_euclid(count);
    if d > count / 2.0 {
        d -= count;
    }
    d
}

/// Step an index forward/backward with wraparound for non-empty lists.
fn wrapped_index(index: usize, delta: i32, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    (index as i64 + delta as i64).rem_euclid(count as i64) as usize
}

/// Alpha for item index in a fading list. The first row follows the reveal
/// directly; later rows arrive a little behind it, and every row reaches 1.0
/// when the reveal reaches 1.0.
fn stagger_alpha(reveal: f32, index: usize, step: f32) -> f32 {
    let shift = index as f32 * step;
    (reveal * (1.0 + shift) - shift).clamp(0.0, 1.0)
}

#[derive(Clone, Debug)]
pub struct Anims {
    pub width: Spring,
    pub height: Spring,
    pub date: Spring,
    /// Gap between the date slot and the time, collapsing together with the
    /// slot so the labels never touch.
    pub date_gap: Spring,
    pub workspaces: Spring,
    /// Per-item width (active indicator pill width when focused, compact width
    /// otherwise).
    pub ws_widths: [Spring; 5],
    pub ws_active: [Spring; 5],
    pub notif_reveal: Spring,
    pub volume_reveal: Spring,
    /// Shared-element morph between the launcher search input (0) and the
    /// hover volume slider (1).
    pub control_morph: Spring,
    pub media_reveal: Spring,
    /// Fade for the media transport controls, delayed slightly behind the panel.
    pub media_controls: Spring,
    /// Content reveals for list-style panels.
    pub launcher_reveal: Spring,
    /// Animated launcher scroll position in pixels; follows the integer row
    /// target so keyboard/wheel scrolling moves the content smoothly.
    pub launcher_scroll: Spring,
    pub wallpaper_reveal: Spring,
    pub wallpaper_slide: Spring,
    pub tray_reveal: Spring,
    pub hero: Spring,
    pub hero_opacity: Spring,
    pub osd: Spring,
    pub volume: Spring,
    /// Muted slash visibility, eased independently from the level spring.
    pub volume_mute: Spring,
    pub media_progress: Spring,
    /// Paused artwork desaturation/darkening, animated on play-state changes.
    pub media_dim: Spring,
    /// Play/pause shape-morph progress (0 play triangle, 1 pause bars).
    pub media_play: Spring,
}

impl Anims {
    fn new() -> Self {
        Self {
            width: Spring::island(0.0),
            height: Spring::island(0.0),
            date: Spring::island(0.0),
            date_gap: Spring::island(0.0),
            workspaces: Spring::selection(0.0),
            ws_widths: [Spring::selection(WS_WIDTH_IDLE); 5],
            ws_active: [Spring::selection(0.0); 5],
            notif_reveal: Spring::opacity(0.0),
            volume_reveal: Spring::opacity(0.0),
            control_morph: Spring::island(1.0),
            media_reveal: Spring::opacity(0.0),
            media_controls: Spring::opacity(0.0),
            launcher_reveal: Spring::opacity(0.0),
            launcher_scroll: Spring::new(SCROLL_SPRING, 0.0),
            wallpaper_reveal: Spring::opacity(0.0),
            wallpaper_slide: Spring::new(CAROUSEL_SPRING, 0.0),
            tray_reveal: Spring::opacity(0.0),
            hero: Spring::new(MEDIA_MORPH_SPRING, 0.0),
            hero_opacity: Spring::opacity(0.0),
            osd: Spring::opacity(0.0),
            volume: Spring::selection(0.0),
            volume_mute: Spring::opacity(0.0),
            media_progress: Spring::selection(0.0),
            media_dim: Spring::opacity(0.0),
            media_play: Spring::selection(0.0),
        }
    }

    /// Materialize every spring at `now`. Called once per frame before layout
    /// queries so velocity is retained across retargets and integration is
    /// driven by compositor frame callbacks.
    fn step(&mut self, now: Instant) {
        self.width.step(now);
        self.height.step(now);
        self.date.step(now);
        self.date_gap.step(now);
        self.workspaces.step(now);
        for t in self.ws_widths.iter_mut() {
            t.step(now);
        }
        for t in self.ws_active.iter_mut() {
            t.step(now);
        }
        self.notif_reveal.step(now);
        self.volume_reveal.step(now);
        self.control_morph.step(now);
        self.media_reveal.step(now);
        self.media_controls.step(now);
        self.launcher_reveal.step(now);
        self.launcher_scroll.step(now);
        self.wallpaper_reveal.step(now);
        self.wallpaper_slide.step(now);
        self.tray_reveal.step(now);
        self.hero.step(now);
        self.hero_opacity.step(now);
        self.osd.step(now);
        self.volume.step(now);
        self.volume_mute.step(now);
        self.media_progress.step(now);
        self.media_dim.step(now);
        self.media_play.step(now);
    }

    fn active(&self, now: Instant) -> bool {
        self.width.active(now)
            || self.height.active(now)
            || self.date.active(now)
            || self.date_gap.active(now)
            || self.workspaces.active(now)
            || self.ws_widths.iter().any(|t| t.active(now))
            || self.ws_active.iter().any(|t| t.active(now))
            || self.notif_reveal.active(now)
            || self.volume_reveal.active(now)
            || self.control_morph.active(now)
            || self.media_reveal.active(now)
            || self.media_controls.active(now)
            || self.launcher_reveal.active(now)
            || self.launcher_scroll.active(now)
            || self.wallpaper_reveal.active(now)
            || self.wallpaper_slide.active(now)
            || self.tray_reveal.active(now)
            || self.hero.active(now)
            || self.hero_opacity.active(now)
            || self.osd.active(now)
            || self.volume.active(now)
            || self.volume_mute.active(now)
            || self.media_progress.active(now)
            || self.media_dim.active(now)
            || self.media_play.active(now)
    }
}

#[derive(Clone, Debug, Default)]
pub struct MediaView {
    pub active: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub length: f64,
    pub position: f64,
    pub art_url: String,
    pub can_seek: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_toggle: bool,
    pub mpd: bool,
}

#[derive(Clone, Debug)]
pub struct CardLayout {
    pub rect: Rect,
    pub id: u32,
    pub summary: String,
    pub icon: Option<ImageRef>,
    pub attachment: Option<ImageRef>,
    pub attachment_rect: Option<Rect>,
    pub close_hover: bool,
    /// Optional receive time shown at the right of the title row.
    pub time: Option<String>,
    /// Body lines wrapped for this card's width, cached so each animation
    /// frame does not re-run word wrapping in layout and again in paint.
    pub body_lines: Arc<Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct VolumeLayout {
    pub rect: Rect,
    pub radius: f32,
    pub track: Rect,
    pub mute: Rect,
    pub glyph: Icon,
    /// Independent volume wave layer opacities, easing between level states.
    pub waves: [f32; 2],
    /// Muted slash opacity.
    pub mute_opacity: f32,
    pub percent: String,
    pub muted: bool,
    pub display: f32,
    pub track_hover: bool,
}

/// Shared Search <-> Volume icon state while the launcher and hover volume
/// card swap their leading control.
#[derive(Clone, Debug)]
pub struct SharedIconLayout {
    /// 0 = Search magnifier, 1 = current-volume speaker.
    pub progress: f32,
    pub cx: f32,
    pub cy: f32,
    pub size: f32,
    pub alpha: f32,
    pub search_weight: f32,
    pub volume_weight: f32,
    pub search_primary: bool,
    pub muted: bool,
    pub waves: [f32; 2],
    pub mute_opacity: f32,
}

#[derive(Clone, Debug)]
pub struct ControlLayout {
    pub rect: Rect,
    pub glyph: Icon,
    pub size: f32,
    pub enabled: bool,
    pub hovered: bool,
    /// Filled M3 primary button (the play/pause transport control).
    pub filled: bool,
    /// Per-control reveal alpha (staggered slightly after the panel opens).
    pub alpha: f32,
}

#[derive(Clone, Debug)]
pub struct MediaLayout {
    pub title: String,
    pub artist: String,
    pub title_rect: Rect,
    pub artist_rect: Rect,
    pub elapsed: String,
    pub total: String,
    pub elapsed_rect: Rect,
    pub total_rect: Rect,
    pub track: Rect,
    pub progress: f32,
    pub can_seek: bool,
    pub seek_hover: bool,
    pub controls: Vec<ControlLayout>,
    /// Play/pause shape-morph progress (0 = play, 1 = pause).
    pub play_progress: f32,
}

#[derive(Clone, Debug)]
pub struct RowLayout {
    pub rect: Rect,
    pub icon_rect: Rect,
    pub name: String,
    pub generic: String,
    pub glyph: EntryIcon,
    pub icon: Option<String>,
    pub image: bool,
    pub selected: bool,
    pub confirming: bool,
    /// Clipboard rows get a compact per-item delete button.
    pub delete: Option<Rect>,
    pub delete_hover: bool,
    pub alpha: f32,
    /// Vertical slide-in offset used when a surviving row moves after a filter change.
    pub slide_y: f32,
}

#[derive(Clone, Debug)]
pub struct EmojiCellLayout {
    pub rect: Rect,
    /// Stable identity used to slide surviving cells on filter reflow.
    pub key: String,
    pub emoji: String,
    pub selected: bool,
    pub alpha: f32,
    /// Vertical offset while the content slides between views or reflows.
    pub slide_y: f32,
}

#[derive(Clone, Debug)]
pub struct WallpaperCardLayout {
    pub rect: Rect,
    pub path: String,
    pub alpha: f32,
}

#[derive(Clone, Debug)]
pub struct WallpaperLayout {
    pub viewport: Rect,
    pub cards: Vec<WallpaperCardLayout>,
    /// Focus ring around the centered card.
    pub highlight: Rect,
    pub empty: bool,
}

#[derive(Clone, Debug)]
pub struct LauncherLayout {
    pub search_rect: Rect,
    /// Left edge of the query text after horizontal auto-scroll.
    pub query_origin_x: f32,
    pub query_top: f32,
    pub query_clip: Rect,
    pub selection_range: Option<(usize, usize)>,
    pub caret: Option<Rect>,
    pub placeholder: String,
    pub query: String,
    pub glyph: Option<(Icon, Rect, bool)>,
    pub calc: Option<(String, Rect, bool)>,
    /// Name of the selected emoji, shown as a trailing field label.
    pub emoji_name: Option<(String, Rect)>,
    pub list_rect: Rect,
    pub rows: Vec<RowLayout>,
    /// Previous content sliding out during a view switch.
    pub outgoing_rows: Vec<RowLayout>,
    pub outgoing_emoji: Vec<EmojiCellLayout>,
    /// Vertical offset applied to incoming content during a view slide.
    pub content_offset: f32,
    /// Gliding selection highlight shared by rows and emoji cells.
    pub highlight: Option<Rect>,
    pub highlight_radius: f32,
    pub emoji_grid: Vec<EmojiCellLayout>,
    pub scroll_thumb: Option<Rect>,
    pub empty_hint: Option<(String, Rect)>,
    pub splash: Option<(Rect, Option<Icon>, Option<String>)>,
    pub reveal: f32,
}

#[derive(Clone, Debug)]
pub struct MenuRowLayout {
    pub rect: Rect,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    pub checkable: bool,
    pub radio: bool,
    pub checked: bool,
    pub partial: bool,
    pub submenu: bool,
    pub depth: u8,
    pub icon: Option<String>,
    pub hovered: bool,
    pub alpha: f32,
}

#[derive(Clone, Debug)]
pub struct TrayMenuLayout {
    pub rect: Rect,
    pub rows: Vec<MenuRowLayout>,
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub rect: Rect,
    pub action: Action,
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub width: f32,
    pub pill: Rect,
    pub height_anim: f32,
    pub bar: Rect,
    pub workspaces: Vec<(Rect, i32, f32)>,
    pub workspace_focus: f32,
    pub date: Option<(Rect, String)>,
    pub time: (f32, f32, String),
    pub tray: Vec<(Rect, usize)>,
    pub tray_icons: Vec<Option<Arc<DecodedImage>>>,
    pub thumb: Option<Rect>,
    pub notif_cards: Vec<CardLayout>,
    /// Visible rectangle of the pinned notification list. QML's list view is
    /// clipped to its own height, which is smaller than the pill when the list
    /// overflows or the pill shrinks during a close morph.
    pub notif_list: Option<Rect>,
    pub notif_empty: bool,
    pub notif_reveal: f32,
    pub notif_compact: bool,
    pub notif_overflow: bool,
    pub control_morph: f32,
    pub shared_icon: Option<SharedIconLayout>,
    pub volume: Option<VolumeLayout>,
    pub volume_reveal: f32,
    pub media: Option<MediaLayout>,
    pub media_reveal: f32,
    pub media_close: Option<(Rect, bool)>,
    pub wallpaper: Option<WallpaperLayout>,
    pub wallpaper_reveal: f32,
    pub wallpaper_close: Option<(Rect, bool)>,
    pub hero: Option<(Rect, f32, f32)>,
    pub hero_art: String,
    pub hero_image: Option<Arc<DecodedImage>>,
    pub launcher: Option<LauncherLayout>,
    pub tray_menu: Option<TrayMenuLayout>,
    pub osd: Option<(Rect, String, f32)>,
    pub hits: Vec<Hit>,
}

impl Layout {
    pub fn hit(&self, x: f32, y: f32) -> Option<Action> {
        self.hits
            .iter()
            .rev()
            .find(|hit| hit.rect.contains(x, y))
            .map(|hit| hit.action)
    }
}

struct VolumePending {
    expected: VolumeState,
    until: Instant,
}

struct PlayHold {
    mpd: bool,
    playing: bool,
    until: Instant,
}

struct SeekHold {
    mpd: bool,
    target: f64,
    issued: Instant,
    until: Instant,
}

fn volume_states_match(a: &VolumeState, b: &VolumeState) -> bool {
    a.ready == b.ready && a.muted == b.muted && (a.volume - b.volume).abs() < 0.03
}

pub struct Shell {
    pub cfg: Config,
    pub theme: Theme,
    pub fonts: FontSet,
    pub images: ImageStore,
    pub icons: IconStore,
    /// Scratch surface for the fading notification list. Reused across frames
    /// so the overflow path does not allocate on every paint.
    pub notif_buf: Option<Pixmap>,
    /// Snapshot of the pill background under the volume band, taken before
    /// notifications are painted so the band can fade notification content
    /// back to the pill fill without stacking translucent fills.
    pub volume_mask_buf: Vec<u8>,
    /// Wrapped notification body lines keyed by (id, body width bits, line cap).
    /// Cleared whenever the notification list changes; bounded to avoid growth
    /// while the card width animates through many fractional widths.
    notif_wrap_cache: RefCell<HashMap<(u32, u32, u8), Arc<Vec<String>>>>,
    /// Formatted notification time keyed by (id, received_at) so card layout
    /// does not call chrono::Local::now() for every card on every frame.
    notif_time_cache: RefCell<HashMap<(u32, i64), Option<String>>>,
    pub tx: Sender<AppEvent>,
    pub notif: Option<Arc<NotifShared>>,
    pub surface: Surface,
    pub closing: Option<Surface>,
    pub closing_at: Instant,
    pub hovered: bool,
    pub preview: bool,
    pub preview_at: Instant,
    pub notifications: Vec<Notification>,
    pub last_notification_id: i64,
    pub volume: VolumeState,
    volume_pending: Option<VolumePending>,
    play_hold: Option<PlayHold>,
    seek_hold: Option<SeekHold>,
    pub mpd: MpdState,
    pub mpris: MprisState,
    pub last_mpd: bool,
    pub workspaces: Vec<i32>,
    pub focused_ws: i32,
    pub tray_items: Vec<TrayItem>,
    pub active_tray: Option<String>,
    pub tray_menu: Vec<TrayMenuEntry>,
    pub tray_menu_service: String,
    pub tray_menu_path: String,
    pub tray_menu_hovered: bool,
    pub tray_anchor: f32,
    pub menu_close_at: Option<Instant>,
    pub launcher: Launcher,
    pub anims: Anims,
    pub osd: Option<(String, Instant, bool)>,
    pub drag: Drag,
    pub drag_value: f32,
    pub menu_hover_row: Option<usize>,
    pub pointer: (f32, f32),
    pub hover_action: Option<Action>,
    pub modifiers: Modifiers,
    caret_visible: bool,
    caret_next: Instant,
    pub notif_scroll: f32,
    pub clock_minute: i64,
    pub last_minute: i64,
    clock_time: String,
    clock_date: String,
    clock_time_w: f32,
    clock_date_w: f32,
    pub art_ratio: f32,
    pub art_path: String,
    last_results_rev: u64,
    last_mode: Option<Mode>,
    last_rows: Vec<RowLayout>,
    last_emoji: Vec<EmojiCellLayout>,
    outgoing_rows: Vec<RowLayout>,
    outgoing_emoji: Vec<EmojiCellLayout>,
    content_slide: bool,
    row_transition_at: Option<Instant>,
    /// Four springs (x, y, w, h) for the launcher selection highlight so
    /// arrow-key selection changes glide between rows/grid cells.
    launcher_highlight: [Spring; 4],
    launcher_highlight_target: Option<Rect>,
    /// Wallpapers shown by the standalone wallpaper surface.
    wallpapers: Vec<WallpaperEntry>,
    wallpaper_selected: usize,
    /// Debounced live wallpaper preview while hovering the wallpaper carousel.
    wallpaper_pending: Option<(PathBuf, Instant)>,
    /// Path last applied through the wallpaper carousel, so Enter/hover
    /// don't re-apply the same image needlessly.
    wallpaper_previewed: Option<String>,
    wallpaper_requested: HashSet<PathBuf>,
    image_requests: HashSet<(String, u32)>,
    wallpaper_last_selected: Option<usize>,
    wallpaper_last_count: usize,
    /// Side zone (left/right) of the carousel the pointer is currently in.
    /// Keeps hover selection one-step: sliding cards under a still cursor must
    /// not keep advancing to the next wallpaper.
    wallpaper_hover_side: Option<i32>,
    /// True when the previous tick had tweens running, so the first tick
    /// after they finish paints one final exact-target frame.
    was_animating: bool,
    pub dirty: bool,
}

fn mpd_visually_equal(a: &MpdState, b: &MpdState) -> bool {
    a.connected == b.connected
        && a.active == b.active
        && a.playing == b.playing
        && a.title == b.title
        && a.artist == b.artist
        && a.album == b.album
        && a.art_url == b.art_url
        && (a.length - b.length).abs() < 0.1
        && a.volume == b.volume
        && a.playlist_length == b.playlist_length
        && a.song_index == b.song_index
        && a.repeat == b.repeat
        && a.song_id == b.song_id
}

fn mpris_visually_equal(a: &MprisState, b: &MprisState) -> bool {
    a.bus_name == b.bus_name
        && a.active == b.active
        && a.playing == b.playing
        && a.title == b.title
        && a.artist == b.artist
        && a.art_url == b.art_url
        && (a.length - b.length).abs() < 0.1
        && a.track_id == b.track_id
        && a.can_seek == b.can_seek
        && a.can_next == b.can_next
        && a.can_previous == b.can_previous
        && a.can_toggle == b.can_toggle
}


#[cfg(target_os = "linux")]
fn rss_tag() -> String {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                return rest.trim().to_string();
            }
        }
    }
    String::new()
}
#[cfg(not(target_os = "linux"))]
fn rss_tag() -> String { String::new() }

fn wall_minute() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_secs() / 60) as i64)
        .unwrap_or(0)
}

impl Shell {
    fn top_margin(&self) -> f32 {
        self.cfg.general.top_margin as f32
    }

    fn bar_height(&self) -> f32 {
        self.cfg.general.bar_height as f32
    }

    fn max_rows(&self) -> usize {
        self.cfg.launcher.max_items.max(1) as usize
    }

    /// How many launcher rows fit below the bar inside the configured layer
    /// height (leaving the same bottom breathing room as the pill itself).
    fn launcher_visible_rows(&self) -> usize {
        let avail = self.cfg.general.window_height as f32
            - self.top_margin()
            - self.bar_height()
            - self.launcher_search_height()
            - SEARCH_LIST_GAP
            - BOTTOM_INSET
            - 4.0;
        let fit = ((avail + ITEM_SPACING) / (ITEM_HEIGHT + ITEM_SPACING))
            .floor()
            .max(1.0) as usize;
        self.max_rows().min(fit)
    }

    pub fn new(cfg: Config, tx: Sender<AppEvent>) -> Self {
        let dbg = std::env::var_os("HALO_DEBUG").is_some() || std::env::var_os("HALO_MEM_TRACE").is_some();
        let mem = std::env::var_os("HALO_MEM_TRACE").is_some();
        if dbg { eprintln!("halo: loading theme{}", if mem { format!(" [{}]", rss_tag()) } else { String::new() }); }
        let theme = theme::load();
        if dbg { eprintln!("halo: loading fonts{}", if mem { format!(" [{}]", rss_tag()) } else { String::new() }); }
        let fonts = FontSet::load(&cfg.general);
        if mem { eprintln!("halo: mem after fonts [{}]", rss_tag()); }
        if dbg { eprintln!("halo: indexing icons{}", if mem { format!(" [{}]", rss_tag()) } else { String::new() }); }
        let images = ImageStore::new();
        if mem { eprintln!("halo: mem after icons [{}]", rss_tag()); }
        if dbg { eprintln!("halo: scanning launcher{}", if mem { format!(" [{}]", rss_tag()) } else { String::new() }); }
        let launcher = Launcher::new();
        if mem { eprintln!("halo: mem after launcher [{}]", rss_tag()); }
        if dbg { eprintln!("halo: shell ready{}", if mem { format!(" [{}]", rss_tag()) } else { String::new() }); }
        let now = Instant::now();
        let mut shell = Self {
            cfg,
            theme,
            fonts,
            images,
            icons: IconStore::new(),
            notif_buf: None,
            volume_mask_buf: Vec::new(),
            notif_wrap_cache: RefCell::new(HashMap::new()),
            notif_time_cache: RefCell::new(HashMap::new()),
            tx,
            notif: None,
            surface: Surface::None,
            closing: None,
            closing_at: now,
            hovered: false,
            preview: false,
            preview_at: now,
            notifications: Vec::new(),
            last_notification_id: -1,
            volume: VolumeState::default(),
            volume_pending: None,
            play_hold: None,
            seek_hold: None,
            mpd: MpdState::default(),
            mpris: MprisState::default(),
            last_mpd: true,
            workspaces: vec![1],
            focused_ws: 1,
            tray_items: Vec::new(),
            active_tray: None,
            tray_menu: Vec::new(),
            tray_menu_service: String::new(),
            tray_menu_path: String::new(),
            tray_menu_hovered: false,
            tray_anchor: 0.0,
            menu_close_at: None,
            launcher,
            anims: Anims::new(),
            osd: None,
            drag: Drag::None,
            drag_value: 0.0,
            menu_hover_row: None,
            pointer: (0.0, 0.0),
            hover_action: None,
            modifiers: Modifiers {
                ctrl: false,
                alt: false,
                shift: false,
                caps_lock: false,
                logo: false,
                num_lock: false,
            },
            caret_visible: true,
            caret_next: now + Duration::from_millis(530),
            notif_scroll: 0.0,
            clock_minute: 0,
            last_minute: 0,
            clock_time: String::new(),
            clock_date: String::new(),
            clock_time_w: 0.0,
            clock_date_w: 0.0,
            art_ratio: 1.0,
            art_path: String::new(),
            last_results_rev: 0,
            last_mode: None,
            last_rows: Vec::new(),
            last_emoji: Vec::new(),
            outgoing_rows: Vec::new(),
            outgoing_emoji: Vec::new(),
            content_slide: false,
            row_transition_at: None,
            launcher_highlight: [Spring::selection(0.0); 4],
            launcher_highlight_target: None,
            wallpapers: Vec::new(),
            wallpaper_selected: 0,
            wallpaper_pending: None,
            wallpaper_previewed: None,
            wallpaper_requested: HashSet::new(),
            image_requests: HashSet::new(),
            wallpaper_last_selected: None,
            wallpaper_last_count: 0,
            wallpaper_hover_side: None,
            was_animating: false,
            dirty: true,
        };
        let minute = wall_minute();
        shell.refresh_clock(minute);
        shell.last_minute = minute;
        let (w, h) = shell.targets();
        shell.anims.width.jump(w);
        shell.anims.height.jump(h);
        shell.anims.volume.jump(shell.volume.volume);
        shell
            .anims
            .volume_mute
            .jump(if shell.volume.muted { 1.0 } else { 0.0 });
        shell.anims.ws_widths[0].jump(WS_WIDTH_ACTIVE);
        shell.anims.ws_active[0].jump(1.0);
        shell.anims.volume_reveal.jump(0.0);
        shell.anims.notif_reveal.jump(0.0);
        shell.anims.control_morph.jump(1.0);
        shell.apply_theme_alphas();
        shell
    }

    fn apply_theme_alphas(&mut self) {
        let (pill, card) = if self.cfg.general.blur {
            let t = self.cfg.general.transparency.clamp(0.0, 1.0);
            let pill = (255.0 * (1.0 - t)).round().clamp(0.0, 255.0) as u8;
            // Cards stay a little more opaque than the island itself so text
            // remains readable while the compositor blur still shows through.
            let card = (255.0 - (255.0 - pill as f32) * 0.55)
                .round()
                .clamp(0.0, 255.0) as u8;
            (pill, card)
        } else {
            (255, 255)
        };
        self.theme.pill_alpha = pill;
        self.theme.card_alpha = card;
    }

    // ------------------------------------------------------------------
    // Derived state

    pub fn media(&self) -> MediaView {
        let mpd_active = self.mpd.active && self.mpd.connected;
        let mpris_active = self.mpris.active;
        let use_mpd = if self.mpd.playing {
            true
        } else if self.mpris.playing {
            false
        } else if self.last_mpd {
            mpd_active || !mpris_active
        } else {
            !mpris_active && mpd_active
        };
        if use_mpd && mpd_active {
            MediaView {
                active: true,
                playing: self.mpd.playing,
                title: self.mpd.title.clone(),
                artist: self.mpd.artist.clone(),
                length: self.mpd.length,
                position: self.mpd.position,
                art_url: self.mpd.art_url.clone(),
                can_seek: self.mpd.length > 0.0,
                can_next: self.mpd.active
                    && self.mpd.playlist_length > 1
                    && (self.mpd.repeat || self.mpd.song_index < self.mpd.playlist_length - 1),
                can_previous: self.mpd.active
                    && self.mpd.playlist_length > 1
                    && (self.mpd.repeat || self.mpd.song_index > 0),
                can_toggle: self.mpd.active,
                mpd: true,
            }
        } else if mpris_active {
            MediaView {
                active: true,
                playing: self.mpris.playing,
                title: self.mpris.title.clone(),
                artist: self.mpris.artist.clone(),
                length: self.mpris.length,
                position: self.mpris.position,
                art_url: self.mpris.art_url.clone(),
                can_seek: self.mpris.can_seek,
                can_next: self.mpris.can_next,
                can_previous: self.mpris.can_previous,
                can_toggle: self.mpris.can_toggle,
                mpd: false,
            }
        } else {
            MediaView::default()
        }
    }

    pub fn media_shown(&self) -> bool {
        self.surface == Surface::Media
    }

    pub fn show_thumb(&self) -> bool {
        self.media().active && !self.media_shown() && self.surface != Surface::Wallpaper
    }

    pub fn hero_shown(&self) -> bool {
        self.media().active
    }

    fn expanded(&self) -> bool {
        !self.idle()
    }

    fn idle(&self) -> bool {
        self.surface == Surface::None && !self.hovered && !self.preview
    }

    /// Drive the clock date from the target state rather than the animated
    /// width: the date now starts expanding with the pill on open and starts
    /// collapsing with it on close instead of waiting for the width tween to
    /// finish before the date animation begins.
    fn wide(&self) -> bool {
        // Wide is the launcher/tools tier only. Compact surfaces share one
        // width and never show the date, so their header stays put.
        self.surface == Surface::Launcher && self.target_width() > MEDIA_WIDTH
    }

    /// Shared width for the compact tier: hover, media, notifications, tray.
    fn compact_width(&self) -> f32 {
        (self.cfg.notifications.width as f32)
            .max(MEDIA_WIDTH)
            .max(TRAY_MENU_WIDTH)
    }

    fn notifications_visible(&self) -> bool {
        self.surface == Surface::Notifications
            || (self.preview_visible())
    }

    fn preview_visible(&self) -> bool {
        self.surface == Surface::None
            && (self.hovered || self.preview)
            && !self.notifications.is_empty()
            && (self.closing.is_none() || self.closing == Some(Surface::Notifications))
    }

    fn volume_visible(&self) -> bool {
        self.surface == Surface::None
            && (self.hovered || self.preview)
            && (self.closing.is_none()
                || self.closing == Some(Surface::Notifications)
                || self.closing == Some(Surface::Launcher))
    }

    fn notif_compact(&self) -> bool {
        self.surface != Surface::Notifications && self.closing != Some(Surface::Notifications)
    }

    fn pinned_height(&self) -> f32 {
        self.bar_height() + self.notif_area_height() + BOTTOM_INSET
    }

    fn notif_area_height(&self) -> f32 {
        if self.notifications.is_empty() {
            return EMPTY_HINT_HEIGHT;
        }
        let full = self.full_list_height();
        full.min(PINNED_LIST_HEIGHT)
    }

    fn full_list_height(&self) -> f32 {
        let w = self.target_width_or(self.compact_width()) - INSET * 2.0;
        let mut total = 0.0;
        for (i, n) in self.notifications.iter().enumerate() {
            total += self.card_height(n, w, false);
            if i + 1 < self.notifications.len() {
                total += GAP;
            }
        }
        total
    }

    fn compact_content_height(&self) -> f32 {
        match self.notifications.first() {
            Some(n) => {
                let w = self.target_width_or(self.compact_width()) - INSET * 2.0;
                self.card_height(n, w, true)
            }
            None => 0.0,
        }
    }

    fn target_width_or(&self, fallback: f32) -> f32 {
        if self.target_width() > 0.0 {
            self.target_width()
        } else {
            fallback
        }
    }

    fn hover_height(&self) -> f32 {
        let content = self.compact_content_height();
        self.bar_height() + content + if content > 0.0 { GAP } else { 0.0 } + VOLUME_HEIGHT + BOTTOM_INSET
    }

    fn launcher_search_height(&self) -> f32 {
        SEARCH_HEADER_HEIGHT
    }

    fn emoji_columns(&self) -> usize {
        let width = self.cfg.launcher.width as f32 - 2.0 * INSET;
        ((width + EMOJI_GAP) / EMOJI_STEP).floor().max(1.0) as usize
    }

    /// Standalone wallpaper surface width: as wide as the launcher, never
    /// narrower than the shared compact tier.
    fn wallpaper_width(&self) -> f32 {
        (self.cfg.launcher.width as f32).max(self.compact_width())
    }

    /// Wallpaper carousel geometry: `(card_width, card_height, gap)`.
    /// The centered card is large and its neighbours peek in from both sides.
    fn wallpaper_carousel(&self) -> (f32, f32, f32) {
        let width = (self.wallpaper_width() - 2.0 * INSET).max(1.0);
        let card_w = (width * WALLPAPER_CENTER_RATIO).max(1.0);
        let card_h = (card_w * 9.0 / 16.0).round().max(1.0);
        (card_w, card_h, WALLPAPER_GAP)
    }

    fn wallpaper_height(&self) -> f32 {
        let (_, card_h, _) = self.wallpaper_carousel();
        self.bar_height() + WALLPAPER_PAD + card_h + BOTTOM_INSET
    }

    fn request_wallpaper_thumb(&mut self, path: &str, urgent: bool) {
        if path.is_empty()
            || self.images.has_cached(path, crate::wallpaper::THUMB_TARGET)
        {
            return;
        }
        let key = PathBuf::from(path);
        if !self.wallpaper_requested.insert(key.clone()) {
            return;
        }
        crate::wallpaper::request_thumbnail(&key, self.tx.clone(), urgent);
    }

    fn request_image(&mut self, path: &str, target: u32) {
        let target = target.max(1);
        if path.is_empty() || self.images.is_known(path, target) {
            return;
        }
        let key = (path.to_string(), target);
        if !self.image_requests.insert(key) {
            return;
        }
        let path = path.to_string();
        let tx = self.tx.clone();
        let _ = std::thread::Builder::new()
            .name("image-load".into())
            .spawn(move || {
                let image = crate::images::load_image(std::path::Path::new(&path), target)
                    .map(Arc::new);
                let _ = tx.send(AppEvent::ImageLoaded {
                    name: path,
                    target,
                    image,
                });
                unsafe { libc::malloc_trim(0); }
            });
    }

    /// Load an app icon asynchronously and cache it under its icon name, so
    /// row rendering can always use the cached path without decoding on the
    /// UI thread.
    fn request_icon(&mut self, name: &str) {
        const TARGET: u32 = 28;
        if name.is_empty() || self.images.is_known(name, TARGET) || !self.images.is_indexed() {
            return;
        }
        let key = (name.to_string(), TARGET);
        if !self.image_requests.insert(key.clone()) {
            return;
        }
        let Some(path) = self.images.resolve(name) else {
            self.image_requests.remove(&key);
            self.images.insert_cached(name, TARGET, None);
            return;
        };
        let tx = self.tx.clone();
        let cache_name = name.to_string();
        let spawned = std::thread::Builder::new()
            .name("icon-load".into())
            .spawn(move || {
                let image = crate::images::load_image(&path, TARGET).map(Arc::new);
                let _ = tx.send(AppEvent::ImageLoaded {
                    name: cache_name,
                    target: TARGET,
                    image,
                });
                unsafe { libc::malloc_trim(0); }
            });
        if spawned.is_err() {
            self.image_requests.remove(&key);
        }
    }

    fn schedule_wallpaper_preview(&mut self, now: Instant) {
        if self.surface != Surface::Wallpaper {
            return;
        }
        let Some(entry) = self.wallpapers.get(self.wallpaper_selected) else {
            self.wallpaper_pending = None;
            return;
        };
        let path = entry.path.to_string_lossy().into_owned();
        if self.wallpaper_previewed.as_deref() == Some(path.as_str()) {
            self.wallpaper_pending = None;
            return;
        }
        let key = PathBuf::from(path);
        if self
            .wallpaper_pending
            .as_ref()
            .is_some_and(|(pending, _)| pending == &key)
        {
            return;
        }
        self.wallpaper_pending = Some((key, now + Duration::from_millis(40)));
    }

    fn launcher_grid_columns(&self) -> Option<usize> {
        match self.launcher.mode {
            Mode::Emoji => Some(self.emoji_columns()),
            _ => None,
        }
    }

    fn launcher_scroll_step(&self) -> f32 {
        ITEM_HEIGHT + ITEM_SPACING
    }

    fn launcher_rows(&self) -> usize {
        let visible = self.launcher_visible_rows();
        match self.launcher.mode {
            Mode::Emoji => {
                let cols = self.emoji_columns();
                let count = self.launcher.result_count();
                let rows = (count + cols - 1) / cols;
                rows.clamp(1, visible)
            }
            _ => self.launcher.result_count().clamp(1, visible),
        }
    }

    fn launcher_list_height(&self) -> f32 {
        let rows = self.launcher_rows() as f32;
        rows * ITEM_HEIGHT + (rows - 1.0).max(0.0) * ITEM_SPACING
    }

    fn launcher_height(&self) -> f32 {
        let base = self.bar_height() + self.launcher_search_height();
        if self.launcher.show_list() {
            base + SEARCH_LIST_GAP + self.launcher_list_height() + BOTTOM_INSET
        } else {
            // Calculator hides the list; keep the same bottom breathing room
            // so the search field never touches the pill edge.
            base + BOTTOM_INSET
        }
    }

    fn media_height(&self) -> f32 {
        self.bar_height() + self.media_content_height() + BOTTOM_INSET
    }

    fn media_art_ratio(&self) -> f32 {
        let mv = self.media();
        if self.art_path == mv.art_url {
            self.art_ratio.max(0.05)
        } else {
            1.0
        }
    }

    /// Height of the media panel's title, metadata, slider and controls,
    /// excluding the artwork itself.
    fn media_chrome_height(&self) -> f32 {
        let title_h = self.fonts.line_height(MEDIA_TITLE_PX, true).max(20.0);
        let artist_h = self.fonts.line_height(MEDIA_ARTIST_PX, false).max(18.0);
        12.0
            + title_h
            + 2.0
            + artist_h
            + 10.0
            + MEDIA_SLIDER_H
            + 10.0
            + MEDIA_CONTROLS_H
    }

    /// Tallest artwork that still fits the configured layer height with the
    /// header, metadata, controls and bottom inset accounted for.
    fn media_art_max_height(&self) -> f32 {
        (self.cfg.general.window_height as f32
            - self.top_margin()
            - self.bar_height()
            - BOTTOM_INSET
            - 4.0
            - self.media_chrome_height())
            .max(120.0)
    }

    /// Media panel width. Wide artwork expands to the shared compact width;
    /// tall/square artwork shrinks the panel around the art down to the
    /// compact minimum instead of leaving large empty side margins.
    fn media_width(&self) -> f32 {
        let compact = self.compact_width();
        let ratio = self.media_art_ratio();
        let avail = compact - 2.0 * INSET;
        let max_h = self.media_art_max_height();
        if avail / ratio <= max_h {
            compact
        } else {
            (max_h * ratio + 2.0 * INSET)
                .ceil()
                .clamp(MEDIA_WIDTH, compact)
        }
    }

    /// Displayed artwork box `(width, height)` for the media panel: fit the
    /// artwork inside the panel width and available height without cropping,
    /// so it fills the player as far as its aspect ratio allows.
    fn media_art_size(&self) -> (f32, f32) {
        let ratio = self.media_art_ratio();
        let avail = self.media_width() - 2.0 * INSET;
        let max_h = self.media_art_max_height();
        let w = avail.min(max_h * ratio);
        (w, w / ratio)
    }

    fn media_content_height(&self) -> f32 {
        let (_, art_h) = self.media_art_size();
        art_h + self.media_chrome_height()
    }

    fn tray_row_width(&self) -> f32 {
        let n = self.tray_items.len() as f32;
        if n <= 0.0 {
            0.0
        } else {
            n * TRAY_CARD + (n - 1.0) * TRAY_GAP
        }
    }

    fn refresh_clock(&mut self, minute: i64) {
        let now = chrono::Local::now();
        self.clock_time = now.format("%H:%M").to_string();
        let date = now.format("%a %d %b").to_string();
        if self.clock_date != date {
            self.clock_date = date;
            // Same-day vs older notification timestamps depend on the date.
            self.notif_time_cache.borrow_mut().clear();
        }
        self.clock_time_w = self.fonts.measure(&self.clock_time, CLOCK_PX, true);
        self.clock_date_w = self.fonts.measure(&self.clock_date, DATE_PX, true).ceil();
        self.clock_minute = minute;
    }

    fn target_width(&self) -> f32 {
        match self.surface {
            Surface::Launcher => self.cfg.launcher.width as f32,
            Surface::Media => self.media_width(),
            Surface::Wallpaper => self.wallpaper_width(),
            Surface::Notifications | Surface::Tray => self.compact_width(),
            Surface::None => {
                if self.hovered || self.preview {
                    self.compact_width()
                } else {
                    self.idle_width()
                }
            }
        }
    }

    pub fn idle_width(&self) -> f32 {
        let clock_w = self.clock_time_w;
        let show_thumb = self.show_thumb();
        let tray_w = self.tray_row_width();
        let slot_w = if show_thumb { TRAY_CARD } else { 0.0 };
        let slot_gap = if show_thumb && tray_w > 0.0 { TRAY_GAP } else { 0.0 };
        let right_content = tray_w + slot_gap + slot_w;
        let right_space = TRAY_INSET
            + if right_content > 0.0 {
                GAP + right_content
            } else {
                0.0
            };
        (clock_w + 2.0 * right_space).round().max(112.0)
    }

    fn target_height(&self) -> f32 {
        match self.surface {
            Surface::Launcher => self.launcher_height(),
            Surface::Media => self.media_height(),
            Surface::Wallpaper => self.wallpaper_height(),
            Surface::Notifications => self.pinned_height(),
            Surface::Tray => {
                let card = self.tray_menu_content_height().min(self.tray_menu_max_height());
                if card <= 0.0 {
                    self.bar_height()
                } else {
                    self.bar_height() + TRAY_MENU_GAP + card + BOTTOM_INSET
                }
            }
            Surface::None => {
                if self.hovered || self.preview {
                    self.hover_height()
                } else {
                    self.bar_height()
                }
            }
        }
    }

    fn tray_menu_content_height(&self) -> f32 {
        let n = self.tray_menu.len() as f32;
        if n <= 0.0 {
            return 0.0;
        }
        let separators = self.tray_menu.iter().filter(|e| e.separator).count() as f32;
        let entries = n - separators;
        2.0 * TRAY_MENU_PAD
            + entries * TRAY_ITEM_HEIGHT
            + separators * 9.0
            + (n - 1.0) * TRAY_MENU_ROW_GAP
    }

    fn tray_menu_max_height(&self) -> f32 {
        (self.cfg.general.window_height as f32
            - self.top_margin()
            - self.bar_height()
            - TRAY_MENU_GAP
            - BOTTOM_INSET
            - 12.0)
            .max(120.0)
    }

    fn targets(&self) -> (f32, f32) {
        (self.target_width(), self.target_height())
    }

    fn notif_time(&self, n: &Notification) -> Option<String> {
        let key = (n.id, n.received_at);
        if let Some(cached) = self.notif_time_cache.borrow().get(&key) {
            return cached.clone();
        }
        let time = crate::notifications::format_received_time(n.received_at, "");
        let value = if time.is_empty() { None } else { Some(time) };
        let mut cache = self.notif_time_cache.borrow_mut();
        if cache.len() >= 1024 {
            cache.clear();
        }
        cache.insert(key, value.clone());
        value
    }

    fn notif_body_width(&self, n: &Notification, width: f32, compact: bool) -> (f32, usize) {
        let inner = (width - 2.0 * CARD_PAD - CLOSE_ZONE).max(40.0);
        let attachment = self.attachment_size(n, compact);
        let body_w = (inner
            - NOTIF_ICON
            - 8.0
            - attachment.map(|(w, _)| w + 10.0).unwrap_or(0.0))
        .max(20.0);
        (body_w, if compact { 2 } else { 3 })
    }

    fn notif_wrap(&self, n: &Notification, body_w: f32, cap: usize) -> Arc<Vec<String>> {
        let key = (n.id, body_w.to_bits(), cap as u8);
        if let Some(lines) = self.notif_wrap_cache.borrow().get(&key) {
            return lines.clone();
        }
        let lines = Arc::new(self.fonts.wrap(&n.body, body_w, NOTIF_BODY_PX, false, cap));
        let mut cache = self.notif_wrap_cache.borrow_mut();
        if cache.len() >= 1024 {
            cache.clear();
        }
        cache.insert(key, lines.clone());
        lines
    }

    fn card_height(&self, n: &Notification, width: f32, compact: bool) -> f32 {
        let title_h = self.fonts.line_height(NOTIF_TITLE_PX, true).max(18.0);
        let line_h = self.fonts.line_height(NOTIF_BODY_PX, false);
        let attachment = self.attachment_size(n, compact);
        let (body_w, cap) = self.notif_body_width(n, width, compact);
        let lines = if n.body.is_empty() {
            0.0
        } else {
            self.notif_wrap(n, body_w, cap).len() as f32 * line_h
        };
        let row_h = lines.max(attachment.map(|(_, h)| h).unwrap_or(0.0));
        CARD_PAD + title_h + 4.0 + row_h + CARD_PAD
    }

    fn attachment_size(&self, n: &Notification, compact: bool) -> Option<(f32, f32)> {
        let dims = n.attachment_dims?;
        let max_w: f32 = if compact { 84.0 } else { 120.0 };
        let max_h: f32 = if compact { 40.0 } else { 56.0 };
        let ratio = if dims.1 > 0 {
            dims.0 as f32 / dims.1 as f32
        } else {
            1.0
        };
        let w = max_w.min(max_h * ratio);
        let h = if ratio > 0.0 { w / ratio } else { max_h };
        Some((w, h))
    }

    // ------------------------------------------------------------------
    // Event handling

    pub fn handle(&mut self, event: AppEvent, now: Instant) {
        match event {
            AppEvent::Notification(n) => {
                self.notif_wrap_cache.borrow_mut().clear();
                let id = n.id as i64;
                self.notifications.retain(|item| item.id != n.id);
                self.notifications.insert(0, n.clone());
                self.notifications.truncate(self.cfg.notifications.history_limit);
                let is_new = id > self.last_notification_id && self.last_notification_id >= 0;
                if self.last_notification_id < 0 {
                    // First notification after startup is still shown as a preview.
                    self.last_notification_id = id;
                    if self.surface == Surface::None && !self.hovered {
                        self.preview = true;
                        self.preview_at = now;
                    }
                } else if is_new {
                    self.last_notification_id = id;
                    if self.surface == Surface::None && !self.hovered {
                        self.preview = true;
                        self.preview_at = now;
                    }
                } else {
                    self.last_notification_id = id;
                }
                self.dirty = true;
            }
            AppEvent::NotificationRemoved(id) => {
                self.notif_wrap_cache.borrow_mut().clear();
                self.notifications.retain(|item| item.id != id);
                if self.notifications.is_empty() {
                    self.preview = false;
                    self.last_notification_id = -1;
                }
                self.notif_scroll = self.notif_scroll.min((self.full_list_height() - PINNED_LIST_HEIGHT).max(0.0));
                self.dirty = true;
            }
            AppEvent::Mpd(mut state) => {
                if let Some(hold) = &self.play_hold {
                    if hold.mpd {
                        if now < hold.until {
                            state.playing = hold.playing;
                            if hold.playing {
                                state.stopped = false;
                            }
                        } else {
                            self.play_hold = None;
                        }
                    }
                }
                let old_song = self.mpd.song_id.clone();
                let old_length = self.mpd.length;
                let track_changed = state.song_id != old_song;
                if let Some(hold) = &self.seek_hold {
                    if hold.mpd {
                        if now >= hold.until
                            || track_changed
                            || (old_length > 0.0 && (state.length - old_length).abs() > 0.1)
                        {
                            self.seek_hold = None;
                        } else {
                            let elapsed = now.duration_since(hold.issued).as_secs_f64();
                            let expected = (hold.target
                                + if state.playing { elapsed } else { 0.0 })
                                .clamp(0.0, state.length.max(0.0));
                            let tol = 1.0_f64.max(state.length * 0.01);
                            if (state.position - expected).abs() > tol {
                                state.position = expected;
                            } else {
                                self.seek_hold = None;
                            }
                        }
                    }
                }
                if state.playing {
                    self.last_mpd = true;
                }
                let changed = !mpd_visually_equal(&self.mpd, &state);
                let progress = self.surface == Surface::Media
                    && (self.mpd.position - state.position).abs() > 0.1;
                self.mpd = state;
                self.refresh_art_ratio();
                let selected_mpd = self.media().mpd;
                let progress_anim = if self.surface == Surface::Media {
                    let same_track = selected_mpd
                        && !track_changed
                        && (old_length <= 0.0 || (self.mpd.length - old_length).abs() <= 0.1);
                    self.update_media_progress(now, same_track)
                } else {
                    false
                };
                if changed || progress || progress_anim {
                    self.dirty = true;
                }
            }
            AppEvent::Mpris(mut state) => {
                if let Some(hold) = &self.play_hold {
                    if !hold.mpd {
                        if now < hold.until {
                            state.playing = hold.playing;
                        } else {
                            self.play_hold = None;
                        }
                    }
                }
                let old_track = self.mpris.track_id.clone();
                let old_length = self.mpris.length;
                let track_changed = state.track_id != old_track;
                if let Some(hold) = &self.seek_hold {
                    if !hold.mpd {
                        if now >= hold.until
                            || track_changed
                            || (old_length > 0.0 && (state.length - old_length).abs() > 0.1)
                        {
                            self.seek_hold = None;
                        } else {
                            let elapsed = now.duration_since(hold.issued).as_secs_f64();
                            let expected = (hold.target
                                + if state.playing { elapsed } else { 0.0 })
                                .clamp(0.0, state.length.max(0.0));
                            let tol = 1.0_f64.max(state.length * 0.01);
                            if (state.position - expected).abs() > tol {
                                state.position = expected;
                            } else {
                                self.seek_hold = None;
                            }
                        }
                    }
                }
                if state.playing {
                    self.last_mpd = false;
                }
                let changed = !mpris_visually_equal(&self.mpris, &state);
                let progress = self.surface == Surface::Media
                    && (self.mpris.position - state.position).abs() > 0.1;
                self.mpris = state;
                self.refresh_art_ratio();
                let selected_mpd = self.media().mpd;
                let progress_anim = if self.surface == Surface::Media {
                    let same_track = !selected_mpd
                        && !track_changed
                        && (old_length <= 0.0 || (self.mpris.length - old_length).abs() <= 0.1);
                    self.update_media_progress(now, same_track)
                } else {
                    false
                };
                if changed || progress || progress_anim {
                    self.dirty = true;
                }
            }
            AppEvent::Volume(state) => {
                let mut ignore = false;
                if let Some(pending) = &self.volume_pending {
                    if now < pending.until {
                        if volume_states_match(&state, &pending.expected) {
                            self.volume_pending = None;
                        } else {
                            ignore = true;
                        }
                    } else {
                        self.volume_pending = None;
                    }
                }
                if !ignore {
                    let changed = self.volume != state;
                    self.volume = state;
                    if changed {
                        if self.drag == Drag::None {
                            self.anims.volume.set(
                                if state.muted { 0.0 } else { state.volume },
                                self.motion(120.0),
                                now,
                            );
                        }
                        self.dirty = true;
                    }
                }
            }
            AppEvent::Hypr(event) => self.handle_hypr(event),
            AppEvent::Tray(event) => self.handle_tray(event, now),
            AppEvent::Theme => {
                // Fonts are independent of the palette; reloading them here
                // would stall the shell for a second on every theme switch.
                self.theme = theme::load();
                self.apply_theme_alphas();
                self.dirty = true;
            }
            AppEvent::Ipc(command) => self.handle_ipc(&command, now),
            AppEvent::Paste(text) => {
                if self.surface == Surface::Launcher && !text.is_empty() {
                    self.launcher.insert_text(&text);
                    self.reset_caret(now);
                    self.dirty = true;
                }
            }
            AppEvent::Clipboard(data) => {
                self.launcher.add_clipboard(data);
                self.dirty = true;
            }
            AppEvent::WallpaperThumb { path, image } => {
                self.images.insert_thumbnail(
                    &path,
                    crate::wallpaper::THUMB_TARGET,
                    image,
                );
                if self.surface == Surface::Wallpaper
                    || self.closing == Some(Surface::Wallpaper)
                {
                    self.dirty = true;
                }
            }
            AppEvent::LauncherData { apps, frecency } => {
                if self.launcher.install_apps(apps, frecency)
                    && self.surface == Surface::Launcher
                {
                    self.launcher.refresh();
                    self.dirty = true;
                }
            }
            AppEvent::IconIndex(index) => {
                self.images.install_index(index);
                if self.surface == Surface::Launcher {
                    self.dirty = true;
                }
            }
            AppEvent::PreloadedIcons(icons) => {
                let redraw = self.surface == Surface::Launcher;
                for (name, target, image) in icons {
                    self.images.insert_cached(&name, target, Some(image));
                }
                if redraw {
                    self.dirty = true;
                }
            }
            AppEvent::ImageLoaded {
                name,
                target,
                image,
            } => {
                self.image_requests.remove(&(name.clone(), target));
                let loaded = image.is_some();
                self.images.insert_cached(&name, target, image);
                if loaded {
                    self.dirty = true;
                }
            }
            AppEvent::Tick => {}
        }
    }

    fn handle_hypr(&mut self, event: HyprEvent) {
        let before = (self.focused_ws, self.workspaces.clone());
        match event {
            HyprEvent::Focused(id) => {
                self.focused_ws = id;
                if !self.workspaces.contains(&id) {
                    self.workspaces.push(id);
                    self.workspaces.sort_unstable();
                }
            }
            HyprEvent::Created(id) => {
                if !self.workspaces.contains(&id) {
                    self.workspaces.push(id);
                    self.workspaces.sort_unstable();
                }
            }
            HyprEvent::Destroyed(id) => {
                self.workspaces.retain(|w| *w != id);
                if self.focused_ws == id {
                    self.focused_ws = self.workspaces.first().copied().unwrap_or(1);
                }
            }
            HyprEvent::Workspaces(list) => {
                self.workspaces = list;
                if !self.workspaces.contains(&self.focused_ws) {
                    self.focused_ws = self.workspaces.first().copied().unwrap_or(1);
                }
            }
        }
        if before != (self.focused_ws, self.workspaces.clone()) {
            self.dirty = true;
        }
    }

    fn handle_tray(&mut self, event: TrayEvent, now: Instant) {
        match event {
            TrayEvent::Upsert(item) => {
                if let Some(existing) = self.tray_items.iter_mut().find(|i| i.service == item.service) {
                    *existing = item;
                } else {
                    self.tray_items.push(item);
                }
                self.tray_items.sort_by(|a, b| a.id.cmp(&b.id));
            }
            TrayEvent::Remove(service) => {
                self.tray_items.retain(|i| i.service != service);
                if self.active_tray.as_deref() == Some(service.as_str()) {
                    self.close_surface(now);
                }
            }
            TrayEvent::Menu {
                service,
                path,
                entries,
                ..
            } => {
                self.tray_menu = entries;
                self.tray_menu_service = service;
                self.tray_menu_path = path;
                if self.surface == Surface::Tray {
                    self.dirty = true;
                }
            }
        }
        self.dirty = true;
    }

    pub fn handle_ipc(&mut self, command: &str, now: Instant) {
        let command = command.trim();
        let mut parts = command.split_whitespace();
        let head = parts.next().unwrap_or("");
        match head {
            "launcher" | "toggleLauncher" => {
                if self.surface == Surface::Launcher {
                    self.close_surface(now);
                } else {
                    self.open_surface(Surface::Launcher);
                }
            }
            "notifications" | "toggleNotifications" => {
                if self.surface == Surface::Notifications {
                    self.close_surface(now);
                } else {
                    self.open_surface(Surface::Notifications);
                }
            }
            "media" | "toggleMedia" => {
                if self.surface == Surface::Media {
                    self.close_surface(now);
                } else if self.media().active {
                    self.open_surface(Surface::Media);
                }
            }
            "wallpaper" | "wallpapers" | "toggleWallpaper" => {
                if self.surface == Surface::Wallpaper {
                    self.close_surface(now);
                } else {
                    self.open_surface(Surface::Wallpaper);
                }
            }
            "tray" => {
                let index = parts.next().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                if self.surface == Surface::Tray {
                    self.close_surface(now);
                } else {
                    self.toggle_tray_menu(index, now);
                }
            }
            "close" | "hide" => self.close_surface(now),
            "volume" => match parts.next().unwrap_or("") {
                "up" => {
                    let next = (self.volume.volume + 0.05).min(1.0);
                    self.volume_apply_local(next, now);
                    self.show_osd(format!("{:>3}%", (next * 100.0).round() as i32), now);
                }
                "down" => {
                    let next = (self.volume.volume - 0.05).max(0.0);
                    self.volume_apply_local(next, now);
                    self.show_osd(format!("{:>3}%", (next * 100.0).round() as i32), now);
                }
                "mute" => self.volume_toggle_mute_local(now),
                other => {
                    if let Ok(value) = other.parse::<f32>() {
                        self.volume_apply_local(value, now);
                    }
                }
            },
            _ => {}
        }
    }

    pub fn open_surface(&mut self, surface: Surface) {
        let from_hover = self.surface == Surface::None && (self.hovered || self.preview);
        self.closing = None;
        self.surface = surface;
        self.preview = false;
        if surface != Surface::Tray {
            self.active_tray = None;
            self.tray_anchor = 0.0;
        }
        if surface == Surface::Launcher {
            // Pick up apps installed since the last open without delaying the
            // opening animation; the scan runs on a background thread.
            crate::launcher::refresh_apps_async(self.tx.clone());
            self.last_mode = None;
            self.last_results_rev = 0;
            self.last_rows.clear();
            self.last_emoji.clear();
            self.outgoing_rows.clear();
            self.outgoing_emoji.clear();
            self.content_slide = false;
            self.row_transition_at = None;
            self.launcher_highlight_target = None;
            if !from_hover {
                // Opening from idle/pinned panels has no volume control to
                // morph from; start with the search field already in place.
                self.anims.control_morph.jump(0.0);
            }
            self.launcher.reset();
            self.anims.launcher_scroll.jump(0.0);
            self.reset_caret(Instant::now());
            self.caret_visible = true;
        } else if surface != Surface::Launcher {
            // Keep the shared control parked on the volume side when leaving
            // the launcher/hover pair.
            if surface != Surface::None {
                self.anims.control_morph.jump(1.0);
            }
        }
        if surface == Surface::Media {
            let target = self.media_fraction();
            self.anims.media_progress.jump(target);
        }
        if surface == Surface::Wallpaper {
            self.wallpapers = crate::wallpaper::scan();
            self.wallpaper_selected = self
                .wallpapers
                .iter()
                .position(|entry| entry.current)
                .unwrap_or(0);
            self.wallpaper_last_selected = None;
            self.wallpaper_last_count = 0;
            self.wallpaper_pending = None;
            self.wallpaper_hover_side = None;
            self.wallpaper_requested.clear();
            self.wallpaper_previewed = self
                .wallpapers
                .get(self.wallpaper_selected)
                .map(|entry| entry.path.to_string_lossy().into_owned());
            self.anims
                .wallpaper_slide
                .jump(self.wallpaper_selected as f32);
        }
        self.dirty = true;
    }

    pub fn close_surface(&mut self, now: Instant) {
        if self.surface == Surface::Media {
            let target = self.media_fraction();
            self.anims.media_progress.jump(target);
        }
        if self.surface != Surface::None {
            self.closing = Some(self.surface);
            self.closing_at = now;
        }
        self.surface = Surface::None;
        self.active_tray = None;
        self.tray_anchor = 0.0;
        self.drag = Drag::None;
        self.wallpaper_pending = None;
        self.dirty = true;
    }

    fn show_osd(&mut self, text: String, now: Instant) {
        self.osd = Some((text, now, true));
        self.anims.osd.set(1.0, self.motion(220.0), now);
    }

    pub fn toggle_tray_menu(&mut self, index: usize, now: Instant) {
        let Some(item) = self.tray_items.get(index).cloned() else {
            return;
        };
        if self.surface == Surface::Tray && self.active_tray.as_deref() == Some(item.service.as_str()) {
            self.close_surface(now);
            return;
        }
        self.tray_anchor = self.tray_anchor.max(self.anims.width.value(now));
        self.active_tray = Some(item.service.clone());
        self.tray_menu.clear();
        self.tray_menu_service = item.service.clone();
        self.tray_menu_path = item.menu_path.clone();
        self.open_surface(Surface::Tray);
        tray::fetch_menu(item, self.tx.clone());
    }

    fn motion(&self, milliseconds: f32) -> f32 {
        if self.cfg.general.motion {
            milliseconds / 1000.0
        } else {
            0.0
        }
    }

    /// Delay until the next timer-driven wakeup. Animation frames are paced
    /// by wl_surface.frame callbacks, so the timer only needs to wake for wall
    /// clock rollover or pending UI deadlines, not every 16 ms while idle.
    pub fn next_poll_delay(&self, now: Instant) -> Duration {
        let mut delay = Duration::from_secs(60);
        let mut consider = |candidate: Duration| {
            if candidate < delay {
                delay = candidate;
            }
        };
        if let Ok(d) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            let rem_ns = (60 - d.as_secs() % 60) * 1_000_000_000u64;
            let ns = rem_ns
                .saturating_sub(d.subsec_nanos() as u64)
                .saturating_add(2_000_000);
            consider(Duration::from_nanos(ns.max(1_000_000)));
        }
        if self.preview && self.surface == Surface::None && !self.hovered {
            let deadline =
                self.preview_at + Duration::from_millis(self.cfg.notifications.preview_ms);
            consider(deadline.saturating_duration_since(now));
        }
        if self.surface == Surface::Launcher && self.launcher.splash.is_none() {
            consider(self.caret_next.saturating_duration_since(now));
        }
        if self.closing.is_some() {
            let deadline = self.closing_at + Duration::from_millis(280);
            consider(deadline.saturating_duration_since(now));
        }
        if let Some(at) = self.menu_close_at {
            consider(at.saturating_duration_since(now));
        }
        if let Some((_, started, shown)) = &self.osd {
            let ms = if *shown { 900 } else { 1200 };
            let deadline = *started + Duration::from_millis(ms);
            consider(deadline.saturating_duration_since(now));
        }
        if let Some(splash) = &self.launcher.splash {
            let deadline = splash.started + Duration::from_millis(340);
            consider(deadline.saturating_duration_since(now));
        }
        if let Some((_, due)) = &self.wallpaper_pending {
            consider(due.saturating_duration_since(now));
        }
        delay.max(Duration::from_millis(1))
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        self.anims.step(now);
        for spring in self.launcher_highlight.iter_mut() {
            spring.step(now);
        }
        if self.surface != Surface::Wallpaper {
            self.wallpaper_pending = None;
        } else if self
            .wallpaper_pending
            .as_ref()
            .is_some_and(|(_, due)| now >= *due)
        {
            if let Some((path, _)) = self.wallpaper_pending.take() {
                let text = path.to_string_lossy().into_owned();
                if self.wallpaper_previewed.as_deref() != Some(text.as_str()) {
                    self.wallpaper_previewed = Some(text);
                    crate::wallpaper::apply(&path);
                }
            }
        }
        let was_dirty = self.dirty;
        self.dirty = false;
        let highlight_active = self
            .launcher_highlight
            .iter()
            .any(|spring| spring.active(now));
        let animating = self.anims.active(now)
            || self.row_transition_at.is_some()
            || highlight_active;
        let settling = self.was_animating && !animating;

        // Qt's HoverHandler on the pill updates as the pill's geometry changes;
        // wl_pointer only sends leave on motion. When a panel collapses out
        // from under a stationary cursor, drop the stale hover state as soon
        // as the shrinking pill no longer contains the pointer, otherwise the
        // island stays parked in the hover band instead of closing.
        if self.hovered && !self.pointer_in_pill(now) {
            self.clear_hover(now);
        }

        // Expire a notification peek before deciding whether there is work to
        // do; otherwise a static preview keeps the shell redrawing forever.
        if self.preview && now.duration_since(self.preview_at) >= Duration::from_millis(self.cfg.notifications.preview_ms) {
            if self.surface == Surface::None && !self.hovered {
                self.preview = false;
                self.dirty = true;
            }
        }

        // Blink the launcher text caret while its input is visible. This only
        // ticks the dirty flag twice a second, and never runs while idle.
        if self.surface == Surface::Launcher && self.launcher.splash.is_none() {
            if now >= self.caret_next {
                self.caret_visible = !self.caret_visible;
                self.caret_next = now + Duration::from_millis(530);
                self.dirty = true;
            }
        } else {
            self.caret_visible = false;
        }

        // Nothing is animating and no event arrived since the previous frame.
        // Recomputing layout targets (font measurements, clock formatting) at
        // 60 Hz while idle is what kept a core busy; skip until the wall clock
        // moves to the next second so the minute can roll over.
        let quiescent = !was_dirty
            && !self.dirty
            && !animating
            && !settling
            && self.closing.is_none()
            && self.menu_close_at.is_none()
            && self.osd.is_none()
            && self.wallpaper_pending.is_none()
            && self.launcher.splash.is_none();
        let minute = wall_minute();
        if quiescent {
            if minute == self.last_minute {
                return false;
            }
            self.last_minute = minute;
        } else {
            self.last_minute = minute;
            if settling {
                // A tween just reached its target. Paint once more at the exact
                // final values instead of leaving the last sub-frame off.
                self.dirty = true;
            }
            self.was_animating = animating;
        }

        if let Some(closing) = self.closing {
            if now.duration_since(self.closing_at) >= Duration::from_millis(280) {
                self.closing = None;
                if closing == Surface::Launcher {
                    self.launcher.reset();
                    self.fonts.release_emoji();
                }
                if closing == Surface::Tray {
                    self.tray_menu.clear();
                }
                if closing == Surface::Media {
                    let art = self.media().art_url;
                    let path = art.strip_prefix("file://").unwrap_or(&art);
                    self.images.drop_path_above(path, 128);
                }
                // The fade tween can still be a hair above zero when the close
                // times out; without one final clean frame those last faded
                // pixels stay on screen forever (nothing else redraws).
                self.dirty = true;
                unsafe { libc::malloc_trim(0); }
            }
        }

        if let Some(at) = self.menu_close_at {
            if now >= at {
                self.menu_close_at = None;
                if self.surface == Surface::Tray && !self.hovered && !self.tray_menu_hovered {
                    self.close_surface(now);
                }
            }
        }

        if let Some((_, started, shown)) = &self.osd {
            if *shown && now.duration_since(*started) >= Duration::from_millis(900) {
                self.osd = Some((self.osd.as_ref().unwrap().0.clone(), *started, false));
                self.anims.osd.set(0.0, self.motion(220.0), now);
            }
        }
        if let Some((_, started, shown)) = &self.osd {
            if !*shown && now.duration_since(*started) >= Duration::from_millis(1200) {
                self.osd = None;
                // Repaint once without it so the faded frame cannot linger.
                self.dirty = true;
            }
        }

        if self.launcher.splash.is_some() && self.launcher.splash_done() {
            self.launcher.splash = None;
            self.close_surface(now);
        }

        if minute != self.clock_minute {
            self.refresh_clock(minute);
            self.dirty = true;
        }

        let (tw, th) = self.targets();
        let dur = self.motion(240.0);
        self.anims.width.set(tw, dur, now);
        self.anims.height.set(th, dur, now);

        let wide = self.wide();
        let date_w = if wide { self.clock_date_w } else { 0.0 };
        self.anims.date.set(date_w, self.motion(220.0), now);
        self.anims
            .date_gap
            .set(if wide { 8.0 } else { 0.0 }, self.motion(220.0), now);
        // Workspace shapes leave early on collapse instead of lingering over
        // the clock as the pill narrows.
        let ws_target = if self.expanded() { 1.0 } else { 0.0 };
        self.anims.workspaces.set(
            ws_target,
            self.motion(if ws_target > 0.5 { 180.0 } else { 55.0 }),
            now,
        );
        let ws_dur = self.motion(120.0);
        for i in 0..5 {
            let focused = self.focused_ws == (i + 1) as i32;
            self.anims.ws_widths[i].set(
                if focused { WS_WIDTH_ACTIVE } else { WS_WIDTH_IDLE },
                ws_dur,
                now,
            );
            self.anims.ws_active[i].set(if focused { 1.0 } else { 0.0 }, ws_dur, now);
        }
        self.anims.notif_reveal.set(
            if self.notifications_visible() { 1.0 } else { 0.0 },
            self.motion(220.0),
            now,
        );
        let volume_target = if self.volume_visible() { 1.0 } else { 0.0 };
        self.anims.volume_reveal.set(
            volume_target,
            self.motion(if volume_target > 0.5 { 160.0 } else { 90.0 }),
            now,
        );
        // Search input (0) <-> volume slider (1): launcher opens toward the
        // input, dismissing it toward the hover volume card.
        self.anims.control_morph.set(
            if self.surface == Surface::Launcher { 0.0 } else { 1.0 },
            self.motion(240.0),
            now,
        );
        self.anims.media_reveal.set(
            if self.surface == Surface::Media { 1.0 } else { 0.0 },
            self.motion(220.0),
            now,
        );
        self.anims.wallpaper_reveal.set(
            if self.surface == Surface::Wallpaper { 1.0 } else { 0.0 },
            self.motion(220.0),
            now,
        );
        if self.media_shown() {
            self.anims
                .media_controls
                .set_delayed(1.0, self.motion(180.0), self.motion(90.0), now);
        } else {
            self.anims.media_controls.set(0.0, self.motion(70.0), now);
        }
        if self.surface == Surface::Launcher {
            self.anims
                .launcher_reveal
                .set_delayed(1.0, self.motion(180.0), self.motion(100.0), now);
        } else {
            self.anims.launcher_reveal.set(0.0, self.motion(70.0), now);
        }
        if self.surface == Surface::Tray {
            self.anims
                .tray_reveal
                .set_delayed(1.0, self.motion(200.0), self.motion(80.0), now);
        } else {
            self.anims.tray_reveal.set(0.0, self.motion(70.0), now);
        }
        self.anims.hero.set(
            if self.media_shown() { 1.0 } else { 0.0 },
            self.motion(240.0),
            now,
        );
        self.anims.hero_opacity.set(
            if self.hero_shown() { 1.0 } else { 0.0 },
            self.motion(220.0),
            now,
        );
        let media = self.media();
        let dimmed = media.active
            && !media.playing
            && !(self.show_thumb() && self.hover_action == Some(Action::Thumb));
        self.anims
            .media_dim
            .set(if dimmed { 1.0 } else { 0.0 }, self.motion(220.0), now);
        self.anims.media_play.set(
            if media.playing { 1.0 } else { 0.0 },
            self.motion(180.0),
            now,
        );
        if self.drag == Drag::None {
            self.anims.volume.set(
                if self.volume.muted { 0.0 } else { self.volume.volume },
                self.motion(120.0),
                now,
            );
        }
        self.anims.volume_mute.set(
            if self.volume.muted { 1.0 } else { 0.0 },
            self.motion(150.0),
            now,
        );

        let redraw = was_dirty
            || self.dirty
            || self.anims.active(now)
            || self.row_transition_at.is_some()
            || self
                .launcher_highlight
                .iter()
                .any(|spring| spring.active(now))
            || self.closing.is_some()
            || self.menu_close_at.is_some()
            || self.osd.is_some()
            || self.launcher.splash.is_some();
        if redraw && std::env::var_os("HALO_DEBUG").is_some() {
            use std::sync::atomic::{AtomicU64, Ordering};
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 60 == 1 {
                eprintln!(
                    "halo: tick redraw {n}: was_dirty={was_dirty} dirty={} anim={} preview={} closing={} menu={} osd={} splash={} tweens=[{},{},{},{},{},{},{},{},{},{},{}]",
                    self.dirty,
                    self.anims.active(now),
                    self.preview,
                    self.closing.is_some(),
                    self.menu_close_at.is_some(),
                    self.osd.is_some(),
                    self.launcher.splash.is_some(),
                    self.anims.width.active(now),
                    self.anims.height.active(now),
                    self.anims.date.active(now),
                    self.anims.workspaces.active(now),
                    self.anims.notif_reveal.active(now),
                    self.anims.volume_reveal.active(now),
                    self.anims.media_reveal.active(now),
                    self.anims.hero.active(now),
                    self.anims.hero_opacity.active(now),
                    self.anims.osd.active(now),
                    self.anims.volume.active(now),
                );
            }
        }
        redraw
    }

    // ------------------------------------------------------------------
    // Layout

    pub fn layout(&mut self, now: Instant) -> Layout {
        let width = self.cfg.general.window_width as f32;
        let w = self.anims.width.value(now).max(1.0);
        let h = self.anims.height.value(now).max(1.0);
        // Keep the fractional x: the QML island is centre-anchored, so during
        // width tweens both edges move by fractions of a pixel. Rounding here
        // made the pill jump sideways one pixel at a time.
        let pill = Rect::new((width - w) / 2.0, self.top_margin(), w, h);
        let mut layout = Layout {
            width,
            pill,
            height_anim: h,
            control_morph: self.anims.control_morph.value(now).clamp(0.0, 1.0),
            bar: Rect::new(pill.x, pill.y, w, self.bar_height()),
            ..Default::default()
        };

        self.layout_bar(&mut layout, now);
        self.layout_notifications(&mut layout, now);
        self.layout_volume(&mut layout, now);
        self.layout_media(&mut layout, now);
        self.layout_wallpaper(&mut layout, now);
        self.layout_launcher(&mut layout, now);
        self.layout_shared_icon(&mut layout, now);
        self.layout_tray_menu(&mut layout, now);
        self.layout_hero(&mut layout, now);
        self.layout_osd(&mut layout, now);
        layout
    }

    fn layout_bar(&mut self, layout: &mut Layout, now: Instant) {
        let bar = layout.bar;
        let w = bar.w;
        let focus = self.anims.workspaces.value(now);
        layout.workspace_focus = focus;

        layout.hits.push(Hit {
            rect: bar,
            action: Action::Bar,
        });

        let mut x = bar.x + WORKSPACE_INSET;
        let mut dots = Vec::with_capacity(5);
        for i in 0..5 {
            let id = (i + 1) as i32;
            let dw = self.anims.ws_widths[i]
                .value(now)
                .clamp(WS_WIDTH_IDLE, WS_WIDTH_ACTIVE);
            let active = self.anims.ws_active[i].value(now).clamp(0.0, 1.0);
            let rect = Rect::new(
                x,
                bar.y + (self.bar_height() - WS_HEIGHT) / 2.0,
                dw,
                WS_HEIGHT,
            );
            dots.push((rect, id, active));
            if focus > 0.001 {
                layout.hits.push(Hit {
                    rect: Rect::new(x - 4.0, bar.y + 4.0, dw + 8.0, self.bar_height() - 8.0),
                    action: Action::Workspace(id),
                });
            }
            x += dw + WS_GAP;
        }
        layout.workspaces = dots;

        // clock: one consistent size whether collapsed or expanded.
        let time = self.clock_time.clone();
        let date = self.clock_date.clone();
        let time_w = self.clock_time_w;
        let date_w = self.anims.date.value(now);
        let spacing = self.anims.date_gap.value(now);
        let total = date_w + spacing + time_w;
        let start = bar.x + (w - total) / 2.0;
        let line = self.fonts.line_height(CLOCK_PX, true);
        let top = bar.y + (self.bar_height() - line) / 2.0;
        if date_w > 0.5 {
            layout.date = Some((Rect::new(start, top, date_w, line), date));
        }
        layout.time = (start + date_w + spacing, top, time);

        // tray
        let show_thumb = self.show_thumb();
        let show_media_close = self.surface == Surface::Media;
        let show_wallpaper_close = self.surface == Surface::Wallpaper;
        let tray_has = !self.tray_items.is_empty();
        let row_w = self.tray_row_width();
        let has_slot = show_thumb || show_media_close || show_wallpaper_close;
        // The media thumbnail/close button gets its own slot after the tray
        // icons; neither the icons nor the slot overlap one another.
        let total_w = row_w
            + if has_slot {
                TRAY_CARD + if tray_has { TRAY_GAP } else { 0.0 }
            } else {
                0.0
            };
        let tray_x = bar.x + w - TRAY_INSET - total_w;
        let mut tray = Vec::new();
        let mut tray_icons = Vec::new();
        for (i, item) in self.tray_items.iter().enumerate() {
            let x = tray_x + i as f32 * (TRAY_CARD + TRAY_GAP);
            let rect = Rect::new(x, bar.y + (self.bar_height() - TRAY_CARD) / 2.0, TRAY_CARD, TRAY_CARD);
            layout.hits.push(Hit {
                rect,
                action: Action::TrayIcon(i),
            });
            tray.push((rect, i));
            let icon = if let Some(pixmap) = &item.pixmap {
                Some(pixmap.clone())
            } else if !item.icon_name.is_empty() {
                // QML renders tray artwork with sourceSize = 20 (trayIcon).
                self.images.image(&item.icon_name, TRAY_ICON as u32)
            } else {
                None
            };
            tray_icons.push(icon);
        }
        layout.tray = tray;
        layout.tray_icons = tray_icons;

        if show_media_close || show_wallpaper_close {
            // Full-panel surfaces replace the top-bar preview thumbnail with a
            // close button, so it docks in the same 40 px slot.
            let rect = Rect::new(
                bar.x + w - TRAY_INSET - TRAY_CARD,
                bar.y + (self.bar_height() - TRAY_CARD) / 2.0,
                TRAY_CARD,
                TRAY_CARD,
            );
            if show_media_close {
                layout.media_close =
                    Some((rect, self.hover_action == Some(Action::MediaClose)));
                layout.hits.push(Hit {
                    rect,
                    action: Action::MediaClose,
                });
            } else {
                layout.wallpaper_close =
                    Some((rect, self.hover_action == Some(Action::WallpaperClose)));
                layout.hits.push(Hit {
                    rect,
                    action: Action::WallpaperClose,
                });
            }
        }

        let t = self.anims.hero.value(now);
        let hero_opacity = self.anims.hero_opacity.value(now);
        if self.media().active && hero_opacity > 0.001 && t < 0.999 {
            let small = Rect::new(
                bar.x + w - TRAY_INSET - TRAY_CARD,
                bar.y + (self.bar_height() - TRAY_CARD) / 2.0,
                TRAY_CARD,
                TRAY_CARD,
            );
            layout.thumb = Some(small);
            if self.show_thumb() {
                layout.hits.push(Hit {
                    rect: small,
                    action: Action::Thumb,
                });
            }
        }
    }

    fn layout_notifications(&mut self, layout: &mut Layout, now: Instant) {
        let reveal = self.anims.notif_reveal.value(now);
        layout.notif_reveal = reveal;
        layout.notif_compact = self.notif_compact();
        if reveal <= 0.001 || !self.notifications_visible() {
            return;
        }
        let card_w = layout.bar.w - 2.0 * INSET;
        let x = layout.pill.x + INSET;
        let mut y = layout.pill.y + self.bar_height();
        let compact = layout.notif_compact;
        if compact {
            if let Some(n) = self.notifications.first() {
                let ch = self.card_height(n, card_w, true);
                layout.notif_cards.push(self.card(n, Rect::new(x, y, card_w, ch), true));
            }
        } else if self.notifications.is_empty() {
            layout.notif_empty = true;
        } else {
            let area = Rect::new(x, y, card_w, self.notif_area_height());
            let total = self.full_list_height();
            layout.notif_overflow = total > area.h + 1.0;
            layout.notif_list = Some(area);
            layout.hits.push(Hit {
                rect: area,
                action: Action::NotificationBody(0),
            });
            y -= self.notif_scroll;
            for n in &self.notifications {
                let ch = self.card_height(n, card_w, false);
                let rect = Rect::new(x, y, card_w, ch);
                if rect.bottom() >= area.y && rect.y <= area.bottom() {
                    layout.notif_cards.push(self.card(n, rect, false));
                }
                y += ch + GAP;
            }
            // The body hit covers the list; card-specific hits above were added
            // later so they win.
        }
        self.add_card_hits(layout);
    }

    fn card(&self, n: &Notification, rect: Rect, compact: bool) -> CardLayout {
        let time = self.notif_time(n);
        let title_h = self.fonts.line_height(NOTIF_TITLE_PX, true).max(18.0);
        let attachment = if n.attachment.is_some() {
            self.attachment_size(n, compact).map(|(w, h)| {
                Rect::new(
                    rect.right() - CARD_PAD - CLOSE_ZONE - w,
                    rect.y + CARD_PAD + title_h + 4.0,
                    w,
                    h,
                )
            })
        } else {
            None
        };
        let close_hover = self.hover_action == Some(Action::NotificationClose(n.id));
        let (body_w, cap) = self.notif_body_width(n, rect.w, compact);
        let body_lines = if n.body.is_empty() {
            Arc::new(Vec::new())
        } else {
            self.notif_wrap(n, body_w, cap)
        };
        CardLayout {
            rect,
            id: n.id,
            summary: n.summary.clone(),
            icon: n.icon.clone(),
            attachment: n.attachment.clone(),
            attachment_rect: attachment,
            close_hover,
            time,
            body_lines,
        }
    }

    fn add_card_hits(&self, layout: &mut Layout) {
        for card in &layout.notif_cards {
            let close = Rect::new(card.rect.right() - CLOSE_ZONE, card.rect.y, CLOSE_ZONE, card.rect.h);
            if let Some(attach) = card.attachment_rect {
                layout.hits.push(Hit {
                    rect: attach,
                    action: Action::NotificationAttachment(card.id),
                });
            }
            layout.hits.push(Hit {
                rect: Rect::new(card.rect.x, card.rect.y, card.rect.w - CLOSE_ZONE, card.rect.h),
                action: Action::NotificationBody(card.id),
            });
            layout.hits.push(Hit {
                rect: close,
                action: Action::NotificationClose(card.id),
            });
        }
    }

    /// Current volume glyph overlay layers (two waves and muted slash) from
    /// the animated level. Shared by the volume card and the search/volume
    /// morph so the target always reflects the live volume state.
    fn volume_glyph_layers(&self, now: Instant) -> ([f32; 2], f32) {
        let percent_value = if self.drag == Drag::Volume {
            self.drag_value
        } else {
            self.anims.volume.value(now)
        };
        let level = if self.volume.ready && !self.volume.muted {
            percent_value.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let wave = |lo: f32, hi: f32| {
            let t = ((level - lo) / (hi - lo)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let mute_opacity = if self.volume.ready && self.volume.muted {
            self.anims.volume_mute.value(now).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (
            [
                wave(0.03, 0.22) * (1.0 - mute_opacity),
                wave(0.30, 0.56) * (1.0 - mute_opacity),
            ],
            mute_opacity,
        )
    }

    fn layout_shared_icon(&self, layout: &mut Layout, now: Instant) {
        let Some(launcher) = &layout.launcher else {
            return;
        };
        let Some((glyph, glyph_rect, primary)) = &launcher.glyph else {
            return;
        };
        if *glyph != Icon::Search {
            return;
        }
        let progress = layout.control_morph.clamp(0.0, 1.0);
        let field = launcher.search_rect;
        // Search glyph box is inset 10 px and drawn at 25 px; the volume mute
        // button is inset 8 px and drawn at 22 px. Both are vertically centered.
        let cx = (glyph_rect.x + glyph_rect.w / 2.0)
            + ((field.x + 22.0) - (glyph_rect.x + glyph_rect.w / 2.0)) * progress;
        let cy = field.y + field.h / 2.0;
        let size = 25.0 + (22.0 - 25.0) * progress;
        let alpha = ((1.0 - progress) + layout.volume_reveal).clamp(0.0, 1.0);
        let (waves, mute_opacity) = self.volume_glyph_layers(now);
        let mute_hover = self.hover_action == Some(Action::VolumeMute);
        let volume_weight = if mute_hover {
            WEIGHT_BOLD
        } else if self.volume.muted {
            WEIGHT_REGULAR
        } else {
            WEIGHT_MEDIUM
        };
        layout.shared_icon = Some(SharedIconLayout {
            progress,
            cx,
            cy,
            size,
            alpha,
            search_weight: if *primary { WEIGHT_MEDIUM } else { WEIGHT_REGULAR },
            volume_weight,
            search_primary: *primary,
            muted: self.volume.muted,
            waves,
            mute_opacity,
        });
    }

    fn layout_volume(&mut self, layout: &mut Layout, now: Instant) {
        let morph = layout.control_morph;
        // Keep the row laid out while its reveal tween is still fading out
        // after hover ends; the height tween shrinks underneath it.
        let reveal = self.anims.volume_reveal.value(now) * morph;
        layout.volume_reveal = reveal;
        if reveal <= 0.001 {
            return;
        }
        let search_rect = self.search_target_rect(layout);
        let volume_rect = self.volume_target_rect(layout);
        let rect = Self::lerp_rect(search_rect, volume_rect, morph);
        let radius = (SEARCH_FIELD_HEIGHT * 0.5)
            + (CARD_RADIUS - SEARCH_FIELD_HEIGHT * 0.5) * morph;
        // Plain leading glyph, left-aligned exactly like the workspace shapes
        // above; the hit target is slightly wider than the glyph itself.
        let mute = Rect::new(
            rect.x + 8.0,
            rect.y + (rect.h - 28.0) / 2.0,
            28.0,
            28.0,
        );
        let pad = 12.0;
        let percent_w = 44.0;
        let track_x = mute.right() + 6.0;
        let track_w = (rect.right() - pad - percent_w - 8.0 - track_x).max(10.0);
        let track = Rect::new(
            track_x,
            rect.y + (rect.h - SLIDER_TRACK_H) / 2.0,
            track_w,
            SLIDER_TRACK_H,
        );
        let percent_value = if self.drag == Drag::Volume {
            self.drag_value
        } else {
            self.anims.volume.value(now)
        };
        let percent = if !self.volume.ready {
            "-".to_string()
        } else if self.volume.muted {
            "muted".to_string()
        } else {
            format!("{}%", (percent_value * 100.0).round() as i32)
        };
        let (waves, mute_opacity) = self.volume_glyph_layers(now);
        if morph > 0.05 && reveal > 0.05 {
            // Register the slider before the mute button so the button keeps
            // priority if the expanded slider target touches its edge.
            layout.hits.push(Hit {
                rect: Rect::slider_hit(track),
                action: Action::VolumeTrack,
            });
            layout.hits.push(Hit {
                rect: mute,
                action: Action::VolumeMute,
            });
        }
        layout.volume = Some(VolumeLayout {
            rect,
            radius,
            track,
            mute,
            glyph: Icon::VolumeZero,
            waves,
            mute_opacity,
            percent,
            muted: self.volume.muted,
            display: percent_value,
            track_hover: self.hover_action == Some(Action::VolumeTrack)
                || self.drag == Drag::Volume,
        });
    }

    fn layout_media(&mut self, layout: &mut Layout, now: Instant) {
        let reveal = self.anims.media_reveal.value(now);
        layout.media_reveal = reveal;
        if reveal <= 0.001 {
            return;
        }
        let mv = self.media();
        let side = INSET;
        let content_x = layout.pill.x + side;
        let content_w = layout.bar.w - 2.0 * side;
        let title_lh = self.fonts.line_height(MEDIA_TITLE_PX, true).max(20.0);
        let artist_lh = self.fonts.line_height(MEDIA_ARTIST_PX, false).max(18.0);
        let (_, art_h) = self.media_art_size();
        let top = layout.pill.y + self.bar_height();
        let art_top = top;
        let title_y = art_top + art_h + 12.0;
        let artist_y = title_y + title_lh + 2.0;
        let slider_y = artist_y + artist_lh + 10.0;
        let controls_y = slider_y + MEDIA_SLIDER_H + 10.0;
        let time_w = self.fonts.measure("00:00", MEDIA_TIME_PX, true).ceil().max(30.0);
        let track_x = content_x + time_w + 18.0;
        let track_w = (content_w - 2.0 * (time_w + 18.0)).max(10.0);
        let track = Rect::new(
            track_x,
            slider_y + (MEDIA_SLIDER_H - SLIDER_TRACK_H) / 2.0,
            track_w,
            SLIDER_TRACK_H,
        );
        let progress = if self.drag == Drag::Seek {
            self.drag_value
        } else if mv.length > 0.0 {
            (mv.position / mv.length).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let display_progress = if self.drag == Drag::Seek {
            self.drag_value.clamp(0.0, 1.0)
        } else {
            self.anims.media_progress.value(now).clamp(0.0, 1.0)
        };
        let elapsed = format_time(progress as f64 * mv.length);
        let total = if mv.length > 0.0 {
            format_time(mv.length)
        } else {
            "--:--".to_string()
        };
        let mut controls = Vec::new();
        let buttons = [
            (Action::MediaPrevious, Icon::Previous, 20.0, mv.can_previous, false),
            (
                Action::MediaPlay,
                if mv.playing { Icon::Pause } else { Icon::Play },
                22.0,
                mv.can_toggle,
                true,
            ),
            (Action::MediaNext, Icon::Next, 20.0, mv.can_next, false),
        ];
        let gap = 20.0;
        let box_w = 44.0;
        let row_w = box_w * 3.0 + gap * 2.0;
        let controls_reveal = self.anims.media_controls.value(now).clamp(0.0, 1.0);
        let mut bx = layout.pill.x + (layout.bar.w - row_w) / 2.0;
        for (index, (action, glyph, size, enabled, filled)) in buttons.into_iter().enumerate() {
            let rect = Rect::new(
                bx,
                controls_y + (MEDIA_CONTROLS_H - 36.0) / 2.0,
                box_w,
                MEDIA_CONTROLS_H,
            );
            let hovered = self.hover_action == Some(action);
            if enabled {
                layout.hits.push(Hit { rect, action });
            }
            controls.push(ControlLayout {
                rect,
                glyph,
                size,
                enabled,
                hovered,
                filled,
                alpha: stagger_alpha(controls_reveal, index, 0.08),
            });
            bx += box_w + gap;
        }
        if mv.can_seek {
            layout.hits.push(Hit {
                rect: Rect::slider_hit(track),
                action: Action::MediaSeek,
            });
        }
        layout.media = Some(MediaLayout {
            title: mv.title.clone(),
            artist: mv.artist.clone(),
            title_rect: Rect::new(content_x, title_y, content_w, title_lh),
            artist_rect: Rect::new(content_x, artist_y, content_w, artist_lh),
            elapsed,
            total,
            elapsed_rect: Rect::new(content_x, slider_y, time_w, MEDIA_SLIDER_H),
            total_rect: Rect::new(content_x + content_w - time_w, slider_y, time_w, MEDIA_SLIDER_H),
            track,
            progress: display_progress,
            can_seek: mv.can_seek,
            seek_hover: self.hover_action == Some(Action::MediaSeek),
            controls,
            play_progress: self.anims.media_play.value(now).clamp(0.0, 1.0),
        });
    }

    fn layout_hero(&mut self, layout: &mut Layout, now: Instant) {
        let mv = self.media();
        let opacity = self.anims.hero_opacity.value(now);
        if !mv.active || opacity <= 0.001 {
            return;
        }
        let t = self.anims.hero.value(now);
        // Always morph toward the same aspect-fitted box the media panel
        // lays out. Computing this from the animated pill width would let the
        // ratio drift mid-transition and crop the artwork.
        let (big_w, big_h) = self.media_art_size();
        let small = Rect::new(
            layout.pill.x + layout.bar.w - TRAY_INSET - TRAY_CARD,
            layout.pill.y + (self.bar_height() - TRAY_CARD) / 2.0,
            TRAY_CARD,
            TRAY_CARD,
        );
        let big = Rect::new(
            layout.pill.x + (layout.bar.w - big_w) / 2.0,
            layout.pill.y + self.bar_height(),
            big_w,
            big_h,
        );
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let rect = Rect::new(
            lerp(small.x, big.x),
            lerp(small.y, big.y),
            lerp(small.w, big.w),
            lerp(small.h, big.h),
        );
        let radius = TRAY_CARD / 2.0 + (ART_RADIUS - TRAY_CARD / 2.0) * t;
        let dim = self.anims.media_dim.value(now).clamp(0.0, 1.0);
        layout.hero = Some((rect, radius, dim));
        layout.hero_art = mv.art_url.clone();
        let art_path = mv.art_url.strip_prefix("file://").unwrap_or(&mv.art_url).to_string();
        if !art_path.is_empty() && !art_path.starts_with("http") {
            // The idle pill only shows a 28 px thumbnail; decoding the full
            // 512 px artwork there cost ~0.6 MB RSS for an image never shown
            // until the media panel (or its morph) is open.
            let full = self.surface == Surface::Media
                || self.closing == Some(Surface::Media)
                || t > 0.01;
            let target = if full { 512 } else { 128 };
            layout.hero_image = self.images.cached_image(&art_path, target);
            if layout.hero_image.is_none() {
                self.request_image(&art_path, target);
            }
        }
        if self.show_thumb() && t < 0.5 {
            layout.hits.push(Hit {
                rect,
                action: Action::Thumb,
            });
        }
    }

    /// Search bar rect for the current pill geometry.
    fn search_target_rect(&self, layout: &Layout) -> Rect {
        let search_h = self.launcher_search_height();
        let w = layout.bar.w - 2.0 * INSET;
        Rect::new(
            layout.pill.x + INSET,
            layout.pill.y + self.bar_height() + (search_h - SEARCH_FIELD_HEIGHT) / 2.0,
            w,
            SEARCH_FIELD_HEIGHT,
        )
    }

    /// Hover volume card rect. While the launcher and hover states morph into
    /// each other, anchor the shared control to the final hover height rather
    /// than the animated pill height. Otherwise both the pill height and the
    /// morph move the control and it visibly dips down then back up.
    fn volume_target_rect(&self, layout: &Layout) -> Rect {
        let w = layout.bar.w - 2.0 * INSET;
        let base_height = if self.surface == Surface::Launcher
            || self.closing == Some(Surface::Launcher)
        {
            self.hover_height()
        } else {
            layout.height_anim
        };
        Rect::new(
            layout.pill.x + INSET,
            layout.pill.y + base_height - BOTTOM_INSET - VOLUME_HEIGHT,
            w,
            VOLUME_HEIGHT,
        )
    }

    fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
        let t = t.clamp(0.0, 1.0);
        Rect::new(
            a.x + (b.x - a.x) * t,
            a.y + (b.y - a.y) * t,
            a.w + (b.w - a.w) * t,
            a.h + (b.h - a.h) * t,
        )
    }

    fn layout_wallpaper(&mut self, layout: &mut Layout, now: Instant) {
        let reveal = self.anims.wallpaper_reveal.value(now).clamp(0.0, 1.0);
        layout.wallpaper_reveal = reveal;
        let shown =
            self.surface == Surface::Wallpaper || self.closing == Some(Surface::Wallpaper);
        if !shown {
            return;
        }
        let active = self.surface == Surface::Wallpaper;
        let (card_w, card_h, gap) = self.wallpaper_carousel();
        let step = card_w + gap;
        let viewport = Rect::new(
            layout.pill.x + INSET,
            layout.pill.y + self.bar_height(),
            (layout.pill.w - 2.0 * INSET).max(1.0),
            card_h + 2.0 * WALLPAPER_PAD,
        );
        let card_y = viewport.y + WALLPAPER_PAD;
        let center_x = viewport.x + (viewport.w - card_w) / 2.0;
        let count = self.wallpapers.len();
        if count == 0 {
            self.wallpaper_last_selected = None;
            self.wallpaper_last_count = 0;
        } else {
            let selected = self.wallpaper_selected.min(count - 1);
            if self.wallpaper_last_selected.is_none() || self.wallpaper_last_count != count {
                self.anims.wallpaper_slide.jump(selected as f32);
            } else if self.wallpaper_last_selected != Some(selected) {
                let prev = self.wallpaper_last_selected.unwrap_or(selected) as f32;
                let delta = cyclic_offset(selected as f32, prev, count as f32);
                let target = self.anims.wallpaper_slide.target + delta;
                self.anims
                    .wallpaper_slide
                    .set(target, self.motion(280.0), now);
            }
            self.wallpaper_last_selected = Some(selected);
            self.wallpaper_last_count = count;
        }
        let slide = self.anims.wallpaper_slide.value(now);
        if active && count > 0 {
            let selected = self.wallpaper_selected.min(count - 1);
            let path = self.wallpapers[selected].path.to_string_lossy().into_owned();
            self.request_wallpaper_thumb(&path, true);
        }
        let mut cards = Vec::new();
        for i in 0..count {
            let offset = cyclic_offset(i as f32, slide, count as f32);
            if offset.abs() > 1.75 {
                continue;
            }
            let x = center_x + offset * step;
            let rect = Rect::new(x, card_y, card_w, card_h);
            let visible_x0 = rect.x.max(viewport.x);
            let visible_x1 = (rect.x + rect.w).min(viewport.x + viewport.w);
            if visible_x1 <= visible_x0 + 0.5 {
                continue;
            }
            if active {
                layout.hits.push(Hit {
                    rect: Rect::new(
                        visible_x0,
                        rect.y,
                        visible_x1 - visible_x0,
                        rect.h,
                    ),
                    action: Action::WallpaperCard(i),
                });
            }
            let path = self.wallpapers[i].path.to_string_lossy().into_owned();
            if active {
                self.request_wallpaper_thumb(&path, true);
            }
            cards.push(WallpaperCardLayout {
                rect,
                path,
                alpha: reveal,
            });
        }
        layout.wallpaper = Some(WallpaperLayout {
            viewport,
            cards,
            highlight: Rect::new(center_x, card_y, card_w, card_h),
            empty: count == 0,
        });
    }

    fn layout_launcher(&mut self, layout: &mut Layout, now: Instant) {
        let shown = self.surface == Surface::Launcher || self.closing == Some(Surface::Launcher);
        if !shown {
            return;
        }
        let reveal = self.anims.launcher_reveal.value(now).clamp(0.0, 1.0);
        let x = layout.pill.x;
        let y = layout.pill.y + self.bar_height();
        let w = layout.bar.w;
        let search_h = self.launcher_search_height();
        // M3 filled search bar inside a compact header. During the
        // launcher <-> hover transition the same rect morphs into the volume
        // card at the bottom of the pill.
        let search_rect = self.search_target_rect(layout);
        let volume_rect = self.volume_target_rect(layout);
        let field = Self::lerp_rect(search_rect, volume_rect, layout.control_morph);
        let active = self.surface == Surface::Launcher;
        let mode = self.launcher.mode;
        let leading = match mode {
            Mode::Normal => (Icon::Search, false),
            Mode::Menu => (Icon::ChevronRight, true),
            Mode::Calc => (Icon::Calculator, true),
            Mode::Emoji => (Icon::Smile, true),
            Mode::Clipboard => (Icon::Clipboard, true),
        };
        let glyph_rect = Rect::new(
            field.x + 10.0,
            field.y + (field.h - 28.0) / 2.0,
            28.0,
            28.0,
        );
        let glyph = Some((leading.0, glyph_rect, leading.1));
        let text_x = glyph_rect.right() + 8.0;
        let text_right = field.right() - 14.0;
        let calc = if mode == Mode::Calc {
            let text = if !self.launcher.calc_value.is_empty() {
                format!("= {}", self.launcher.calc_value)
            } else if !self.launcher.query.trim().is_empty() {
                "= ?".to_string()
            } else {
                String::new()
            };
            if text.is_empty() {
                None
            } else {
                let tw = self.fonts.measure(&text, SEARCH_TEXT_PX, true);
                let calc_lh = self.fonts.line_height(SEARCH_TEXT_PX, true);
                Some((
                    text,
                    Rect::new(
                        text_right - tw,
                        field.y + (field.h - calc_lh) / 2.0,
                        tw,
                        calc_lh,
                    ),
                    self.launcher.calc_valid && !self.launcher.calc_value.is_empty(),
                ))
            }
        } else {
            None
        };
        let emoji_name = if mode == Mode::Emoji {
            self.launcher.selected_entry().map(|entry| {
                let max_w = (field.w * 0.42).max(60.0);
                let clipped = self.fonts.ellipsize(&entry.name, max_w, 13.0, false);
                let nw = self.fonts.measure(&clipped, 13.0, false);
                let nlh = self.fonts.line_height(13.0, false);
                (
                    clipped,
                    Rect::new(
                        text_right - nw,
                        field.y + (field.h - nlh) / 2.0,
                        nw,
                        nlh,
                    ),
                )
            })
        } else {
            None
        };
        let query = self.launcher.query.clone();
        let mut cursor = self.launcher.cursor.min(query.len());
        while cursor > 0 && !query.is_char_boundary(cursor) {
            cursor -= 1;
        }
        let selection_range = self.launcher.selection();
        let calc_w = calc.as_ref().map(|(_, r, _)| r.w).unwrap_or(0.0);
        let emoji_w = emoji_name.as_ref().map(|(_, r)| r.w).unwrap_or(0.0);
        let trailing_w = if calc.is_some() {
            calc_w + 10.0
        } else if emoji_name.is_some() {
            emoji_w + 12.0
        } else {
            0.0
        };
        let line_h = self.fonts.line_height(SEARCH_TEXT_PX, true);
        let query_top = field.y + (field.h - line_h) / 2.0;
        let query_left = text_x;
        let query_right = text_right - trailing_w;
        let avail_w = (query_right - query_left).max(1.0);
        let full_w = self.fonts.measure(&query, SEARCH_TEXT_PX, true);
        let caret_offset = self.fonts.measure(&query[..cursor], SEARCH_TEXT_PX, true);
        let usable = (avail_w - 4.0).max(1.0);
        let scroll = if full_w <= usable {
            0.0
        } else {
            (caret_offset - usable).clamp(0.0, (full_w - usable).max(0.0))
        };
        let query_origin_x = query_left - scroll;
        let query_clip = Rect::new(
            query_left,
            field.y + 3.0,
            avail_w,
            field.h - 6.0,
        );
        let show_caret = self.surface == Surface::Launcher
            && self.launcher.splash.is_none()
            && self.caret_visible
            && selection_range.is_none();
        let caret = show_caret.then(|| {
            Rect::new(
                query_origin_x + caret_offset,
                query_top + 2.0,
                2.0,
                (line_h - 4.0).max(4.0),
            )
        });
        let list_y = y + search_h + SEARCH_LIST_GAP;
        let list_h = if self.launcher.show_list() {
            self.launcher_list_height()
        } else {
            0.0
        };
        let list = Rect::new(x + INSET, list_y, w - 2.0 * INSET, list_h);
        let content_changed = self.surface == Surface::Launcher
            && self.last_mode.is_some()
            && (self.last_mode != Some(mode)
                || self.last_results_rev != self.launcher.results_rev)
            && (!self.last_rows.is_empty() || !self.last_emoji.is_empty())
            && list_h > 0.0;
        let scroll_step = self.launcher_scroll_step();
        if self.surface == Surface::Launcher && shown && self.launcher.show_list() {
            let target_scroll = self.launcher.scroll * scroll_step;
            if content_changed || self.last_mode.is_none() {
                self.anims.launcher_scroll.jump(target_scroll);
            } else {
                self.anims
                    .launcher_scroll
                    .set(target_scroll, self.motion(1.0), now);
            }
        }
        let scroll = self.anims.launcher_scroll.value(now) / scroll_step;
        let mut rows = Vec::new();
        let mut emoji_grid = Vec::new();
        if shown && self.launcher.show_list() {
            let results = &self.launcher.results;
            if mode == Mode::Emoji {
                let emoji_cols = self.emoji_columns();
                let grid_w = emoji_cols as f32 * EMOJI_CELL
                    + (emoji_cols.saturating_sub(1)) as f32 * EMOJI_GAP;
                let grid_x = list.x + (list.w - grid_w) / 2.0;
                for (i, entry) in results.iter().enumerate() {
                    let row = (i / emoji_cols) as f32 - scroll;
                    let col = (i % emoji_cols) as f32;
                    let cy = list_y + 2.0 + row * (ITEM_HEIGHT + ITEM_SPACING);
                    if cy + EMOJI_CELL < list_y - 1.0 || cy > list_y + list_h + 1.0 {
                        continue;
                    }
                    let rect = Rect::new(
                        grid_x + col * EMOJI_STEP,
                        cy,
                        EMOJI_CELL,
                        EMOJI_CELL,
                    );
                    let visible =
                        rect.y >= list_y - 1.0 && rect.bottom() <= list_y + list_h + 1.0;
                    if active && visible {
                        layout.hits.push(Hit {
                            rect,
                            action: Action::LauncherRow(i),
                        });
                    }
                    let emoji = match &entry.glyph {
                        EntryIcon::Emoji(emoji) => emoji.clone(),
                        EntryIcon::Svg(_) => String::new(),
                    };
                    let local = emoji_grid.len();
                    emoji_grid.push(EmojiCellLayout {
                        rect,
                        key: emoji.clone(),
                        emoji,
                        selected: self.launcher.selected == i,
                        alpha: stagger_alpha(reveal, local, 0.02),
                        slide_y: 0.0,
                    });
                }
            } else {
                for (i, entry) in results.iter().enumerate() {
                    let ry = list_y + (i as f32 - scroll) * (ITEM_HEIGHT + ITEM_SPACING);
                    if ry + ITEM_HEIGHT < list_y - 1.0 || ry > list_y + list_h + 1.0 {
                        continue;
                    }
                    let rect = Rect::new(list.x, ry, list.w, ITEM_HEIGHT);
                    let image = entry.kind == EntryKind::ClipboardImage;
                    let is_clipboard = matches!(
                        entry.kind,
                        EntryKind::Clipboard | EntryKind::ClipboardImage
                    );
                    let icon = match entry.kind {
                        EntryKind::App => entry
                            .app_index
                            .and_then(|idx| self.launcher.apps.get(idx))
                            .map(|app| app.icon.clone())
                            .filter(|s| !s.is_empty()),
                        EntryKind::ClipboardImage => Some(entry.value.clone()),
                        _ => None,
                    };
                    let confirming = self
                        .launcher
                        .pending_action
                        .map(|kind| kind == entry.kind)
                        .unwrap_or(false);
                    let generic = if confirming {
                        "Press Enter again to confirm".to_string()
                    } else {
                        entry.generic.clone()
                    };
                    let visible =
                        rect.y >= list_y - 1.0 && rect.bottom() <= list_y + list_h + 1.0;
                    // Clipboard images get a larger preview (56x40) than the
                    // standard 28 px row icon.
                    let icon_rect = if image {
                        Rect::new(
                            rect.x + 12.0,
                            rect.y + (rect.h - 40.0) / 2.0,
                            56.0,
                            40.0,
                        )
                    } else {
                        Rect::new(
                            rect.x + 12.0,
                            rect.y + (rect.h - 28.0) / 2.0,
                            28.0,
                            28.0,
                        )
                    };
                    let delete = is_clipboard.then(|| {
                        Rect::new(
                            rect.right() - 36.0,
                            rect.y + (rect.h - 28.0) / 2.0,
                            28.0,
                            28.0,
                        )
                    });
                    if active && visible {
                        layout.hits.push(Hit {
                            rect,
                            action: Action::LauncherRow(i),
                        });
                        if let Some(del) = delete {
                            layout.hits.push(Hit {
                                rect: del,
                                action: Action::LauncherDelete(i),
                            });
                        }
                    }
                    rows.push(RowLayout {
                        rect,
                        icon_rect,
                        name: entry.name.clone(),
                        generic,
                        glyph: entry.glyph.clone(),
                        icon,
                        image,
                        selected: self.launcher.selected == i,
                        confirming,
                        delete,
                        delete_hover: self.hover_action == Some(Action::LauncherDelete(i)),
                        alpha: stagger_alpha(reveal, i, 0.06),
                        slide_y: 0.0,
                    });
                }
            }
        }
        // Resolve any app icons that were not preloaded at startup (e.g. a
        // newly installed app) off the UI thread.
        let mut missing_icons = Vec::new();
        for row in &rows {
            if row.image {
                continue;
            }
            if let Some(icon) = &row.icon {
                if !self.images.is_known(icon, 28) {
                    missing_icons.push(icon.clone());
                }
            }
        }
        for icon in missing_icons {
            self.request_icon(&icon);
        }
        // View switches slide the whole content block linearly (outgoing
        // upward, incoming from below) with no opacity fade. Filter changes
        // keep the same list in place and slide surviving rows/cells from
        // their old positions to their new slots, also linearly and opaque.
        let view_change = self.last_mode.is_some_and(|m| m != mode);
        if content_changed {
            self.outgoing_rows = std::mem::take(&mut self.last_rows);
            self.outgoing_emoji = std::mem::take(&mut self.last_emoji);
            self.row_transition_at = Some(now);
            self.content_slide = view_change;
        }
        self.last_mode = Some(mode);
        self.last_results_rev = self.launcher.results_rev;
        let mut outgoing_rows = Vec::new();
        let mut outgoing_emoji = Vec::new();
        let mut content_offset = 0.0;
        let transition = self
            .row_transition_at
            .map(|at| (now.duration_since(at).as_secs_f32() / 0.20).clamp(0.0, 1.0))
            .unwrap_or(1.0);
        if transition >= 0.999 {
            self.outgoing_rows.clear();
            self.outgoing_emoji.clear();
            self.content_slide = false;
            self.row_transition_at = None;
        } else if self.content_slide {
            let old_bottom = self
                .outgoing_rows
                .iter()
                .map(|r| r.rect.y + r.rect.h)
                .chain(self.outgoing_emoji.iter().map(|c| c.rect.y + c.rect.h))
                .fold(list_y, f32::max);
            let travel = (old_bottom - list_y).max(list_h).max(1.0);
            let out_offset = -transition * travel;
            content_offset = (1.0 - transition) * travel;
            for mut old in self.outgoing_rows.clone() {
                old.slide_y += out_offset;
                outgoing_rows.push(old);
            }
            for mut old in self.outgoing_emoji.clone() {
                old.slide_y += out_offset;
                outgoing_emoji.push(old);
            }
            for row in rows.iter_mut() {
                row.slide_y = content_offset;
            }
            for cell in emoji_grid.iter_mut() {
                cell.slide_y = content_offset;
            }
        } else {
            // Rows/cells that survived move from their old visual position.
            // New rows follow the next surviving row when one exists (so
            // filtering appends them below the moving group), otherwise the
            // previous one, keeping the group moving together.
            let remaining = 1.0 - transition;
            let mut offsets: Vec<Option<f32>> = rows
                .iter()
                .map(|row| {
                    self.outgoing_rows
                        .iter()
                        .find(|o| o.name == row.name && o.generic == row.generic)
                        .map(|o| o.rect.y + o.slide_y - row.rect.y)
                })
                .collect();
            let mut next = Vec::with_capacity(offsets.len());
            let mut upcoming = None;
            for offset in offsets.iter().rev() {
                if offset.is_some() {
                    upcoming = *offset;
                }
                next.push(upcoming);
            }
            next.reverse();
            let mut previous = None;
            for (i, offset) in offsets.iter_mut().enumerate() {
                if offset.is_some() {
                    previous = *offset;
                } else {
                    *offset = next[i].or(previous);
                }
                if let Some(dy) = *offset {
                    rows[i].slide_y = dy * remaining;
                }
            }
            let mut cells_offsets: Vec<Option<f32>> = emoji_grid
                .iter()
                .map(|cell| {
                    self.outgoing_emoji
                        .iter()
                        .find(|o| o.key == cell.key)
                        .map(|o| o.rect.y + o.slide_y - cell.rect.y)
                })
                .collect();
            let mut next = Vec::with_capacity(cells_offsets.len());
            let mut upcoming = None;
            for offset in cells_offsets.iter().rev() {
                if offset.is_some() {
                    upcoming = *offset;
                }
                next.push(upcoming);
            }
            next.reverse();
            let mut previous = None;
            for (i, offset) in cells_offsets.iter_mut().enumerate() {
                if offset.is_some() {
                    previous = *offset;
                } else {
                    *offset = next[i].or(previous);
                }
                if let Some(dy) = *offset {
                    emoji_grid[i].slide_y = dy * remaining;
                }
            }
        }
        // Remember the currently visible state (including any in-flight
        // slide offset) so the next filter change can continue from it.
        self.last_rows = rows.clone();
        self.last_emoji = emoji_grid.clone();
        // Glide the selected-row / selected-emoji highlight between targets.
        // Keep the highlight inside the visible list area so it never gets
        // clipped while content scrolls or reflows. When the selected row is
        // just outside the viewport during a scroll, clamping pins the
        // highlight to the top/bottom slot while the list moves underneath it.
        let selected_rect = if active && self.launcher.show_list() {
            rows.iter()
                .find(|r| r.selected)
                .map(|r| {
                    let min_y = list_y;
                    let max_y = (list_y + list_h - r.rect.h).max(min_y);
                    Rect::new(
                        r.rect.x.clamp(list.x, (list.x + list.w - r.rect.w).max(list.x)),
                        r.rect.y.clamp(min_y, max_y),
                        r.rect.w,
                        r.rect.h,
                    )
                })
                .or_else(|| {
                    emoji_grid.iter().find(|c| c.selected).map(|c| {
                        let min_y = list_y + 2.0;
                        let max_y = (list_y + list_h - 2.0 - c.rect.h).max(min_y);
                        Rect::new(
                            c.rect.x.clamp(list.x, (list.x + list.w - c.rect.w).max(list.x)),
                            c.rect.y.clamp(min_y, max_y),
                            c.rect.w,
                            c.rect.h,
                        )
                    })
                })
        } else {
            None
        };
        let mut highlight = None;
        let highlight_radius = match mode {
            Mode::Emoji => 12.0,
            _ => 14.0,
        };
        if let Some(target) = selected_rect {
            if self.launcher_highlight_target != Some(target) {
                let vals = [target.x, target.y, target.w, target.h];
                if self.launcher_highlight_target.is_none() {
                    for (spring, value) in self.launcher_highlight.iter_mut().zip(vals) {
                        spring.jump(value);
                    }
                } else {
                    let scroll_animating = (self.anims.launcher_scroll.value(now)
                        - self.anims.launcher_scroll.target)
                        .abs()
                        > 0.01;
                    for (i, (spring, value)) in
                        self.launcher_highlight.iter_mut().zip(vals).enumerate()
                    {
                        // While the list is scrolling, the selected row itself
                        // already moves with the scroll spring. Pinning the
                        // highlight's vertical position to that row avoids a
                        // second spring lag that would pull it off the row.
                        if i == 1 && scroll_animating {
                            spring.jump(value);
                        } else {
                            spring.set(value, 0.2, now);
                        }
                    }
                }
                self.launcher_highlight_target = Some(target);
            }
            let r = Rect::new(
                self.launcher_highlight[0].value(now),
                self.launcher_highlight[1].value(now),
                self.launcher_highlight[2].value(now).max(0.0),
                self.launcher_highlight[3].value(now).max(0.0),
            );
            highlight = Some(r);
        } else {
            self.launcher_highlight_target = None;
        }
        let scroll_thumb = if active && self.launcher.show_list() {
            let shown = self.launcher_rows();
            let (total_units, max_scroll) = if let Some(cols) = self.launcher_grid_columns() {
                let count = self.launcher.result_count();
                let rows = (count + cols - 1) / cols;
                (rows, rows.saturating_sub(shown) as f32)
            } else {
                let count = self.launcher.result_count();
                (count, count.saturating_sub(shown) as f32)
            };
            if total_units > shown {
                let ratio = shown as f32 / total_units as f32;
                let track_h = list_h;
                let thumb_h = (track_h * ratio).max(24.0);
                let scroll_now = self.anims.launcher_scroll.value(now) / scroll_step;
                let frac = if max_scroll > 0.0 {
                    (scroll_now / max_scroll).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                Some(Rect::new(
                    list.right() - 3.0,
                    list_y + frac * (track_h - thumb_h),
                    3.0,
                    thumb_h,
                ))
            } else {
                None
            }
        } else {
            None
        };
        let clipboard_empty = mode == Mode::Clipboard && self.launcher.results.is_empty();
        let empty_hint = if active
            && self.launcher.show_list()
            && (clipboard_empty || !self.launcher.query.is_empty())
            && self.launcher.results.is_empty()
        {
            let text = if mode == Mode::Emoji {
                "No emoji found".to_string()
            } else if mode == Mode::Clipboard {
                if self.launcher.query.trim().is_empty() {
                    "Clipboard is empty".to_string()
                } else {
                    "No clipboard matches".to_string()
                }
            } else if self.launcher.builtin_mode() {
                "No match. Try calc, emoji, clipboard, shutdown or reboot".to_string()
            } else {
                "Press Enter to search the web".to_string()
            };
            Some((text, Rect::new(x, list_y, w, 28.0)))
        } else {
            None
        };
        let splash = self.launcher.splash.as_ref().map(|s| {
            let h = layout.height_anim.max(1.0);
            let size = (h * 0.42).round().clamp(64.0, 160.0);
            let progress = (s.started.elapsed().as_secs_f32() / 0.24).clamp(0.0, 1.0);
            let ease = m3_standard(progress);
            let target = (
                layout.pill.x + layout.bar.w / 2.0,
                layout.pill.y + layout.height_anim / 2.0,
            );
            let x = s.origin.0 + (target.0 - s.origin.0) * ease - size * ease / 2.0;
            let y = s.origin.1 + (target.1 - s.origin.1) * ease - size * ease / 2.0;
            (
                Rect::new(x, y, size * ease, size * ease),
                s.glyph,
                if s.icon.is_empty() { None } else { Some(s.icon.clone()) },
            )
        });
        if active {
            layout.hits.push(Hit {
                rect: Rect::new(field.x, field.y, field.w, field.h),
                action: Action::LauncherInput,
            });
        }
        layout.launcher = Some(LauncherLayout {
            search_rect: field,
            query_origin_x,
            query_top,
            query_clip,
            selection_range,
            caret,
            placeholder: mode.placeholder().to_string(),
            query,
            glyph,
            calc,
            emoji_name,
            list_rect: list,
            rows,
            outgoing_rows,
            outgoing_emoji,
            content_offset,
            highlight,
            highlight_radius,
            emoji_grid,
            scroll_thumb,
            empty_hint,
            splash,
            reveal,
        });
    }

    fn layout_tray_menu(&mut self, layout: &mut Layout, now: Instant) {
        let visible = self.surface == Surface::Tray || self.closing == Some(Surface::Tray);
        if !visible {
            return;
        }
        if self.tray_menu.is_empty() {
            return;
        }
        let reveal = self.anims.tray_reveal.value(now).clamp(0.0, 1.0);
        let active = self.surface == Surface::Tray;
        let x = layout.pill.x + INSET;
        let w = layout.bar.w - 2.0 * INSET;
        let start_y = layout.pill.y + self.bar_height() + TRAY_MENU_GAP;
        let mut y = start_y + TRAY_MENU_PAD;
        let mut rows = Vec::new();
        let mut last_bottom = start_y;
        for (i, entry) in self.tray_menu.iter().enumerate() {
            let h = if entry.separator { 9.0 } else { TRAY_ITEM_HEIGHT };
            let rect = Rect::new(x, y, w, h);
            if active && !entry.separator && entry.enabled {
                layout.hits.push(Hit {
                    rect,
                    action: Action::TrayMenuRow(i),
                });
            }
            rows.push(MenuRowLayout {
                rect,
                label: entry.label.clone(),
                enabled: entry.enabled,
                separator: entry.separator,
                checkable: entry.checkable,
                radio: entry.radio,
                checked: entry.checked,
                partial: entry.partial,
                submenu: entry.submenu,
                depth: entry.depth,
                icon: if entry.icon.is_empty() {
                    None
                } else {
                    Some(entry.icon.clone())
                },
                hovered: self.menu_hover_row == Some(i),
                alpha: stagger_alpha(reveal, i, 0.08),
            });
            last_bottom = y + h;
            y += h + TRAY_MENU_ROW_GAP;
        }
        let card_h = (last_bottom + TRAY_MENU_PAD - start_y)
            .max(0.0)
            .min(self.tray_menu_max_height());
        layout.tray_menu = Some(TrayMenuLayout {
            rect: Rect::new(x, start_y, w, card_h),
            rows,
        });
    }

    fn layout_osd(&mut self, layout: &mut Layout, now: Instant) {
        let Some((text, _, _)) = &self.osd else {
            return;
        };
        let reveal = self.anims.osd.value(now);
        if reveal <= 0.001 {
            return;
        }
        let tw = self.fonts.measure(text, OSD_PX, true);
        let lh = self.fonts.line_height(OSD_PX, true);
        let bw = tw + 48.0;
        let bh = lh + 32.0;
        let cx = layout.width / 2.0;
        // The layer surface is only as tall as the configured window; anchor
        // the snackbar near the bottom of that surface so it stays visible.
        let cy = (self.cfg.general.window_height as f32 - 12.0 - bh / 2.0)
            .max(bh / 2.0 + 4.0);
        layout.osd = Some((
            Rect::new(cx - bw / 2.0, cy - bh / 2.0, bw, bh),
            text.clone(),
            reveal,
        ));
    }

    // ------------------------------------------------------------------
    // Input

    pub fn pointer_enter(&mut self, x: f32, y: f32) {
        if std::env::var_os("HALO_DEBUG").is_some() {
            eprintln!("halo: pointer enter {x:.1},{y:.1}");
        }
        self.pointer = (x, y);
        self.hovered = true;
        self.preview = false;
        self.menu_close_at = None;
        self.dirty = true;
    }

    pub fn pointer_leave(&mut self, now: Instant) {
        if std::env::var_os("HALO_DEBUG").is_some() {
            eprintln!("halo: pointer leave");
        }
        self.clear_hover(now);
    }

    fn pointer_in_pill(&self, now: Instant) -> bool {
        // Follow the exact fractional pill geometry with a 1px tolerance so a
        // cursor resting on the edge cannot flicker hover on and off while the
        // pill is still animating to its target size.
        let w = self.anims.width.value(now).max(1.0);
        let h = self.anims.height.value(now).max(1.0);
        let x = (self.cfg.general.window_width as f32 - w) / 2.0;
        let y = self.top_margin();
        let (px, py) = self.pointer;
        px >= x - 1.0 && px <= x + w + 1.0 && py >= y - 1.0 && py <= y + h + 1.0
    }

    fn clear_hover(&mut self, now: Instant) {
        self.hovered = false;
        self.hover_action = None;
        self.menu_hover_row = None;
        self.tray_menu_hovered = false;
        self.wallpaper_hover_side = None;
        if self.surface == Surface::Tray {
            self.menu_close_at = Some(now + Duration::from_millis(120));
        }
        self.dirty = true;
    }

    pub fn pointer_motion(&mut self, x: f32, y: f32, now: Instant) {
        self.pointer = (x, y);
        let layout = self.layout(now);
        let action = layout.hit(x, y);
        self.hover_action = action;
        if self.surface == Surface::Wallpaper {
            // Side hover zones are fixed relative to the centered card, not to
            // the cards sliding underneath the cursor. Entering a side zone
            // previews one adjacent wallpaper; staying in the zone does not
            // keep advancing as the carousel settles.
            let side = layout.wallpaper.as_ref().and_then(|wallpaper| {
                if !wallpaper.viewport.contains(x, y) {
                    return None;
                }
                let focus = wallpaper.highlight;
                if x < focus.x {
                    Some(-1)
                } else if x > focus.right() {
                    Some(1)
                } else {
                    Some(0)
                }
            });
            match side {
                Some(dir) if dir != 0 => {
                    if self.wallpaper_hover_side != Some(dir) {
                        self.wallpaper_hover_side = Some(dir);
                        if self.wallpapers.len() > 1 {
                            self.wallpaper_move(dir, now);
                        }
                    }
                }
                Some(_) | None => self.wallpaper_hover_side = None,
            }
        }
        match self.drag {
            Drag::Volume => {
                if let Some(vol) = &layout.volume {
                    let frac = ((x - vol.track.x) / vol.track.w).clamp(0.0, 1.0);
                    self.drag_value = frac;
                    self.volume_apply_local(frac, now);
                }
            }
            Drag::Seek => {
                if let Some(media) = &layout.media {
                    let frac = ((x - media.track.x) / media.track.w).clamp(0.0, 1.0);
                    self.drag_value = frac;
                }
            }
            Drag::TextSelect => {
                if let Some(l) = &layout.launcher {
                    let pos = self.launcher_index_at(x, l);
                    self.launcher.drag_cursor(pos);
                }
            }
            Drag::None => {}
        }
        if self.surface == Surface::Tray {
            self.menu_hover_row = match action {
                Some(Action::TrayMenuRow(i)) => Some(i),
                _ => None,
            };
            if let Some(menu) = &layout.tray_menu {
                self.tray_menu_hovered = menu.rect.contains(x, y);
            }
        }
        self.dirty = true;
    }

    pub fn pointer_button(&mut self, x: f32, y: f32, button: u32, now: Instant) {
        self.pointer = (x, y);
        let layout = self.layout(now);
        let action = layout.hit(x, y);
        if button == 0x110 {
            // BTN_LEFT
            match action {
                Some(Action::Bar) => {}
                Some(Action::LauncherInput) => {
                    if let Some(l) = &layout.launcher {
                        let pos = self.launcher_index_at(x, l);
                        let extend = self.modifiers.shift;
                        self.launcher.click_cursor(pos, extend);
                        self.drag = Drag::TextSelect;
                        self.reset_caret(now);
                    }
                }
                Some(Action::Workspace(id)) => {
                    hyprland::focus_workspace(id);
                }
                Some(Action::TrayIcon(i)) => {
                    if let Some(item) = self.tray_items.get(i).cloned() {
                        let ax = self.pointer.0 as i32;
                        let ay = self.pointer.1 as i32;
                        tray::activate(&item, ax, ay);
                    }
                }
                Some(Action::Thumb) => {
                    if self.media().active {
                        self.open_surface(Surface::Media);
                    }
                }
                Some(Action::NotificationClose(id)) => {
                    if let Some(n) = self.notif.clone() {
                        n.dismiss(id);
                    }
                }
                Some(Action::NotificationAttachment(id)) => {
                    if let Some(n) = self.notifications.iter().find(|n| n.id == id) {
                        let target = n.open_target.clone().or_else(|| match &n.attachment {
                            Some(ImageRef::Path(path)) => Some(path.clone()),
                            _ => None,
                        });
                        if let Some(target) = target.filter(|t| !t.is_empty() && !t.starts_with('-')) {
                            let mut cmd = std::process::Command::new("xdg-open");
                            cmd.arg(target);
                            let _ = crate::spawn_detached(&mut cmd);
                        }
                    }
                }
                Some(Action::NotificationBody(id)) => {
                    // Clicking the compact hover/preview card expands it into
                    // the full notification centre.
                    if self.notif_compact()
                        && self.notifications.iter().any(|n| n.id == id)
                    {
                        self.open_surface(Surface::Notifications);
                    }
                }
                Some(Action::VolumeMute) => {
                    self.volume_toggle_mute_local(now);
                }
                Some(Action::VolumeTrack) => {
                    if let Some(vol) = &layout.volume {
                        self.drag = Drag::Volume;
                        let frac = ((x - vol.track.x) / vol.track.w).clamp(0.0, 1.0);
                        self.drag_value = frac;
                        self.volume_apply_local(frac, now);
                    }
                }
                Some(Action::MediaPrevious) => self.media_previous(),
                Some(Action::MediaPlay) => self.media_toggle(now),
                Some(Action::MediaNext) => self.media_next(),
                Some(Action::MediaClose) => self.close_surface(now),
                Some(Action::WallpaperClose) => self.close_surface(now),
                Some(Action::WallpaperCard(_)) => {
                    if let Some(wallpaper) = &layout.wallpaper {
                        if wallpaper.highlight.contains(x, y) {
                            self.wallpaper_activate(now);
                        } else {
                            let dir = if x < wallpaper.highlight.x { -1 } else { 1 };
                            self.wallpaper_hover_side = Some(dir);
                            self.wallpaper_move(dir, now);
                        }
                    }
                }
                Some(Action::MediaSeek) => {
                    if let Some(media) = &layout.media {
                        self.drag = Drag::Seek;
                        let frac = ((x - media.track.x) / media.track.w).clamp(0.0, 1.0);
                        self.drag_value = frac;
                    }
                }
                Some(Action::LauncherRow(i)) => {
                    if self.launcher.selected != i {
                        self.launcher.pending_action = None;
                        self.launcher.selected = i;
                    }
                    self.launcher_activate(now);
                }
                Some(Action::LauncherDelete(i)) => {
                    if self.launcher.delete_clipboard_result(i) {
                        self.reset_caret(now);
                    }
                }
                Some(Action::TrayMenuRow(i)) => {
                    if let Some(entry) = self.tray_menu.get(i) {
                        let id = entry.id;
                        let service = self.tray_menu_service.clone();
                        let path = self.tray_menu_path.clone();
                        if !service.is_empty() {
                            tray::menu_event(&service, &path, id);
                        }
                    }
                    self.close_surface(now);
                }
                None => {
                    if self.surface != Surface::None {
                        // Clicking inside the pill body but outside controls does
                        // nothing; clicking outside is impossible because the input
                        // region is clipped to the pill.
                    }
                }
            }
            if action == Some(Action::Bar) {
                if self.surface == Surface::None {
                    self.open_surface(Surface::Notifications);
                } else {
                    self.close_surface(now);
                }
            }
        } else if button == 0x111 {
            // BTN_RIGHT
            match action {
                Some(Action::TrayIcon(i)) => self.toggle_tray_menu(i, now),
                // Right click never closes the island; surfaces close through
                // their close controls, Escape, or another explicit action.
                _ => {}
            }
        }
        self.dirty = true;
    }

    pub fn pointer_release(&mut self, now: Instant) {
        match self.drag {
            Drag::Volume => {
                self.drag = Drag::None;
                let from = self.drag_value.clamp(0.0, 1.0);
                let target = if self.volume.muted {
                    0.0
                } else {
                    self.volume.volume
                };
                // The slider followed the pointer directly while dragging;
                // continue from there instead of the pre-drag tween value.
                self.anims.volume.jump(from);
                if (target - from).abs() > 0.001 {
                    self.anims.volume.set(target, self.motion(120.0), now);
                }
            }
            Drag::Seek => {
                let mv = self.media();
                let frac = self.drag_value.clamp(0.0, 1.0);
                let target = frac as f64 * mv.length;
                if mv.mpd {
                    self.mpd.position = target;
                    self.seek_hold = Some(SeekHold {
                        mpd: true,
                        target,
                        issued: now,
                        until: now + Duration::from_millis(1500),
                    });
                    media::mpd_seek(frac as f64, mv.length);
                } else {
                    self.mpris.position = target;
                    self.seek_hold = Some(SeekHold {
                        mpd: false,
                        target,
                        issued: now,
                        until: now + Duration::from_millis(1500),
                    });
                    media::mpris_seek(
                        &self.mpris.bus_name,
                        &self.mpris.track_id,
                        frac as f64,
                        mv.length,
                    );
                }
                self.drag = Drag::None;
                self.anims.media_progress.jump(frac);
            }
            Drag::TextSelect => {
                self.drag = Drag::None;
                self.launcher.finish_selection();
            }
            Drag::None => {}
        }
        self.dirty = true;
    }

    pub fn pointer_axis(&mut self, x: f32, y: f32, delta: f32, now: Instant) {
        let layout = self.layout(now);
        if self.surface == Surface::Wallpaper {
            let dir = if delta > 0.0 { -1 } else { 1 };
            self.wallpaper_move(dir, now);
            self.dirty = true;
            return;
        }
        match layout.hit(x, y) {
            Some(Action::Thumb) | Some(Action::MediaSeek) if self.media().active => {
                let mv = self.media();
                // MPD exposes a writable volume; MPRIS players generally keep
                // that under their own audio stack, so only MPD is adjusted.
                if mv.mpd {
                    let step = if delta > 0.0 { 5 } else { -5 };
                    let next = (self.mpd.volume + step).clamp(0, 100);
                    self.mpd.volume = next;
                    media::mpd_set_volume(next);
                    self.show_osd(format!("{next:>3}%"), now);
                }
            }
            Some(Action::VolumeTrack) => {
                let step = if delta > 0.0 { 0.05 } else { -0.05 };
                let current = if self.volume.muted {
                    0.0
                } else {
                    self.anims.volume.value(now)
                };
                let next = (current + step).clamp(0.0, 1.0);
                self.volume_apply_local(next, now);
            }
            Some(Action::LauncherRow(_)) | Some(Action::LauncherInput) => {
                let rows = if delta > 0.0 { -1.0 } else { 1.0 };
                if let Some(cols) = self.launcher_grid_columns() {
                    let visible = self.launcher_rows();
                    self.launcher.scroll_grid_rows(rows, cols, visible);
                } else {
                    let visible = self.launcher_visible_rows();
                    self.launcher.scroll_rows(rows, visible);
                }
            }
            _ => {
                if self.surface == Surface::Notifications && !self.notif_compact() {
                    self.notif_scroll = (self.notif_scroll
                        - if delta > 0.0 { 40.0 } else { -40.0 })
                        .clamp(0.0, (self.full_list_height() - PINNED_LIST_HEIGHT).max(0.0));
                }
            }
        }
        self.dirty = true;
    }

    pub fn set_modifiers(&mut self, modifiers: Modifiers) {
        self.modifiers = modifiers;
    }

    fn reset_caret(&mut self, now: Instant) {
        self.caret_visible = true;
        self.caret_next = now + Duration::from_millis(530);
    }

    fn launcher_index_at(&mut self, x: f32, l: &LauncherLayout) -> usize {
        let query = l.query.clone();
        let rel = x - l.query_origin_x;
        let mut best = 0usize;
        let mut best_dist = f32::MAX;
        for (idx, _) in query
            .char_indices()
            .chain(std::iter::once((query.len(), '\0')))
        {
            let w = self.fonts.measure(&query[..idx], SEARCH_TEXT_PX, true);
            let d = (w - rel).abs();
            if d < best_dist {
                best_dist = d;
                best = idx;
            }
        }
        best
    }

    fn request_clipboard_paste(&self) {
        use std::io::Read;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            const MAX_PASTE_BYTES: usize = 1024 * 1024;
            let Ok(mut child) = std::process::Command::new("wl-paste")
                .arg("--no-newline")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
            else {
                return;
            };
            let mut data = Vec::new();
            let ok = child
                .stdout
                .take()
                .map(|out| {
                    out.take(MAX_PASTE_BYTES as u64 + 1)
                        .read_to_end(&mut data)
                        .is_ok()
                })
                .unwrap_or(false);
            if !ok || data.len() > MAX_PASTE_BYTES {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            if child.wait().map(|s| s.success()).unwrap_or(false) {
                let mut text = String::from_utf8_lossy(&data).into_owned();
                text.retain(|c| !c.is_control());
                if !text.is_empty() {
                    let _ = tx.send(AppEvent::Paste(text));
                }
            }
        });
    }

    pub fn key_press(&mut self, keysym: Keysym, utf8: Option<&str>, now: Instant) {
        if keysym == Keysym::Escape {
            if self.surface != Surface::None {
                self.close_surface(now);
            }
            return;
        }
        if self.surface == Surface::Wallpaper {
            match keysym {
                Keysym::Left | Keysym::Up => self.wallpaper_move(-1, now),
                Keysym::Right | Keysym::Down => self.wallpaper_move(1, now),
                Keysym::Return | Keysym::KP_Enter => self.wallpaper_activate(now),
                _ => {}
            }
            return;
        }
        if self.surface != Surface::Launcher {
            return;
        }
        let ctrl = self.modifiers.ctrl;
        let shift = self.modifiers.shift;
        let alt = self.modifiers.alt || self.modifiers.logo;
        let emoji_mode = self.launcher.mode == Mode::Emoji;
        let clipboard_mode = self.launcher.mode == Mode::Clipboard;
        match keysym {
            Keysym::Delete if shift && clipboard_mode => {
                if self.launcher.delete_clipboard_result(self.launcher.selected) {
                    self.reset_caret(now);
                }
            }
            Keysym::BackSpace if ctrl => self.launcher.word_backspace(),
            Keysym::BackSpace => {
                if self.launcher.mode != Mode::Normal
                    && self.launcher.cursor == 0
                    && self.launcher.selection().is_none()
                {
                    self.launcher.leave_mode();
                } else {
                    self.launcher.backspace();
                }
            }
            Keysym::Delete if ctrl => self.launcher.word_delete(),
            Keysym::Delete => self.launcher.delete_forward(),
            Keysym::Left if ctrl => self.launcher.move_word(-1, shift),
            Keysym::Right if ctrl => self.launcher.move_word(1, shift),
            // In the emoji picker plain arrow keys navigate the grid; Ctrl+
            // arrows still move the text cursor through the search query.
            Keysym::Left if emoji_mode => self.emoji_move(-1, 0, now),
            Keysym::Right if emoji_mode => self.emoji_move(1, 0, now),
            Keysym::Left => self.launcher.move_cursor(-1, shift),
            Keysym::Right => self.launcher.move_cursor(1, shift),
            Keysym::Home => self.launcher.move_home(shift),
            Keysym::End => self.launcher.move_end(shift),
            Keysym::Up if emoji_mode => self.emoji_move(0, -1, now),
            Keysym::Down if emoji_mode => self.emoji_move(0, 1, now),
            Keysym::Up if !self.launcher_scroll_busy(now) => {
                self.launcher.move_selection(-1, self.launcher_visible_rows())
            }
            Keysym::Down if !self.launcher_scroll_busy(now) => {
                self.launcher.move_selection(1, self.launcher_visible_rows())
            }
            Keysym::Up | Keysym::Down => {}
            Keysym::Return | Keysym::KP_Enter => self.launcher_activate(now),
            Keysym::Tab => {
                if let Some(entry) = self.launcher.selected_entry().cloned() {
                    if entry.enter.is_some() {
                        self.launcher.activate_entry(&entry, &self.cfg);
                    }
                }
            }
            Keysym::a | Keysym::A if ctrl => self.launcher.select_all(),
            Keysym::c | Keysym::C if ctrl => {
                if let Some(text) = self.launcher.selected_text() {
                    crate::launcher::copy_text(&text);
                }
            }
            Keysym::x | Keysym::X if ctrl => {
                if let Some(text) = self.launcher.selected_text() {
                    crate::launcher::copy_text(&text);
                    self.launcher.delete_selection();
                }
            }
            Keysym::v | Keysym::V if ctrl => self.request_clipboard_paste(),
            Keysym::u | Keysym::U if ctrl => self.launcher.delete_to_start(),
            Keysym::k | Keysym::K if ctrl => self.launcher.delete_to_end(),
            _ => {
                if !ctrl && !alt {
                    if let Some(text) = utf8 {
                        if !text.is_empty() && !text.chars().any(|c| c.is_control()) {
                            self.launcher.insert_text(text);
                        }
                    }
                }
            }
        }
        self.reset_caret(now);
        self.dirty = true;
    }

    fn emoji_move(&mut self, dx: i32, dy: i32, now: Instant) {
        let Some(cols) = self.launcher_grid_columns() else {
            return;
        };
        if dy != 0 && self.launcher_scroll_busy(now) {
            return;
        }
        let visible = self.launcher_rows();
        self.launcher.move_grid(dx, dy, cols, visible);
    }

    fn wallpaper_move(&mut self, delta: i32, now: Instant) {
        let count = self.wallpapers.len();
        if count == 0 {
            return;
        }
        let next = wrapped_index(self.wallpaper_selected, delta, count);
        if next == self.wallpaper_selected {
            return;
        }
        self.wallpaper_selected = next;
        self.schedule_wallpaper_preview(now);
        self.dirty = true;
    }

    fn wallpaper_activate(&mut self, now: Instant) {
        let entry = self.wallpapers.get(self.wallpaper_selected).cloned();
        self.wallpaper_pending = None;
        if let Some(entry) = entry {
            let path = entry.path.to_string_lossy().into_owned();
            if self.wallpaper_previewed.as_deref() != Some(path.as_str()) {
                self.wallpaper_previewed = Some(path);
                crate::wallpaper::apply(&entry.path);
            }
        }
        self.close_surface(now);
        self.dirty = true;
    }

    /// True while the launcher's scroll spring is still catching up with the
    /// target row. Repeated arrow navigation waits for the current row to
    /// finish settling instead of stacking up a backlog of unseen rows.
    fn launcher_scroll_busy(&self, now: Instant) -> bool {
        let step = self.launcher_scroll_step();
        let animated = self.anims.launcher_scroll.value(now) / step;
        (self.launcher.scroll - animated).abs() > 0.02
    }

    fn launcher_activate(&mut self, now: Instant) {
        if self.launcher.mode == Mode::Calc {
            self.launcher.activate_selected(&self.cfg);
            self.close_surface(now);
            return;
        }
        let Some(entry) = self.launcher.selected_entry().cloned() else {
            self.launcher.activate_selected(&self.cfg);
            self.close_surface(now);
            return;
        };
        let before_pending = self.launcher.pending_action;
        let mut origin = None;
        let layout = self.layout(now);
        if let Some(launcher) = &layout.launcher {
            if let Some(row) = launcher.rows.get(self.launcher.selected) {
                origin = Some((
                    row.rect.x + 12.0 + 14.0,
                    row.rect.y + ITEM_HEIGHT / 2.0,
                ));
            }
        }
        self.launcher.activate_entry(&entry, &self.cfg);
        if let (Some(splash), Some(origin)) = (self.launcher.splash.as_mut(), origin) {
            splash.origin = origin;
        }
        let close = match entry.kind {
            EntryKind::MenuCalc
            | EntryKind::MenuEmoji
            | EntryKind::MenuClipboard
            | EntryKind::App => false,
            EntryKind::Calc
            | EntryKind::Emoji
            | EntryKind::Clipboard
            | EntryKind::ClipboardImage => true,
            // First activation only arms confirmation (keep the launcher open);
            // the second performs the action and closes.
            EntryKind::Shutdown | EntryKind::Reboot => before_pending == Some(entry.kind),
        };
        if close && self.launcher.splash.is_none() {
            self.close_surface(now);
        }
        self.dirty = true;
    }

    fn volume_apply_local(&mut self, value: f32, now: Instant) {
        if !value.is_finite() {
            return;
        }
        let value = value.clamp(0.0, 1.0);
        self.volume.volume = value;
        let expected = self.volume;
        self.volume_pending = Some(VolumePending {
            expected,
            until: now + Duration::from_millis(600),
        });
        if self.drag != Drag::Volume {
            self.anims.volume.set(
                if self.volume.muted { 0.0 } else { value },
                self.motion(120.0),
                now,
            );
        }
        self.dirty = true;
        volume::set_volume(value);
    }

    fn volume_toggle_mute_local(&mut self, now: Instant) {
        self.volume.muted = !self.volume.muted;
        let expected = self.volume;
        self.volume_pending = Some(VolumePending {
            expected,
            until: now + Duration::from_millis(600),
        });
        self.anims.volume.set(
            if self.volume.muted { 0.0 } else { self.volume.volume },
            self.motion(120.0),
            now,
        );
        self.dirty = true;
        volume::toggle_mute();
    }

    fn media_fraction(&self) -> f32 {
        if self.drag == Drag::Seek {
            return self.drag_value.clamp(0.0, 1.0);
        }
        let mv = self.media();
        if mv.length.is_finite() && mv.length > 0.0 && mv.position.is_finite() {
            ((mv.position / mv.length).clamp(0.0, 1.0)) as f32
        } else {
            0.0
        }
    }

    /// Glide small progress ticks over 220 ms like QML's shownProgress;
    /// snap on drag, track changes and large jumps.
    fn update_media_progress(&mut self, now: Instant, same_track: bool) -> bool {
        if self.surface != Surface::Media {
            return false;
        }
        let target = self.media_fraction();
        if self.drag != Drag::None || !same_track {
            let changed = (target - self.anims.media_progress.target).abs() > 0.00005;
            self.anims.media_progress.jump(target);
            changed
        } else {
            let delta = target - self.anims.media_progress.target;
            if delta.abs() < 0.00005 {
                false
            } else if delta.abs() < 0.02 {
                self.anims.media_progress
                    .set_linear(target, self.motion(220.0), now);
                true
            } else {
                self.anims.media_progress.jump(target);
                true
            }
        }
    }

    pub fn media_toggle(&mut self, now: Instant) {
        let mv = self.media();
        if mv.mpd {
            media::mpd_toggle(&self.mpd);
            let playing = !self.mpd.playing;
            self.mpd.playing = playing;
            if playing {
                self.mpd.stopped = false;
            }
            self.play_hold = Some(PlayHold {
                mpd: true,
                playing,
                until: now + Duration::from_millis(1400),
            });
            self.dirty = true;
        } else if !self.mpris.bus_name.is_empty() {
            media::mpris_play_pause(&self.mpris.bus_name);
            let playing = !self.mpris.playing;
            self.mpris.playing = playing;
            self.play_hold = Some(PlayHold {
                mpd: false,
                playing,
                until: now + Duration::from_millis(1400),
            });
            self.dirty = true;
        }
    }

    pub fn media_next(&mut self) {
        let mv = self.media();
        if mv.mpd {
            media::mpd_next();
        } else if !self.mpris.bus_name.is_empty() {
            media::mpris_next(&self.mpris.bus_name);
        }
    }

    pub fn media_previous(&mut self) {
        let mv = self.media();
        if mv.mpd {
            media::mpd_previous();
        } else if !self.mpris.bus_name.is_empty() {
            media::mpris_previous(&self.mpris.bus_name);
        }
    }

    fn refresh_art_ratio(&mut self) {
        let art = self.media().art_url;
        if art == self.art_path {
            return;
        }
        let old = self.art_path.strip_prefix("file://").unwrap_or(&self.art_path).to_string();
        if !old.is_empty() && old != art {
            self.images.drop_path_above(&old, 0);
        }
        self.art_path = art.clone();
        self.art_ratio = 1.0;
        if art.is_empty() {
            return;
        }
        let path = art.strip_prefix("file://").unwrap_or(&art);
        if !path.starts_with("http") {
            if let Some((w, h)) = crate::images::file_image_dimensions(std::path::Path::new(path)) {
                self.art_ratio = w as f32 / h as f32;
            }
        }
    }
}

pub fn format_time(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as i64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carousel_spring_settles_without_bounce() {
        assert_eq!(CAROUSEL_SPRING.damping, 1.0);
        let now = Instant::now();
        let mut slide = Spring::new(CAROUSEL_SPRING, 0.0);
        slide.set(1.0, 0.28, now);
        assert!(slide.active(now + Duration::from_millis(100)));
        for ms in (0..=400).step_by(5) {
            let value = slide.value(now + Duration::from_millis(ms));
            assert!(value <= 1.0001, "overshot to {value} at {ms}ms");
            assert!(value >= -0.0001, "rebounded to {value} at {ms}ms");
        }
        assert!(!slide.active(now + Duration::from_millis(350)));
        assert!((slide.value(now + Duration::from_millis(400)) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn spring_configs_are_critically_damped() {
        assert_eq!(ISLAND_SPRING.damping, 1.0);
        assert_eq!(ISLAND_SPRING.stiffness, 380.0);
        assert_eq!(SELECTION_SPRING.damping, 1.0);
        assert_eq!(SELECTION_SPRING.stiffness, 800.0);
        assert_eq!(OPACITY_SPRING.damping, 1.0);
        assert_eq!(OPACITY_SPRING.stiffness, 1600.0);
        assert_eq!(MEDIA_MORPH_SPRING.damping, 1.0);
        assert_eq!(MEDIA_MORPH_SPRING.stiffness, 600.0);
        assert_eq!(SCROLL_SPRING.damping, 1.0);
        assert_eq!(SCROLL_SPRING.stiffness, 2400.0);
        assert_eq!(CAROUSEL_SPRING.damping, 1.0);
        assert_eq!(CAROUSEL_SPRING.stiffness, 1700.0);
    }

    #[test]
    fn every_spring_settles_without_overshoot_or_rebound() {
        let configs = [
            ISLAND_SPRING,
            SELECTION_SPRING,
            OPACITY_SPRING,
            MEDIA_MORPH_SPRING,
            SCROLL_SPRING,
            CAROUSEL_SPRING,
        ];
        let now = Instant::now();
        for config in configs {
            let mut spring = Spring::new(config, 0.0);
            spring.set(100.0, 0.24, now);
            let mut previous = 0.0;
            for ms in (0..=600).step_by(4) {
                let value = spring.value(now + Duration::from_millis(ms));
                assert!(
                    value <= 100.0001,
                    "overshot to {value} at {ms}ms for {config:?}"
                );
                assert!(
                    value >= previous - 0.0001,
                    "rebounded from {previous} to {value} at {ms}ms for {config:?}"
                );
                previous = value;
            }
            assert!(!spring.active(now + Duration::from_millis(600)));
        }
    }

    #[test]
    fn retargeting_velocity_never_rebounds_past_target() {
        let now = Instant::now();
        let mut spring = Spring::new(ISLAND_SPRING, 0.0);
        spring.set(100.0, 0.24, now);
        let reverse_at = now + Duration::from_millis(40);
        let value_at_reverse = spring.value(reverse_at);
        // Retarget just ahead while the spring is moving fast; the inherited
        // velocity must be capped so it eases in without crossing the target.
        let new_target = value_at_reverse + 5.0;
        spring.set(new_target, 0.24, reverse_at);
        let mut previous = value_at_reverse;
        for ms in 0..=400 {
            let value = spring.value(reverse_at + Duration::from_millis(ms));
            assert!(
                value <= new_target + 0.0001,
                "overshot target to {value} at {ms}ms"
            );
            assert!(
                value >= previous - 0.0001,
                "rebounded from {previous} to {value} at {ms}ms"
            );
            previous = value;
        }
        assert!(!spring.active(reverse_at + Duration::from_millis(400)));
    }

    #[test]
    fn media_morph_settles_around_third_of_a_second() {
        let now = Instant::now();
        let mut hero = Spring::new(MEDIA_MORPH_SPRING, 0.0);
        hero.set(1.0, 0.3, now);
        assert!(hero.active(now + Duration::from_millis(200)));
        assert!(!hero.active(now + Duration::from_millis(400)));
        assert_eq!(hero.value(now + Duration::from_millis(400)), 1.0);
    }

    #[test]
    fn spring_is_frame_rate_independent() {
        let now = Instant::now();
        let mut a = Spring::island(0.0);
        a.set(100.0, 0.24, now);
        let v_a = a.value(now + Duration::from_millis(50));
        let mut b = Spring::island(0.0);
        b.set(100.0, 0.24, now);
        for i in 1..=30 {
            b.step(now + Duration::from_millis(i * 5) / 3);
        }
        let v_b = b.value(now + Duration::from_millis(50));
        assert!((v_a - v_b).abs() < 0.05, "{v_a} vs {v_b}");
        assert!(a.active(now + Duration::from_millis(50)));
    }

    #[test]
    fn spring_strengthens_with_distance() {
        assert_eq!(spring_distance_scale(0.0), 1.0);
        assert!(spring_distance_scale(300.0) > spring_distance_scale(60.0));
        assert!(spring_distance_scale(60.0) > 1.0);
        let now = Instant::now();
        let mut near = Spring::selection(0.0);
        near.set(50.0, 0.2, now);
        let mut far = Spring::selection(0.0);
        far.set(300.0, 0.2, now);
        let t = now + Duration::from_millis(25);
        let near_progress = near.value(t) / 50.0;
        let far_progress = far.value(t) / 300.0;
        assert!(
            far_progress > near_progress,
            "far progress {far_progress} should beat near {near_progress}"
        );
    }

    #[test]
    fn spring_retarget_preserves_velocity() {
        let now = Instant::now();
        let mut s = Spring::island(0.0);
        s.set(100.0, 0.24, now);
        let mid_t = now + Duration::from_millis(40);
        s.step(mid_t);
        let mid = s.value(mid_t);
        assert!(mid > 0.0 && mid < 100.0);
        // Reversing target must carry the upward momentum for at least a moment.
        s.set(0.0, 0.24, mid_t);
        assert!((s.value(mid_t) - mid).abs() < 0.05);
        let shortly = s.value(mid_t + Duration::from_millis(2));
        assert!(shortly > mid, "expected velocity to carry past retarget: {shortly} <= {mid}");
    }

    #[test]
    fn spring_delay_and_jump() {
        let now = Instant::now();
        let mut s = Spring::opacity(0.0);
        s.set_delayed(1.0, 0.2, 0.1, now);
        assert_eq!(s.value(now + Duration::from_millis(50)), 0.0);
        assert!(s.value(now + Duration::from_millis(200)) > 0.0);
        assert!(s.active(now + Duration::from_millis(250)));
        let mut j = Spring::island(0.0);
        j.jump(50.0);
        assert_eq!(j.value(now + Duration::from_millis(100)), 50.0);
        assert!(!j.active(now + Duration::from_millis(100)));
        let mut bad = Spring::island(0.0);
        bad.set(f32::NAN, 100.0, now);
        bad.set(f32::INFINITY, 100.0, now);
        bad.jump(f32::NAN);
        assert_eq!(bad.value(now + Duration::from_millis(50)), 0.0);
    }

    #[test]
    fn spring_zero_duration_jumps() {
        let now = Instant::now();
        let mut s = Spring::island(0.0);
        s.set(1.0, 0.0, now);
        assert_eq!(s.value(now), 1.0);
        assert!(!s.active(now));
    }

    #[test]
    fn slider_hit_includes_handle_ends_and_halo() {
        let track = Rect::new(100.0, 50.0, 200.0, SLIDER_TRACK_H);
        let hit = Rect::slider_hit(track);
        // Handle at 0% and 100% plus its full hover halo.
        assert!(hit.contains(100.0 - 12.0, 53.0));
        assert!(hit.contains(300.0 + 11.9, 53.0));
        assert!(hit.contains(100.0, 53.0 - 11.9));
        assert!(hit.contains(100.0, 53.0 + 11.9));
        assert!(!hit.contains(100.0 - 12.1, 53.0));
        assert!(!hit.contains(300.0 + 12.1, 53.0));
    }

    #[test]
    fn stagger_alpha_reaches_one() {
        assert_eq!(stagger_alpha(0.0, 4, 0.08), 0.0);
        assert!((stagger_alpha(1.0, 4, 0.08) - 1.0).abs() < 1e-6);
        let a = stagger_alpha(0.5, 0, 0.08);
        let b = stagger_alpha(0.5, 4, 0.08);
        assert!(b < a);
    }

    #[test]
    fn rounded_region_excludes_transparent_corners() {
        let pill = Rect::new(10.0, 20.0, 100.0, 60.0);
        let spans = rounded_region_spans(pill, RADIUS);
        assert!(!spans.is_empty());
        let hits = |x: i32, y: i32| {
            spans
                .iter()
                .any(|&(sx, sy, sw, sh)| x >= sx && x < sx + sw && y >= sy && y < sy + sh)
        };
        // Center is inside; the very corner pixel is outside the rounded shape.
        assert!(hits(60, 50));
        assert!(!hits(10, 20));
        assert!(!hits(109, 20));
        assert!(!hits(10, 79));
        assert!(!hits(109, 79));
        // Straight edges between the corner bands remain included.
        assert!(hits(10, 50));
        assert!(hits(109, 50));
        assert!(hits(60, 20));
        assert!(hits(60, 79));
    }

    #[test]
    fn cyclic_offset_wraps_shortest_way() {
        assert_eq!(cyclic_offset(0.0, 0.0, 5.0), 0.0);
        assert_eq!(cyclic_offset(4.0, 0.0, 5.0), -1.0);
        assert_eq!(cyclic_offset(1.0, 4.0, 5.0), 2.0);
        assert_eq!(cyclic_offset(3.0, 0.0, 2.0), 1.0);
    }

    #[test]
    fn wrapped_index_cycles_both_directions() {
        assert_eq!(wrapped_index(0, -1, 5), 4);
        assert_eq!(wrapped_index(4, 1, 5), 0);
        assert_eq!(wrapped_index(2, 2, 5), 4);
        assert_eq!(wrapped_index(0, 1, 0), 0);
    }

    #[test]
    fn m3_shape_scale() {
        assert_eq!(RADIUS, 28.0);
        assert_eq!(CARD_RADIUS, 12.0);
        assert_eq!(ART_RADIUS, 12.0);
        assert_eq!(SEARCH_FIELD_HEIGHT, 44.0);
        assert_eq!(TRAY_CARD, 28.0);
        assert_eq!(TRAY_ICON, 20.0);
        assert_eq!(TRAY_GAP, 6.0);
        assert_eq!(ITEM_HEIGHT, 52.0);
        assert_eq!(VOLUME_HEIGHT, 36.0);
        assert_eq!(WS_WIDTH_IDLE, WS_HEIGHT);
        assert!(WS_WIDTH_ACTIVE > WS_WIDTH_IDLE);
    }
}
