use tiny_skia::{Pixmap, PixmapMut};

use crate::icons::{
    Icon, IconStore, WEIGHT_BOLD, WEIGHT_LIGHT, WEIGHT_MEDIUM, WEIGHT_REGULAR, WEIGHT_SPLASH,
};
use crate::images;
use crate::launcher::EntryIcon;
use crate::state::{
    Action, CardLayout, EmojiCellLayout, Layout, Rect, RowLayout, Shell, BOTTOM_INSET, CARD_PAD,
    CARD_RADIUS, CLOCK_PX, CLOSE_ZONE, DATE_PX, EMPTY_HINT_HEIGHT, GAP, INSET, MEDIA_ARTIST_PX,
    MEDIA_TIME_PX, MEDIA_TITLE_PX, NOTIF_BODY_PX, NOTIF_ICON, NOTIF_META_PX, NOTIF_TITLE_PX,
    OSD_PX, RADIUS, SEARCH_FIELD_HEIGHT, SEARCH_TEXT_PX, TRAY_ICON, VOLUME_HEIGHT,
    WALLPAPER_RADIUS,
};
use crate::text::FontSet;
use crate::theme::{Rgba, Theme};

/// Pixel bounds `(x0, y0, x1, y1)` with exclusive right/bottom edges.
pub type Bounds = (i32, i32, i32, i32);

/// Everything the shell can paint lies inside the pill rectangle or the
/// unclipped OSD rectangle. The bounds are padded by 3px for fractional pill
/// positions and antialiasing.
pub fn painted_bounds(layout: &Layout, width: i32, height: i32) -> Bounds {
    let mut x0 = (layout.pill.x - 3.0).floor() as i32;
    let mut y0 = (layout.pill.y - 3.0).floor() as i32;
    let mut x1 = (layout.pill.x + layout.pill.w + 3.0).ceil() as i32;
    let mut y1 = (layout.pill.y + layout.pill.h + 3.0).ceil() as i32;
    if let Some((osd, _, _)) = &layout.osd {
        x0 = x0.min((osd.x - 2.0).floor() as i32);
        y0 = y0.min((osd.y - 2.0).floor() as i32);
        x1 = x1.max((osd.x + osd.w + 2.0).ceil() as i32);
        y1 = y1.max((osd.y + osd.h + 2.0).ceil() as i32);
    }
    x0 = x0.clamp(0, width);
    y0 = y0.clamp(0, height);
    x1 = x1.clamp(0, width);
    y1 = y1.clamp(0, height);
    (x0, y0, x1.max(x0), y1.max(y0))
}

pub fn union_bounds(a: Bounds, b: Bounds) -> Bounds {
    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}

/// Clear only the rectangle that will be damaged/uploaded for this frame.
/// Every pixel in the damage area is reset before painting, so the next
/// buffer never carries stale content into the damage region, while the
/// large transparent remainder of the layer is left untouched.
fn clear_region(full: &mut PixmapMut, (x0, y0, x1, y1): Bounds) {
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let stride = full.width() as usize * 4;
    let data = full.data_mut();
    let bx0 = x0 as usize * 4;
    let bx1 = x1 as usize * 4;
    for y in y0 as usize..y1 as usize {
        let row = y * stride;
        data[row + bx0..row + bx1].fill(0);
    }
}

/// Debug dumps and the outside-pill leak scanner inspect the full raw buffer,
/// so keep them on the old full-clear path to avoid reporting stale pixels in
/// undamaged parts of the reused SHM buffer.
/// Copy an integer pixel rectangle out of the surface buffer into `buf`,
/// returning its clamped bounds `(x0, y0, x1, y1)`. Used to snapshot the pill
/// background under the volume band before notifications are painted.
fn snapshot_rect(
    full: &mut PixmapMut,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    buf: &mut Vec<u8>,
) -> Option<(i32, i32, i32, i32)> {
    let fw = full.width() as i32;
    let fh = full.height() as i32;
    let x0 = (x.floor() as i32).clamp(0, fw);
    let y0 = (y.floor() as i32).clamp(0, fh);
    let x1 = ((x + w).ceil() as i32).clamp(0, fw);
    let y1 = ((y + h).ceil() as i32).clamp(0, fh);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let rw = (x1 - x0) as usize;
    let rh = (y1 - y0) as usize;
    buf.resize(rw * rh * 4, 0);
    let stride = fw as usize * 4;
    let data = full.data_mut();
    for row in 0..rh {
        let src = (y0 as usize + row) * stride + x0 as usize * 4;
        let dst = row * rw * 4;
        buf[dst..dst + rw * 4].copy_from_slice(&data[src..src + rw * 4]);
    }
    Some((x0, y0, x1, y1))
}

/// Fade the current pixels in a snapshot region toward the saved pill
/// background by `alpha`. This implements QML's volume-band mask without
/// painting translucent `bgs` on top of the already translucent pill (which
/// made the margin around the volume card effectively opaque).
fn blend_rect_to_snapshot(
    full: &mut PixmapMut,
    buf: &[u8],
    bounds: (i32, i32, i32, i32),
    alpha: f32,
) {
    if alpha <= 0.001 {
        return;
    }
    let (x0, y0, x1, y1) = bounds;
    let rw = (x1 - x0) as usize;
    let rh = (y1 - y0) as usize;
    if rw == 0 || rh == 0 || buf.len() < rw * rh * 4 {
        return;
    }
    let stride = full.width() as usize * 4;
    let data = full.data_mut();
    if alpha >= 0.999 {
        for row in 0..rh {
            let dst = (y0 as usize + row) * stride + x0 as usize * 4;
            let src = row * rw * 4;
            data[dst..dst + rw * 4].copy_from_slice(&buf[src..src + rw * 4]);
        }
        return;
    }
    let f = (alpha * 256.0).round().clamp(0.0, 256.0) as u32;
    let inv = 256 - f;
    for row in 0..rh {
        let dst = (y0 as usize + row) * stride + x0 as usize * 4;
        let src = row * rw * 4;
        for i in (0..rw * 4).step_by(4) {
            let di = dst + i;
            let si = src + i;
            for c in 0..4 {
                data[di + c] = (((buf[si + c] as u32 * f
                    + data[di + c] as u32 * inv
                    + 128)
                    >> 8)
                    .min(255)) as u8;
            }
        }
    }
}

fn debug_wants_full_clear() -> bool {
    use std::sync::OnceLock;
    static FULL: OnceLock<bool> = OnceLock::new();
    *FULL.get_or_init(|| {
        ["HALO_CLIP_DEBUG", "HALO_DUMP", "HALO_DUMP_CONTENT", "HALO_DUMP_RAW"]
            .iter()
            .any(|key| std::env::var_os(key).is_some())
    })
}

struct StageTimer {
    enabled: bool,
    last: std::time::Instant,
}

impl StageTimer {
    fn new() -> Self {
        let enabled = crate::env_cached!("HALO_STAGE_TRACE").is_some();
        if enabled {
            eprintln!("halo: stage begin");
        }
        Self {
            enabled,
            last: std::time::Instant::now(),
        }
    }

    fn mark(&mut self, name: &str) {
        if self.enabled {
            let now = std::time::Instant::now();
            eprintln!("halo: stage {} {:.1}us", name, now.duration_since(self.last).as_secs_f64() * 1e6);
            self.last = now;
        }
    }
}

/// Render the whole shell into `full`, clearing and painting `damage`.
///
/// The SHM path hands us the compositor buffer directly (premultiplied RGBA
/// with `wl_shm::Format::Abgr8888`), which avoids allocating, zeroing and
/// channel-swapping a second full-size pixmap every frame.
pub fn draw(shell: &mut Shell, layout: &Layout, full: &mut PixmapMut, damage: Bounds) {
    let mut timer = StageTimer::new();
    let theme = shell.theme;
    if debug_wants_full_clear() {
        full.data_mut().fill(0);
    } else {
        clear_region(full, damage);
    }
    timer.mark("clear");

    let pill = layout.pill;

    // Everything is painted straight into the surface buffer at global
    // (layer-local) coordinates. The old two-step content pixmap meant a
    // full-size allocation + alpha composite every frame; at 240 Hz that
    // pushed commits past the compositor deadline.
    // QML gives the pill `clip: true`; children are clipped to the pill's
    // rectangular bounds while its width/height animate. Without this the
    // launcher/notification content spills out below a shrinking island.
    let clip = (pill.x, pill.y, pill.x + pill.w, pill.y + pill.h);
    shell.fonts.clip = Some(clip);
    {
        let fw = full.width();
        let fh = full.height();
        let mut p = Painter {
            pix: PixmapMut::from_bytes(full.data_mut(), fw, fh)
                .expect("surface buffer is at least one pixel"),
            fonts: &mut shell.fonts,
            images: &mut shell.images,
            icons: &mut shell.icons,
            theme,
            ox: 0.0,
            oy: 0.0,
            clip: Some(clip),
            buf: &mut shell.notif_buf,
            hover_action: shell.hover_action,
        };
        p.fill_rect(Rect::new(pill.x, pill.y, pill.w, pill.h), RADIUS, theme.pill());
        timer.mark("pill");
        // Snapshot the clean pill background under the volume band before the
        // notification list is painted. QML masks the list tail under the
        // volume row while it fades in; blending toward this snapshot hides
        // the list without stacking another translucent `bgs` rectangle over
        // the pill (which turned the band and its margins nearly opaque).
        let volume_band = if layout.volume_reveal > 0.001 {
            let mask_h = VOLUME_HEIGHT + GAP + BOTTOM_INSET;
            let mx = pill.x + INSET;
            // The band only covers the expanding content area below the bar.
            // During the height fade-in the pill bottom is still near the bar,
            // so an unclamped band would rise over the bar and, when blended
            // after draw_bar, restore the pre-bar snapshot over the clock and
            // workspace icons.
            let top = (pill.y + layout.bar.h).min(pill.y + pill.h);
            let my = (pill.y + pill.h - mask_h).max(top);
            let bottom = pill.y + pill.h;
            let mw = pill.w - 2.0 * INSET;
            if bottom > my {
                snapshot_rect(&mut p.pix, mx, my, mw, bottom - my, &mut shell.volume_mask_buf)
            } else {
                None
            }
        } else {
            None
        };
        // Artwork shares one element between the bar thumbnail and the media
        // panel, but paints underneath the header so it never covers the clock
        // or tray icons while morphing.
        p.draw_hero(layout);
        timer.mark("hero");
        p.draw_bar(layout);
        timer.mark("bar");
        p.draw_notifications(layout);
        timer.mark("notif");
        if let Some(bounds) = volume_band {
            blend_rect_to_snapshot(
                &mut p.pix,
                &shell.volume_mask_buf,
                bounds,
                layout.volume_reveal,
            );
        }
        timer.mark("volmask");
        p.draw_volume(layout);
        timer.mark("volume");
        p.draw_media(layout);
        timer.mark("media");
        p.draw_wallpaper(layout);
        timer.mark("wallpaper");
        p.draw_launcher(layout);
        p.draw_shared_icon(layout);
        timer.mark("launcher");
        p.draw_tray_menu(layout);
        timer.mark("traymenu");
        p.draw_media_close(layout);
        timer.mark("close");
    }

    // Clip every painted pixel to the island's animated rounded silhouette.
    // This runs before the unclipped OSD so corner content can never spill
    // outside the pill while its geometry moves.
    clip_to_rounded_pill(full, pill, RADIUS, damage);

    if crate::env_cached!("HALO_CLIP_DEBUG").is_some() {
        let (cl, ct, cr, cb) = (
            pill.x.floor() as i64,
            pill.y.floor() as i64,
            (pill.x + pill.w).ceil() as i64,
            (pill.y + pill.h).ceil() as i64,
        );
        let mut outside = 0u32;
        let (mut minx, mut miny, mut maxx, mut maxy) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        let w = full.width() as i64;
        let h = full.height() as i64;
        let data = full.data_mut();
        for y in 0..h {
            for x in 0..w {
                if x >= cl && x < cr && y >= ct && y < cb {
                    continue;
                }
                if data[((y * w + x) * 4 + 3) as usize] != 0 {
                    outside += 1;
                    minx = minx.min(x); miny = miny.min(y);
                    maxx = maxx.max(x); maxy = maxy.max(y);
                }
            }
        }
        if outside > 2 {
            eprintln!(
                "halo: {outside} px outside pill clip ({cl},{ct},{cr},{cb}) bbox ({minx},{miny},{maxx},{maxy})"
            );
        }
    }

    if crate::env_cached!("HALO_DUMP_CONTENT").is_some() || crate::env_cached!("HALO_DUMP_RAW").is_some() {
        let mut copy = Pixmap::new(full.width(), full.height())
            .unwrap_or_else(|| Pixmap::new(1, 1).unwrap());
        copy.data_mut().copy_from_slice(full.data_mut());
        if let Some(path) = crate::env_cached!("HALO_DUMP_CONTENT") {
            let _ = copy.save_png(path);
        }
        if let Some(path) = crate::env_cached!("HALO_DUMP_RAW") {
            let _ = std::fs::write(path, copy.data());
        }
    }

    if let Some((rect, text, reveal)) = &layout.osd {
        shell.fonts.clip = None;
        draw_osd(full, rect, text, *reveal, &theme, &mut shell.fonts);
    }
    timer.mark("osd");
}

/// Multiply the rendered buffer (premultiplied RGBA) by the rounded-pill
/// coverage. Pixels fully inside keep their values; corners outside become
/// transparent and edge pixels get antialiased coverage.
fn clip_to_rounded_pill(full: &mut PixmapMut, pill: Rect, radius: f32, damage: Bounds) {
    if pill.w <= 0.0 || pill.h <= 0.0 {
        return;
    }
    let r = radius.min(pill.w / 2.0).min(pill.h / 2.0).max(0.0);
    let fw = full.width() as i32;
    let fh = full.height() as i32;
    let x0 = (pill.x.floor() as i32)
        .max(damage.0)
        .clamp(0, fw);
    let y0 = (pill.y.floor() as i32)
        .max(damage.1)
        .clamp(0, fh);
    let x1 = ((pill.x + pill.w).ceil() as i32)
        .min(damage.2)
        .clamp(0, fw);
    let y1 = ((pill.y + pill.h).ceil() as i32)
        .min(damage.3)
        .clamp(0, fh);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let stride = fw as usize * 4;
    let data = full.data_mut();
    let cx = pill.x + pill.w / 2.0;
    let cy = pill.y + pill.h / 2.0;
    let hx = pill.w / 2.0 - r;
    let hy = pill.h / 2.0 - r;
    let corner_x0 = (pill.x + r).floor() as i32;
    let corner_x1 = (pill.x + pill.w - r).ceil() as i32;
    let corner_y0 = (pill.y + r).floor() as i32;
    let corner_y1 = (pill.y + pill.h - r).ceil() as i32;
    // Only the four rounded corners extend outside the rounded silhouette
    // within the pill's rectangular bounds. Straight middle rows and the
    // straight top/bottom bands need no work, so skip them instead of
    // scanning (and rejecting) every pixel of a tall open island.
    let left_x1 = x1.min(corner_x0);
    let right_x0 = x0.max(corner_x1);
    for py in y0..y1 {
        if py >= corner_y0 && py < corner_y1 {
            continue;
        }
        let y = py as f32 + 0.5;
        for (xa, xb) in [(x0, left_x1), (right_x0, x1)] {
            for px in xa..xb {
                let x = px as f32 + 0.5;
                let qx = (x - cx).abs() - hx;
                let qy = (y - cy).abs() - hy;
                let dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt()
                    + qx.max(qy).min(0.0)
                    - r;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov >= 0.999 {
                    continue;
                }
                let i = py as usize * stride + px as usize * 4;
                if cov <= 0.001 {
                    data[i..i + 4].fill(0);
                } else {
                    let c = (cov * 256.0).round().clamp(0.0, 256.0) as u32;
                    for k in 0..4 {
                        data[i + k] = ((data[i + k] as u32 * c + 128) >> 8).min(255) as u8;
                    }
                }
            }
        }
    }
}

struct Painter<'a> {
    pix: PixmapMut<'a>,
    fonts: &'a mut FontSet,
    images: &'a mut crate::images::ImageStore,
    icons: &'a mut IconStore,
    theme: Theme,
    ox: f32,
    oy: f32,
    clip: images::Clip,
    /// Reused scratch surface for the fading notification list.
    buf: &'a mut Option<Pixmap>,
    hover_action: Option<Action>,
}

impl<'a> Painter<'a> {
    fn local(&self, r: Rect) -> Rect {
        Rect::new(r.x - self.ox, r.y - self.oy, r.w, r.h)
    }

    fn fill_rect(&mut self, r: Rect, radius: f32, color: Rgba) {
        let r = self.local(r);
        images::fill_rounded_clipped(&mut self.pix, r.x, r.y, r.w, r.h, radius, color, self.clip);
    }

    /// Intersect the current pill clip with an item's own clip rectangle.
    fn clip_to(&self, r: Rect) -> images::Clip {
        match self.clip {
            Some((x0, y0, x1, y1)) => {
                let nx0 = r.x.max(x0);
                let ny0 = r.y.max(y0);
                let nx1 = (r.x + r.w).min(x1);
                let ny1 = (r.y + r.h).min(y1);
                if nx1 <= nx0 || ny1 <= ny0 {
                    None
                } else {
                    Some((nx0, ny0, nx1, ny1))
                }
            }
            None => Some((r.x, r.y, r.x + r.w, r.y + r.h)),
        }
    }

    fn set_clip(&mut self, clip: images::Clip) {
        self.clip = clip;
        self.fonts.clip = clip;
    }

    /// M3 filled tonal card; separation comes from the tonal step rather
    /// than an outlined keyline.
    fn card(&mut self, r: Rect, alpha: f32) {
        self.fill_rect(r, CARD_RADIUS, self.theme.card().scale_alpha(alpha));
    }

    /// Thin capsule slider with a small round handle, matching the original
    /// shell metrics (6px track, 12/14px handle).
    fn slider(&mut self, track: Rect, progress: f32, alpha: f32, enabled: bool, hovered: bool) {
        let theme = self.theme;
        let p = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let cy = track.y + track.h / 2.0;
        let h = track.h.max(1.0);
        let inactive = if enabled {
            theme.surface_container_highest
        } else {
            theme.surface_container_highest.scale_alpha(0.55)
        };
        let active = if enabled {
            theme.primary
        } else {
            theme.on_surface.scale_alpha(0.55)
        };
        self.fill_rect(
            Rect::new(track.x, cy - h / 2.0, track.w, h),
            h / 2.0,
            inactive.scale_alpha(alpha),
        );
        let cx = track.x + track.w * p;
        if cx > track.x + 0.5 {
            self.fill_rect(
                Rect::new(track.x, cy - h / 2.0, cx - track.x, h),
                h / 2.0,
                active.scale_alpha(alpha),
            );
        }
        if enabled {
            if hovered {
                self.fill_rect(
                    Rect::new(cx - 12.0, cy - 12.0, 24.0, 24.0),
                    12.0,
                    theme.primary.with_alpha(40).scale_alpha(alpha),
                );
            }
            let radius = if hovered { 7.0 } else { 6.0 };
            self.fill_rect(
                Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
                radius,
                theme.primary.scale_alpha(alpha),
            );
        }
    }

    fn text(&mut self, text: &str, x: f32, top: f32, px: f32, color: Rgba, bold: bool) {
        if color.a == 0 {
            return;
        }
        let x = x - self.ox;
        let top = top - self.oy;
        self.fonts.draw_text(&mut self.pix, text, x, top, px, color, bold);
    }

    fn text_center(&mut self, text: &str, cx: f32, cy: f32, px: f32, color: Rgba, bold: bool) {
        if color.a == 0 {
            return;
        }
        let cx = cx - self.ox;
        let cy = cy - self.oy;
        self.fonts.draw_text_center(&mut self.pix, text, cx, cy, px, color, bold);
    }

    fn text_emoji_center(
        &mut self,
        text: &str,
        cx: f32,
        cy: f32,
        px: f32,
        color: Rgba,
        alpha: f32,
    ) {
        let cx = cx - self.ox;
        let cy = cy - self.oy;
        self.fonts
            .draw_emoji_center(&mut self.pix, text, cx, cy, px, color, alpha);
    }

    /// Draw a built-in SVG icon, tinted with `color` and centered on `(cx, cy)`.
    /// `weight` is the context stroke weight; fading icons also thin toward
    /// their outline so appearance/disappearance carries a weight change while
    /// preserving the existing alpha fade.
    fn icon(&mut self, icon: Icon, cx: f32, cy: f32, size: f32, color: Rgba, weight: f32) {
        if color.a == 0 {
            return;
        }
        let cx = cx - self.ox;
        let cy = cy - self.oy;
        let presence = color.a as f32 / 255.0;
        let animated_weight = weight * (0.58 + 0.42 * presence.clamp(0.0, 1.0));
        self.icons.draw(
            &mut self.pix,
            icon,
            cx,
            cy,
            size,
            color,
            animated_weight,
            self.clip,
        );
    }

    fn text_right(&mut self, text: &str, right: f32, top: f32, px: f32, color: Rgba, bold: bool) {
        if color.a == 0 {
            return;
        }
        let right = right - self.ox;
        let top = top - self.oy;
        self.fonts
            .draw_text_right(&mut self.pix, text, right, top, px, color, bold);
    }

    fn text_clipped(
        &mut self,
        text: &str,
        x: f32,
        top: f32,
        width: f32,
        px: f32,
        color: Rgba,
        bold: bool,
    ) {
        // Most labels fit: draw the borrowed string directly instead of
        // allocating an ellipsized copy on every frame.
        if self.fonts.measure(text, px, bold) <= width {
            self.text(text, x, top, px, color, bold);
            return;
        }
        let clipped = self.fonts.ellipsize(text, width, px, bold);
        self.text(&clipped, x, top, px, color, bold);
    }

    fn text_center_clipped(
        &mut self,
        text: &str,
        cx: f32,
        top: f32,
        width: f32,
        px: f32,
        color: Rgba,
        bold: bool,
    ) {
        let measured = self.fonts.measure(text, px, bold);
        if measured <= width {
            self.text(text, cx - measured / 2.0, top, px, color, bold);
            return;
        }
        let clipped = self.fonts.ellipsize(text, width, px, bold);
        let w = self.fonts.measure(&clipped, px, bold);
        self.text(&clipped, cx - w / 2.0, top, px, color, bold);
    }

    fn app_icon(&mut self, name: &str, rect: Rect, target: u32, alpha: f32) {
        if name.is_empty() || alpha <= 0.001 {
            return;
        }
        if let Some(img) = self.images.image(name, target) {
            let r = self.local(rect);
            images::draw_image(
                &mut self.pix,
                &img,
                (r.x, r.y, r.w, r.h),
                0.0,
                alpha,
                self.clip,
            );
        }
    }

    /// Draw a notification icon/attachment. Returns whether an image was
    /// actually available so callers can fall back to a built-in icon instead
    /// of leaving an empty slot when a theme icon name cannot be resolved.
    fn image_ref(
        &mut self,
        image: &crate::notifications::ImageRef,
        rect: Rect,
        target: u32,
        alpha: f32,
        radius: f32,
    ) -> bool {
        match image {
            crate::notifications::ImageRef::Data(data) => {
                let r = self.local(rect);
                images::draw_image(
                    &mut self.pix,
                    data,
                    (r.x, r.y, r.w, r.h),
                    radius,
                    alpha,
                    self.clip,
                );
                true
            }
            crate::notifications::ImageRef::Path(path) => {
                if alpha <= 0.001 {
                    return false;
                }
                if let Some(img) = self.images.image(path, target) {
                    let r = self.local(rect);
                    images::draw_image(
                        &mut self.pix,
                        &img,
                        (r.x, r.y, r.w, r.h),
                        radius,
                        alpha,
                        self.clip,
                    );
                    true
                } else {
                    false
                }
            }
        }
    }

    // ------------------------------------------------------------------

    fn draw_bar(&mut self, layout: &Layout) {
        let theme = self.theme;
        let focus = layout.workspace_focus;
        if focus > 0.001 {
            // Abstract M3 workspace shapes: small muted dots that stretch
            // into a primary-colour pill for the focused workspace. No text.
            let base = theme.on_surface_variant;
            for (rect, _, active) in &layout.workspaces {
                let t = active.clamp(0.0, 1.0);
                let mix = |a: u8, b: u8| -> u8 {
                    (a as f32 + (b as f32 - a as f32) * t)
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                let color = Rgba::new(
                    mix(base.r, theme.primary.r),
                    mix(base.g, theme.primary.g),
                    mix(base.b, theme.primary.b),
                    255,
                );
                let opacity = (0.58 + 0.42 * t) * focus;
                self.fill_rect(*rect, rect.h / 2.0, color.scale_alpha(opacity));
            }
        }

        if let Some((rect, date)) = &layout.date {
            let r = *rect;
            if r.w > 0.5 {
                let lh = self.fonts.line_height(DATE_PX, true);
                let top = r.y + (r.h - lh) / 2.0;
                // Clip the date to its expanding slot and anchor it to the
                // slot's left edge, so the string slides out from beside the
                // time instead of fading in at its final position.
                if let Some(clip) = self.clip_to(r) {
                    let saved = self.clip;
                    self.set_clip(Some(clip));
                    self.text(
                        date,
                        r.x,
                        top,
                        DATE_PX,
                        theme.on_surface_variant,
                        true,
                    );
                    self.set_clip(saved);
                }
            }
        }
        let (x, top, time) = &layout.time;
        self.text(time, *x, *top, CLOCK_PX, theme.primary, true);

        for (i, (rect, _)) in layout.tray.iter().enumerate() {
            let hovered = self.hover_action == Some(Action::TrayIcon(i));
            // M3 filled tonal icon button.
            self.fill_rect(*rect, rect.w / 2.0, theme.secondary_container);
            if hovered {
                self.fill_rect(*rect, rect.w / 2.0, theme.hover());
            }
            let icon_rect = Rect::new(
                rect.x + (rect.w - TRAY_ICON) / 2.0,
                rect.y + (rect.h - TRAY_ICON) / 2.0,
                TRAY_ICON,
                TRAY_ICON,
            );
            if let Some(Some(pixmap)) = layout.tray_icons.get(i) {
                let r = self.local(icon_rect);
                images::draw_image(
                    &mut self.pix,
                    pixmap,
                    (r.x, r.y, r.w, r.h),
                    0.0,
                    1.0,
                    self.clip,
                );
            }
        }
    }

    fn draw_notifications(&mut self, layout: &Layout) {
        if layout.notif_reveal <= 0.001 {
            return;
        }
        let alpha = layout.notif_reveal;
        let theme = self.theme;
        if layout.notif_empty {
            let area = Rect::new(
                layout.pill.x + INSET,
                layout.pill.y + layout.bar.h,
                layout.pill.w - 2.0 * INSET,
                EMPTY_HINT_HEIGHT,
            );
            let cx = area.x + area.w / 2.0;
            let badge = Rect::new(cx - 12.0, area.y + 3.0, 24.0, 24.0);
            self.fill_rect(
                badge,
                12.0,
                theme.secondary_container.scale_alpha(alpha),
            );
            self.icon(
                Icon::Bell,
                cx,
                badge.y + badge.h / 2.0,
                12.0,
                theme.on_secondary_container.scale_alpha(alpha),
                WEIGHT_MEDIUM,
            );
            self.text_center(
                "No notifications",
                cx,
                area.y + 37.0,
                13.0,
                theme.on_surface_variant.scale_alpha(alpha),
                false,
            );
        }

        // The pinned list is its own clip rectangle: QML's ListView is clipped
        // to `min(content, pinnedListHeight)` and its parent body clips at the
        // pill edge. Without this a partly visible card bleeds through the
        // pill's bottom inset while the list scrolls or the pill shrinks.
        let Some(area) = layout.notif_list.filter(|_| !layout.notif_compact) else {
            for card in &layout.notif_cards {
                self.draw_card(card, alpha);
            }
            return;
        };
        let list_clip = (area.x, area.y, area.x + area.w, area.y + area.h);
        let clip = match self.clip {
            Some((px0, py0, px1, py1)) => {
                let x0 = area.x.max(px0);
                let y0 = area.y.max(py0);
                let x1 = (area.x + area.w).min(px1);
                let y1 = (area.y + area.h).min(py1);
                if x1 <= x0 || y1 <= y0 {
                    None
                } else {
                    Some((x0, y0, x1, y1))
                }
            }
            None => Some(list_clip),
        };

        if !layout.notif_overflow {
            if let Some(c) = clip {
                let saved = self.clip;
                self.set_clip(Some(c));
                for card in &layout.notif_cards {
                    self.draw_card(card, alpha);
                }
                self.set_clip(saved);
            }
            return;
        }

        // Overflow: QML dissolves the oldest end with a gradient mask. Draw the
        // visible slice into a small pixmap, then blend it in with that ramp.
        let Some((cx0, cy0, cx1, cy1)) = clip else {
            return;
        };
        let x0 = cx0.round() as i32;
        let y0 = cy0.round() as i32;
        let w = ((cx1.round() as i32) - x0).max(1) as u32;
        let h = ((cy1.round() as i32) - y0).max(1) as u32;
        if self.buf.as_ref().map(|b| (b.width(), b.height())) != Some((w, h)) {
            *self.buf = Pixmap::new(w, h);
        }
        let Some(tmp) = self.buf.as_mut() else {
            return;
        };
        tmp.data_mut().fill(0);
        let saved_fonts = self.fonts.clip;
        {
            let Some(sub) = PixmapMut::from_bytes(tmp.data_mut(), w, h) else {
                return;
            };
            let mut scratch: Option<Pixmap> = None;
            let mut p = Painter {
                pix: sub,
                fonts: self.fonts,
                images: self.images,
                icons: self.icons,
                theme,
                ox: x0 as f32,
                oy: y0 as f32,
                clip: Some((0.0, 0.0, w as f32, h as f32)),
                buf: &mut scratch,
                hover_action: None,
            };
            p.fonts.clip = Some((0.0, 0.0, w as f32, h as f32));
            for card in &layout.notif_cards {
                p.draw_card(card, alpha);
            }
        }
        self.fonts.clip = saved_fonts;
        images::composite_fade(&mut self.pix, tmp, x0, y0, area.y, area.h, 0.40);
    }

    /// Shared list-row surface: selected/focused rows use the M3 secondary
    /// container, hovered rows the subtle overlay. The radius is derived
    /// concentrically from the parent surface and the row inset so nested
    /// corners stay parallel.
    fn list_row_chrome(
        &mut self,
        rect: Rect,
        outer_radius: f32,
        inset: f32,
        selected: bool,
        hovered: bool,
        alpha: f32,
    ) {
        let radius = (outer_radius - inset).max(0.0);
        if selected {
            self.fill_rect(rect, radius, self.theme.secondary_container.scale_alpha(alpha));
        } else if hovered {
            self.fill_rect(rect, radius, self.theme.hover().scale_alpha(alpha));
        }
    }

    fn draw_card(&mut self, card: &CardLayout, alpha: f32) {
        let theme = self.theme;
        let rect = card.rect;
        self.card(rect, alpha);
        let pad = CARD_PAD;
        let title_h = self.fonts.line_height(NOTIF_TITLE_PX, true).max(18.0);
        let icon_cx = rect.x + pad + NOTIF_ICON / 2.0;
        let icon_cy = rect.y + pad + title_h / 2.0;
        let badge = Rect::new(icon_cx - 13.0, icon_cy - 13.0, 26.0, 26.0);
        self.fill_rect(
            badge,
            13.0,
            theme.secondary_container.scale_alpha(alpha),
        );
        let icon_rect = Rect::new(icon_cx - 8.0, icon_cy - 8.0, 16.0, 16.0);
        let mut drew_icon = false;
        if let Some(icon) = &card.icon {
            drew_icon = self.image_ref(icon, icon_rect, 18, alpha, 8.0);
        }
        if !drew_icon {
            self.icon(
                Icon::Bell,
                icon_cx,
                icon_cy,
                13.0,
                theme.on_secondary_container.scale_alpha(alpha),
                WEIGHT_REGULAR,
            );
        }
        let title_x = rect.x + pad + NOTIF_ICON + 8.0;
        let title_w = (rect.w - CLOSE_ZONE - 2.0 * pad - NOTIF_ICON - 8.0).max(20.0);
        let time_w = card
            .time
            .as_deref()
            .map(|time| self.fonts.measure(time, NOTIF_META_PX, false))
            .unwrap_or(0.0);
        let time_gap = if card.time.is_some() { 8.0 } else { 0.0 };
        let title_text_w = (title_w - time_w - time_gap).max(20.0);
        self.text_clipped(
            &card.summary,
            title_x,
            rect.y + pad + (title_h - self.fonts.line_height(NOTIF_TITLE_PX, true)) / 2.0,
            title_text_w,
            NOTIF_TITLE_PX,
            theme.on_surface.scale_alpha(alpha),
            true,
        );
        if let Some(time) = &card.time {
            let time_h = self.fonts.line_height(NOTIF_META_PX, false);
            self.text_right(
                time,
                title_x + title_w,
                rect.y + pad + (title_h - time_h) / 2.0,
                NOTIF_META_PX,
                theme.on_surface_variant.scale_alpha(alpha),
                false,
            );
        }

        let attach = card.attachment_rect;
        let body_x = title_x;
        let body_y = rect.y + pad + title_h + 4.0;
        let line_h = self.fonts.line_height(NOTIF_BODY_PX, false);
        for (i, line) in card.body_lines.iter().enumerate() {
            self.text(
                line,
                body_x,
                body_y + i as f32 * line_h,
                NOTIF_BODY_PX,
                theme.on_surface_variant.scale_alpha(alpha),
                false,
            );
        }
        if let (Some(attach_rect), Some(attachment)) = (attach, &card.attachment) {
            self.image_ref(attachment, attach_rect, 256, alpha, 8.0);
        }

        // Original trash tab on the right edge of the card.
        let close = Rect::new(rect.right() - CLOSE_ZONE, rect.y, CLOSE_ZONE, rect.h);
        if card.close_hover {
            self.fill_close_zone(close, theme.hover().scale_alpha(alpha));
            self.fill_rect(
                Rect::new(close.x, close.y, 1.0, close.h),
                0.0,
                theme.outline_variant.scale_alpha(alpha),
            );
        }
        let color = if card.close_hover {
            theme.on_surface
        } else {
            theme.on_surface_variant
        };
        self.icon(
            Icon::Close,
            close.x + close.w / 2.0,
            close.y + close.h / 2.0,
            13.0,
            color.scale_alpha(alpha),
            if card.close_hover {
                WEIGHT_MEDIUM
            } else {
                WEIGHT_LIGHT
            },
        );
    }

    fn fill_close_zone(&mut self, r: Rect, color: Rgba) {
        use tiny_skia::{FillRule, Paint, PathBuilder, Transform};
        let r = self.local(r);
        let mut pb = PathBuilder::new();
        let radius = CARD_RADIUS.min(r.w / 2.0).min(r.h / 2.0);
        pb.move_to(r.x, r.y);
        pb.line_to(r.x + r.w - radius, r.y);
        pb.quad_to(r.x + r.w, r.y, r.x + r.w, r.y + radius);
        pb.line_to(r.x + r.w, r.y + r.h - radius);
        pb.quad_to(r.x + r.w, r.y + r.h, r.x + r.w - radius, r.y + r.h);
        pb.line_to(r.x, r.y + r.h);
        pb.close();
        if let Some(path) = pb.finish() {
            let mut paint = Paint::default();
            paint.set_color(color.to_color());
            paint.anti_alias = true;
            self.pix.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    fn draw_volume(&mut self, layout: &Layout) {
        let Some(vol) = &layout.volume else {
            return;
        };
        let alpha = layout.volume_reveal;
        let theme = self.theme;
        self.fill_rect(vol.rect, vol.radius, theme.card().scale_alpha(alpha));
        let mute_hover = self.hover_action == Some(Action::VolumeMute);
        self.fill_rect(
            vol.mute,
            14.0,
            theme.secondary_container.scale_alpha(alpha),
        );
        if mute_hover {
            self.fill_rect(vol.mute, 14.0, theme.hover().scale_alpha(alpha));
        }
        let glyph_color = if vol.muted {
            theme.on_surface_variant
        } else {
            theme.on_secondary_container
        };
        let volume_weight = if mute_hover {
            WEIGHT_BOLD
        } else if vol.muted {
            WEIGHT_REGULAR
        } else {
            WEIGHT_MEDIUM
        };
        if layout.shared_icon.is_none() {
            let cx = vol.mute.x + vol.mute.w / 2.0;
            let cy = vol.mute.y + vol.mute.h / 2.0;
            let color = glyph_color.scale_alpha(alpha);
            if let Some(glyph) = vol.glyph {
                self.icon(glyph, cx, cy, 16.0, color, volume_weight);
            } else {
                self.icons.draw_volume(
                    &mut self.pix,
                    vol.level,
                    cx - self.ox,
                    cy - self.oy,
                    16.0,
                    color,
                    self.clip,
                );
            }
        }
        let percent_lh = self.fonts.line_height(15.0, true);
        self.text_right(
            &vol.percent,
            vol.rect.right() - 12.0,
            vol.rect.y + (vol.rect.h - percent_lh) / 2.0,
            15.0,
            if vol.muted {
                theme.on_surface_variant.scale_alpha(alpha)
            } else {
                theme.on_surface.scale_alpha(alpha)
            },
            true,
        );
        self.slider(
            vol.track,
            vol.display,
            alpha,
            !vol.muted,
            vol.track_hover,
        );
    }

    fn draw_media(&mut self, layout: &Layout) {
        let Some(media) = &layout.media else {
            return;
        };
        let alpha = layout.media_reveal;
        let theme = self.theme;
        self.text_center_clipped(
            &media.title,
            media.title_rect.x + media.title_rect.w / 2.0,
            media.title_rect.y,
            media.title_rect.w,
            MEDIA_TITLE_PX,
            theme.on_surface.scale_alpha(alpha),
            true,
        );
        if !media.artist.is_empty() {
            self.text_center_clipped(
                &media.artist,
                media.artist_rect.x + media.artist_rect.w / 2.0,
                media.artist_rect.y,
                media.artist_rect.w,
                MEDIA_ARTIST_PX,
                theme.on_surface_variant.scale_alpha(alpha),
                true,
            );
        }
        let time_lh = self.fonts.line_height(MEDIA_TIME_PX, true);
        let time_top = media.elapsed_rect.y + (media.elapsed_rect.h - time_lh) / 2.0;
        self.text(
            &media.elapsed,
            media.elapsed_rect.x,
            time_top,
            MEDIA_TIME_PX,
            theme.primary.scale_alpha(alpha),
            true,
        );
        self.text_right(
            &media.total,
            media.total_rect.right(),
            time_top,
            MEDIA_TIME_PX,
            theme.on_surface_variant.scale_alpha(alpha),
            true,
        );
        self.slider(
            media.track,
            media.progress,
            alpha,
            media.can_seek,
            media.seek_hover,
        );
        for control in &media.controls {
            let a = alpha * control.alpha.clamp(0.0, 1.0);
            if a <= 0.001 {
                continue;
            }
            let cx = control.rect.x + control.rect.w / 2.0;
            let cy = control.rect.y + control.rect.h / 2.0;
            if control.filled {
                let enabled = control.enabled;
                let fill = if enabled {
                    theme.primary.scale_alpha(a)
                } else {
                    theme.on_surface.scale_alpha(a * 0.38)
                };
                self.fill_rect(Rect::new(cx - 18.0, cy - 18.0, 36.0, 36.0), 18.0, fill);
                if control.hovered && enabled {
                    self.fill_rect(
                        Rect::new(cx - 18.0, cy - 18.0, 36.0, 36.0),
                        18.0,
                        theme.on_primary.with_alpha(28).scale_alpha(a),
                    );
                }
                let color = if enabled {
                    theme.on_primary
                } else {
                    theme.on_surface_variant
                };
                let weight = if !control.enabled {
                    WEIGHT_LIGHT
                } else if control.hovered {
                    WEIGHT_BOLD
                } else if control.filled {
                    WEIGHT_MEDIUM
                } else {
                    WEIGHT_REGULAR
                };
                if matches!(control.glyph, Icon::Play | Icon::Pause) {
                    // Morph the play triangle into the pause bars by blending
                    // their cached signed-distance fields.
                    self.icons.draw_morph(
                        &mut self.pix,
                        Icon::Play,
                        Icon::Pause,
                        media.play_progress,
                        cx - self.ox,
                        cy - self.oy,
                        control.size,
                        color.scale_alpha(a),
                        self.clip,
                    );
                } else {
                    self.icon(
                        control.glyph,
                        cx,
                        cy,
                        control.size,
                        color.scale_alpha(a),
                        weight,
                    );
                }
            } else {
                if control.hovered && control.enabled {
                    self.fill_rect(
                        Rect::new(cx - 17.0, cy - 17.0, 34.0, 34.0),
                        17.0,
                        theme.hover().scale_alpha(a),
                    );
                }
                let color = if control.enabled {
                    theme.on_surface
                } else {
                    theme.on_surface.scale_alpha(0.55)
                };
                let weight = if !control.enabled {
                    WEIGHT_LIGHT
                } else if control.hovered {
                    WEIGHT_BOLD
                } else {
                    WEIGHT_REGULAR
                };
                self.icon(
                    control.glyph,
                    cx,
                    cy,
                    control.size,
                    color.scale_alpha(a),
                    weight,
                );
            }
        }
    }

    fn draw_shared_icon(&mut self, layout: &Layout) {
        let Some(icon) = &layout.shared_icon else {
            return;
        };
        if icon.alpha <= 0.001 || icon.size <= 0.0 {
            return;
        }
        let theme = self.theme;
        let p = icon.progress.clamp(0.0, 1.0);
        let search_color = if icon.search_primary {
            theme.primary
        } else {
            theme.on_surface_variant
        };
        let volume_color = if icon.muted {
            theme.on_surface_variant
        } else {
            theme.on_secondary_container
        };
        let base = search_color.lerp(volume_color, p);
        let color = base.scale_alpha(icon.alpha);
        self.icons.draw_search_volume_morph(
            &mut self.pix,
            p,
            icon.volume_icon,
            icon.volume_level,
            icon.cx - self.ox,
            icon.cy - self.oy,
            icon.size,
            color,
            self.clip,
        );
    }

    fn draw_launcher_cell(&mut self, cell: &EmojiCellLayout, a: f32) {
        let mut rect = cell.rect;
        rect.y += cell.slide_y;
        let theme = self.theme;
        let cx = rect.x + rect.w / 2.0;
        let cy = rect.y + rect.h / 2.0;
        let color = if cell.selected {
            theme.primary
        } else {
            theme.on_surface
        };
        self.text_emoji_center(&cell.emoji, cx, cy, 28.0, color, a);
    }

    fn draw_launcher(&mut self, layout: &Layout) {
        let Some(launcher) = &layout.launcher else {
            return;
        };
        let theme = self.theme;
        let field = launcher.search_rect;
        let search_alpha = (1.0 - layout.control_morph).clamp(0.0, 1.0);
        // M3 filled search bar with a leading affordance. During the
        // launcher <-> hover morph it shares its rect/radius with the volume
        // card and cross-fades its content.
        let radius = (SEARCH_FIELD_HEIGHT * 0.5)
            + (CARD_RADIUS - SEARCH_FIELD_HEIGHT * 0.5) * layout.control_morph;
        // Result rows fade in slightly behind the morphing search field.
        // Painting them first keeps the shared field above the rows while it
        // travels between the launcher and hover positions.
        let reveal = launcher.reveal.clamp(0.0, 1.0);
        if reveal > 0.001 {
            let saved = self.clip;
            if let Some(list_clip) = self.clip_to(launcher.list_rect) {
                self.set_clip(Some(list_clip));
                if let Some(mut highlight) = launcher.highlight {
                    let slide_y = launcher
                        .rows
                        .iter()
                        .find(|row| row.selected)
                        .map(|row| row.slide_y)
                        .or_else(|| {
                            launcher
                                .emoji_grid
                                .iter()
                                .find(|cell| cell.selected)
                                .map(|cell| cell.slide_y)
                        })
                        .unwrap_or(launcher.content_offset);
                    highlight.y += slide_y;
                    let list = launcher.list_rect;
                    highlight.w = highlight.w.clamp(0.0, list.w);
                    highlight.h = highlight.h.clamp(0.0, list.h);
                    highlight.y = highlight.y.clamp(
                        list.y,
                        (list.y + list.h - highlight.h).max(list.y),
                    );
                    highlight.x = highlight.x.clamp(
                        list.x,
                        (list.x + list.w - highlight.w).max(list.x),
                    );
                    self.fill_rect(
                        highlight,
                        launcher.highlight_radius,
                        theme.secondary_container.scale_alpha(reveal),
                    );
                }
                for row in &launcher.outgoing_rows {
                    if row.alpha > 0.001 {
                        self.draw_launcher_row(row, row.alpha);
                    }
                }
                for row in &launcher.rows {
                    if row.alpha > 0.001 {
                        self.draw_launcher_row(row, row.alpha);
                    }
                }
                for cell in &launcher.outgoing_emoji {
                    let a = cell.alpha.clamp(0.0, 1.0);
                    if a > 0.001 {
                        self.draw_launcher_cell(cell, a);
                    }
                }
                for cell in &launcher.emoji_grid {
                    let a = cell.alpha.clamp(0.0, 1.0);
                    if a > 0.001 {
                        self.draw_launcher_cell(cell, a);
                    }
                }
                if let Some(thumb) = launcher.scroll_thumb {
                    self.fill_rect(
                        thumb,
                        thumb.w / 2.0,
                        theme.outline.scale_alpha(0.65 * reveal),
                    );
                }
                self.set_clip(saved);
            }
            if let Some((text, rect)) = &launcher.empty_hint {
                self.text_center(
                    text,
                    rect.x + rect.w / 2.0,
                    rect.y + rect.h / 2.0,
                    14.0,
                    theme.on_surface_variant.scale_alpha(reveal),
                    false,
                );
            }
        }
        if search_alpha > 0.001 {
            self.fill_rect(field, radius, theme.card().scale_alpha(search_alpha));
            if layout.shared_icon.is_none() {
                if let Some((icon, rect, primary)) = &launcher.glyph {
                    let color = if *primary {
                        theme.primary
                    } else {
                        theme.on_surface_variant
                    };
                    self.icon(
                        *icon,
                        rect.x + rect.w / 2.0,
                        rect.y + rect.h / 2.0,
                        18.0,
                        color.scale_alpha(search_alpha),
                        if *primary { WEIGHT_MEDIUM } else { WEIGHT_REGULAR },
                    );
                }
            }
            if let Some(query_clip) = self.clip_to(launcher.query_clip) {
                let saved = self.clip;
                self.set_clip(Some(query_clip));
                let origin = launcher.query_origin_x;
                let top = launcher.query_top;
                if launcher.query.is_empty() {
                    self.text(
                        &launcher.placeholder,
                        origin,
                        top,
                        SEARCH_TEXT_PX,
                        theme.on_surface_variant.scale_alpha(search_alpha),
                        false,
                    );
                } else {
                    let line_h = self.fonts.line_height(SEARCH_TEXT_PX, true);
                    if let Some((a, b)) = launcher.selection_range {
                        let x0 = origin
                            + self
                                .fonts
                                .measure(&launcher.query[..a], SEARCH_TEXT_PX, true);
                        let x1 = origin
                            + self
                                .fonts
                                .measure(&launcher.query[..b], SEARCH_TEXT_PX, true);
                        self.fill_rect(
                            Rect::new(x0, top, x1 - x0, line_h),
                            4.0,
                            theme.primary.scale_alpha(search_alpha),
                        );
                        if a > 0 {
                            self.text(
                                &launcher.query[..a],
                                origin,
                                top,
                                SEARCH_TEXT_PX,
                                theme.on_surface.scale_alpha(search_alpha),
                                true,
                            );
                        }
                        self.text(
                            &launcher.query[a..b],
                            x0,
                            top,
                            SEARCH_TEXT_PX,
                            theme.on_primary.scale_alpha(search_alpha),
                            true,
                        );
                        if b < launcher.query.len() {
                            self.text(
                                &launcher.query[b..],
                                x1,
                                top,
                                SEARCH_TEXT_PX,
                                theme.on_surface.scale_alpha(search_alpha),
                                true,
                            );
                        }
                    } else {
                        self.text(
                            &launcher.query,
                            origin,
                            top,
                            SEARCH_TEXT_PX,
                            theme.on_surface.scale_alpha(search_alpha),
                            true,
                        );
                    }
                }
                if let Some(caret) = launcher.caret {
                    self.fill_rect(caret, 0.0, theme.primary.scale_alpha(search_alpha));
                }
                self.set_clip(saved);
            }
            if let Some((text, rect, valid)) = &launcher.calc {
                let lh = self.fonts.line_height(SEARCH_TEXT_PX, true);
                let color = if *valid {
                    theme.primary
                } else {
                    theme.on_surface_variant.scale_alpha(0.62)
                };
                self.text(
                    text,
                    rect.x,
                    rect.y + (rect.h - lh) / 2.0,
                    SEARCH_TEXT_PX,
                    color.scale_alpha(search_alpha),
                    true,
                );
            }
            if let Some((name, rect)) = &launcher.emoji_name {
                let lh = self.fonts.line_height(13.0, false);
                self.text_right(
                    name,
                    rect.right(),
                    rect.y + (rect.h - lh) / 2.0,
                    13.0,
                    theme.on_surface_variant.scale_alpha(search_alpha),
                    false,
                );
            }
        }
        if let Some((rect, glyph, icon)) = &launcher.splash {
            if let Some(icon) = icon {
                if let Some(img) = self.images.image(icon, 256) {
                    let r = self.local(*rect);
                    images::draw_image(
                        &mut self.pix,
                        &img,
                        (r.x, r.y, r.w, r.h),
                        CARD_RADIUS,
                        1.0,
                        self.clip,
                    );
                }
            } else if let Some(glyph) = glyph {
                self.icon(
                    *glyph,
                    rect.x + rect.w / 2.0,
                    rect.y + rect.h / 2.0,
                    rect.w * 0.58,
                    theme.primary,
                    WEIGHT_SPLASH,
                );
            }
        }
    }

    fn draw_launcher_row(&mut self, row: &RowLayout, alpha: f32) {
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha <= 0.001 {
            return;
        }
        let theme = self.theme;
        let mut rect = row.rect;
        rect.y += row.slide_y;
        let mut icon_rect = row.icon_rect;
        icon_rect.y += row.slide_y;
        let mut drew = false;
        if let Some(icon) = &row.icon {
            let target = if row.image { 112 } else { 28 };
            let img = if row.image {
                self.images.image(icon, target)
            } else {
                // App icons are preloaded/refreshed asynchronously; never
                // clobber a frame with a synchronous icon decode.
                self.images.cached_image(icon, target)
            };
            if let Some(img) = img {
                let r = self.local(icon_rect);
                if row.image {
                    images::draw_image_cover(
                        &mut self.pix,
                        &img,
                        (r.x, r.y, r.w, r.h),
                        8.0,
                        alpha,
                        self.clip,
                    );
                } else {
                    images::draw_image(
                        &mut self.pix,
                        &img,
                        (r.x, r.y, r.w, r.h),
                        0.0,
                        alpha,
                        self.clip,
                    );
                }
                drew = true;
            }
        }
        if !drew {
            let color = if row.confirming || row.selected {
                theme.primary
            } else {
                theme.on_surface
            }
            .scale_alpha(alpha);
            match &row.glyph {
                EntryIcon::Emoji(emoji) => {
                    self.text_emoji_center(
                        emoji,
                        icon_rect.x + icon_rect.w / 2.0,
                        icon_rect.y + icon_rect.h / 2.0,
                        32.0,
                        color,
                        alpha,
                    );
                }
                EntryIcon::Svg(icon) => {
                    let weight = if row.confirming || row.selected {
                        WEIGHT_MEDIUM
                    } else {
                        WEIGHT_REGULAR
                    };
                    self.icon(
                        *icon,
                        icon_rect.x + icon_rect.w / 2.0,
                        icon_rect.y + icon_rect.h / 2.0,
                        if row.image { 22.0 } else { 18.0 },
                        color,
                        weight,
                    );
                }
            }
        }
        let text_x = icon_rect.right() + 12.0;
        let delete_reserve = row.delete.map(|d| d.w + 8.0).unwrap_or(0.0);
        let text_w = (rect.right() - 12.0 - delete_reserve - text_x).max(10.0);
        let title_h = self.fonts.line_height(16.0, true);
        let label_h = self.fonts.line_height(13.0, false);
        let total = title_h + 4.0 + if row.generic.is_empty() { 0.0 } else { label_h };
        let mut y = rect.y + (rect.h - total) / 2.0;
        self.text_clipped(
            &row.name,
            text_x,
            y,
            text_w,
            16.0,
            if row.selected {
                theme.primary
            } else {
                theme.on_surface
            }
            .scale_alpha(alpha),
            true,
        );
        y += title_h + 4.0;
        if !row.generic.is_empty() {
            let color = if row.confirming {
                theme.primary
            } else {
                theme.on_surface_variant
            };
            self.text_clipped(
                &row.generic,
                text_x,
                y,
                text_w,
                13.0,
                color.scale_alpha(alpha),
                false,
            );
        }
        if let Some(del) = row.delete {
            if row.delete_hover {
                self.fill_rect(del, del.w / 2.0, theme.hover().scale_alpha(alpha));
            }
            let color = if row.delete_hover {
                theme.error
            } else {
                theme.on_surface_variant
            };
            self.icon(
                Icon::Trash,
                del.x + del.w / 2.0,
                del.y + del.h / 2.0,
                13.0,
                color.scale_alpha(alpha),
                if row.delete_hover {
                    WEIGHT_BOLD
                } else {
                    WEIGHT_LIGHT
                },
            );
        }
    }

    fn draw_tray_menu(&mut self, layout: &Layout) {
        let Some(menu) = &layout.tray_menu else {
            return;
        };
        let theme = self.theme;
        let saved = self.clip;
        let Some(menu_clip) = self.clip_to(menu.rect) else {
            return;
        };
        self.set_clip(Some(menu_clip));
        // M3 menu surface: a tonal card one step above the island.
        self.fill_rect(menu.rect, CARD_RADIUS, theme.card());
        for row in &menu.rows {
            let alpha = row.alpha.clamp(0.0, 1.0);
            if alpha <= 0.001 {
                continue;
            }
            if row.separator {
                self.fill_rect(
                    Rect::new(
                        row.rect.x + 12.0,
                        row.rect.y + row.rect.h / 2.0,
                        (row.rect.w - 24.0).max(1.0),
                        1.0,
                    ),
                    0.0,
                    theme.outline_variant.scale_alpha(alpha),
                );
                continue;
            }
            if row.hovered {
                let r = Rect::new(
                    row.rect.x + 4.0,
                    row.rect.y,
                    (row.rect.w - 8.0).max(1.0),
                    row.rect.h,
                );
                self.list_row_chrome(r, CARD_RADIUS, 4.0, false, true, alpha);
            }
            let indent = row.depth as f32 * 12.0;
            let lead = Rect::new(
                row.rect.x + 10.0 + indent,
                row.rect.y + (row.rect.h - 16.0) / 2.0,
                16.0,
                16.0,
            );
            let state_alpha = alpha * if row.enabled { 1.0 } else { 0.38 };
            if row.checkable {
                // Checkbox / radio control: unchecked outline, checked or
                // partial primary icon. Respect the app's toggle-type.
                let (icon, color, weight) = if row.radio {
                    (
                        if row.checked { Icon::RadioChecked } else { Icon::Radio },
                        if row.checked { theme.primary } else { theme.on_surface_variant },
                        if row.checked { WEIGHT_MEDIUM } else { WEIGHT_LIGHT },
                    )
                } else if row.partial {
                    (Icon::CheckboxPartial, theme.primary, WEIGHT_MEDIUM)
                } else if row.checked {
                    (Icon::CheckboxChecked, theme.primary, WEIGHT_MEDIUM)
                } else {
                    (Icon::Checkbox, theme.on_surface_variant, WEIGHT_LIGHT)
                };
                self.icon(
                    icon,
                    lead.x + lead.w / 2.0,
                    lead.y + lead.h / 2.0,
                    14.0,
                    color.scale_alpha(state_alpha),
                    weight,
                );
            } else if let Some(icon) = &row.icon {
                self.app_icon(icon, lead, 16, state_alpha);
            }
            // Missing icons still leave the label on the same indented grid;
            // never invent an icon or separator for the owning app.
            let text_x = lead.right() + 8.0;
            let chevron_x = row.rect.right() - 12.0;
            let text_right = row.rect.right() - 10.0 - if row.submenu { 20.0 } else { 0.0 };
            let text_w = (text_right - text_x).max(10.0);
            self.text_clipped(
                &row.label,
                text_x,
                row.rect.y + (row.rect.h - self.fonts.line_height(16.0, true)) / 2.0,
                text_w,
                16.0,
                (if row.enabled {
                    theme.on_surface
                } else {
                    theme.on_surface.scale_alpha(0.55)
                })
                .scale_alpha(alpha),
                true,
            );
            if row.submenu {
                self.icon(
                    Icon::ChevronRight,
                    chevron_x,
                    row.rect.y + row.rect.h / 2.0,
                    13.0,
                    theme.on_surface_variant.scale_alpha(state_alpha),
                    WEIGHT_LIGHT,
                );
            }
        }
        self.set_clip(saved);
    }

    fn draw_wallpaper(&mut self, layout: &Layout) {
        let Some(wallpaper) = &layout.wallpaper else {
            return;
        };
        let theme = self.theme;
        let reveal = layout.wallpaper_reveal.clamp(0.0, 1.0);
        let saved = self.clip;
        // Visible card strip clipped to a rounded rectangle so the peeking
        // left/right wallpapers get rounded outer corners instead of square
        // cuts at the viewport edge.
        let card_strip = Rect::new(
            wallpaper.viewport.x,
            wallpaper.highlight.y,
            wallpaper.viewport.w,
            wallpaper.highlight.h,
        );
        let rounded = self.local(card_strip);
        let round_clip = (
            rounded.x,
            rounded.y,
            rounded.w,
            rounded.h,
            crate::state::WALLPAPER_RADIUS,
        );
        if let Some(clip) = self.clip_to(wallpaper.viewport) {
            self.set_clip(Some(clip));
            for card in &wallpaper.cards {
                let a = card.alpha.clamp(0.0, 1.0);
                if a <= 0.001 {
                    continue;
                }
                if let Some(img) =
                    self.images
                        .cached_image(&card.path, crate::wallpaper::THUMB_TARGET)
                {
                    let r = self.local(card.rect);
                    self.images.draw_cover_rounded_cached(
                        &mut self.pix,
                        &img,
                        (r.x, r.y, r.w, r.h),
                        WALLPAPER_RADIUS,
                        a,
                        self.clip,
                        Some(round_clip),
                    );
                    const DOT: f32 = 14.0;
                    const GAP: f32 = 8.0;
                    const MAX_DOTS: f32 = 7.0;
                    let dock_h = DOT + GAP * 2.0;
                    let max_dock_w = MAX_DOTS * DOT + (MAX_DOTS - 1.0) * GAP + GAP * 2.0;
                    let dock_max = Rect::new(
                        r.x + (r.w - max_dock_w) / 2.0,
                        r.y + r.h - GAP - dock_h,
                        max_dock_w,
                        dock_h,
                    );
                    let dock_visible = self.clip.is_none_or(|(cl, ct, cr, cb)| {
                        dock_max.x < cr
                            && dock_max.x + dock_max.w > cl
                            && dock_max.y < cb
                            && dock_max.y + dock_max.h > ct
                    });
                    // Peeking side cards keep their palette dock off-screen
                    // until they slide toward the centre. Their on-demand
                    // extraction is unnecessary while the dock cannot be seen.
                    if dock_visible {
                        if let Some(palette) = crate::palette::extract(&img) {
                            let count = palette.len() as f32;
                            let dots_w = count * DOT + (count - 1.0).max(0.0) * GAP;
                            let dock_w = dots_w + GAP * 2.0;
                            let dock = Rect::new(
                                card.rect.x + (card.rect.w - dock_w) / 2.0,
                                card.rect.y + card.rect.h - GAP - dock_h,
                                dock_w,
                                dock_h,
                            );
                            self.fill_rect(dock, dock_h / 2.0, theme.pill().scale_alpha(a));
                            let left = dock.x + GAP;
                            let cy = dock.y + dock.h / 2.0;
                            for (i, color) in palette.iter().enumerate() {
                                let x = left + i as f32 * (DOT + GAP);
                                self.fill_rect(
                                    Rect::new(x, cy - DOT / 2.0, DOT, DOT),
                                    DOT / 2.0,
                                    color.scale_alpha(a),
                                );
                            }
                        }
                    }
                } else {
                    self.fill_rect(
                        card.rect,
                        WALLPAPER_RADIUS,
                        theme.surface_container_highest.scale_alpha(a),
                    );
                }
            }
            // Draw the selection ring slightly outside the wallpaper so it
            // frames the image instead of overlapping its edges.
            let focus = wallpaper.highlight;
            let outer = crate::state::WALLPAPER_RING_GAP
                + crate::state::WALLPAPER_RING_WIDTH;
            let r = self.local(Rect::new(
                focus.x - outer,
                focus.y - outer,
                focus.w + 2.0 * outer,
                focus.h + 2.0 * outer,
            ));
            images::stroke_rounded_clipped(
                &mut self.pix,
                r.x,
                r.y,
                r.w,
                r.h,
                WALLPAPER_RADIUS + outer,
                crate::state::WALLPAPER_RING_WIDTH,
                theme.primary.scale_alpha(reveal),
                self.clip,
            );
        }
        self.set_clip(saved);
        if wallpaper.empty && reveal > 0.001 {
            self.text_center(
                "No wallpapers in ~/Pictures/Wallpapers",
                wallpaper.viewport.x + wallpaper.viewport.w / 2.0,
                wallpaper.viewport.y + wallpaper.viewport.h / 2.0,
                14.0,
                theme.on_surface_variant.scale_alpha(reveal),
                false,
            );
        }
    }

    fn draw_hero(&mut self, layout: &Layout) {
        let Some((rect, radius, dim)) = layout.hero else {
            return;
        };
        let theme = self.theme;
        let mut drew = false;
        if let Some(img) = &layout.hero_image {
            let r = self.local(rect);
            self.images.draw_cover_dim_cached(
                &mut self.pix,
                img,
                (r.x, r.y, r.w, r.h),
                radius,
                1.0,
                self.clip,
                dim,
            );
            drew = true;
        }
        if !drew {
            self.fill_rect(rect, radius, theme.card());
            self.icon(
                Icon::Music,
                rect.x + rect.w / 2.0,
                rect.y + rect.h / 2.0,
                (rect.h * 0.38).round().max(10.0),
                theme.on_surface_variant,
                WEIGHT_REGULAR,
            );
        }
    }

    fn draw_media_close(&mut self, layout: &Layout) {
        let (rect, hover, alpha) = if let Some((rect, hover)) = &layout.media_close {
            (*rect, *hover, layout.media_reveal)
        } else if let Some((rect, hover)) = &layout.wallpaper_close {
            (*rect, *hover, layout.wallpaper_reveal)
        } else {
            return;
        };
        let alpha = alpha.clamp(0.0, 1.0);
        let theme = self.theme;
        let radius = rect.w / 2.0;
        self.fill_rect(
            rect,
            radius,
            theme.secondary_container.scale_alpha(alpha),
        );
        if hover {
            self.fill_rect(rect, radius, theme.hover().scale_alpha(alpha));
        }
        self.icon(
            Icon::Close,
            rect.x + rect.w / 2.0,
            rect.y + rect.h / 2.0,
            14.0,
            theme.on_secondary_container.scale_alpha(alpha),
            if hover { WEIGHT_MEDIUM } else { WEIGHT_LIGHT },
        );
    }
}

fn draw_osd(full: &mut PixmapMut, rect: &Rect, text: &str, reveal: f32, theme: &Theme, fonts: &mut FontSet) {
    let alpha = reveal.clamp(0.0, 1.0);
    // M3 inverse-surface snackbar.
    images::fill_rounded(
        full,
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        RADIUS,
        theme.inverse_surface.scale_alpha(alpha),
    );
    let w = fonts.measure(text, OSD_PX, true);
    let lh = fonts.line_height(OSD_PX, true);
    fonts.draw_text(
        full,
        text,
        rect.x + (rect.w - w) / 2.0,
        rect.y + (rect.h - lh) / 2.0,
        OSD_PX,
        theme.inverse_on_surface.scale_alpha(alpha),
        true,
    );
}
