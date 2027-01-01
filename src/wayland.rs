use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use calloop::EventLoop;
use calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{
            CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer,
        },
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_region, wl_seat, wl_shm, wl_surface},
    Connection, Dispatch, Proxy, QueueHandle,
};

use crate::config::Config;
use crate::state::{Action, Layout, Rect, Shell};
use crate::{render, AppEvent};

pub struct App {
    gl: Option<crate::gl::Gl>,
    gl_failed: bool,
    frame_pending: bool,
    frame_at: Instant,
    frame_cb_at: Option<Instant>,
    /// Bounds painted by the last frame that was actually committed. Used to
    /// damage the union of the old and new content so the compositor only
    /// uploads the changing part of the layer.
    last_bounds: Option<render::Bounds>,
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    shm: Shm,
    layer: Option<LayerSurface>,
    pool: SlotPool,
    qh: QueueHandle<App>,
    pub shell: Shell,
    configured: bool,
    width: u32,
    height: u32,
    pointer: Option<ThemedPointer<()>>,
    cursor_icon: Option<CursorIcon>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    loop_handle: calloop::LoopHandle<'static, App>,
    last_input: Option<Rect>,
    last_keyboard: Option<KeyboardInteractivity>,
}

impl App {
    fn layer(&self) -> &LayerSurface {
        self.layer
            .as_ref()
            .expect("layer surface must be created before the event loop starts")
    }

    fn draw(&mut self) {
        if crate::env_cached!("HALO_DEBUG").is_some() {
            use std::sync::atomic::{AtomicU64, Ordering};
            static FRAMES: AtomicU64 = AtomicU64::new(0);
            let frame = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
            if frame % 60 == 1 {
                eprintln!("halo: draw frame {frame}");
            }
        }
        {
            use std::sync::atomic::{AtomicBool, Ordering};
            static TRIMMED: AtomicBool = AtomicBool::new(false);
            if !TRIMMED.swap(true, Ordering::Relaxed) {
                unsafe { libc::malloc_trim(0); }
            }
        }
        let dbg = crate::env_cached!("HALO_DEBUG").is_some();
        let t0 = Instant::now();
        let now = Instant::now();
        let layout = self.shell.layout(now);
        if dbg { eprintln!("halo: layout {:?}", t0.elapsed()); }
        let width = self.width.max(1);
        let height = self.height.max(1);
        let new_bounds = render::painted_bounds(&layout, width as i32, height as i32);
        let damage = match self.last_bounds {
            Some(old) => render::union_bounds(old, new_bounds),
            None => (0, 0, width as i32, height as i32),
        };
        self.update_input_region(&layout);
        self.update_keyboard_interactivity();
        let surface = self.layer().wl_surface().clone();

        if self.gl.is_some() {
            let mut pixmap = tiny_skia::Pixmap::new(width, height)
                .unwrap_or_else(|| tiny_skia::Pixmap::new(1, 1).unwrap());
            {
                let mut full = pixmap.as_mut();
                render::draw(&mut self.shell, &layout, &mut full, damage);
            }
            if dbg { eprintln!("halo: render {:?}", t0.elapsed()); }
            dump_frame(&pixmap, width, height);
            if let Some(gl) = self.gl.as_mut() {
                gl.resize(width, height);
                gl.render(pixmap.data());
                // Ask for the next frame before the swap, which commits. This
                // makes animation pacing follow the compositor instead of a
                // free-running timer.
                surface.frame(&self.qh, FrameCallbackData(surface.clone()));
                self.frame_pending = true;
                self.frame_at = Instant::now();
                if let Err(err) = gl.swap() {
                    eprintln!("halo: {err}; falling back to SHM");
                    self.gl = None;
                    self.frame_pending = false;
                    // Force a full-damage SHM frame after the GL surface.
                    self.last_bounds = None;
                } else {
                    self.last_bounds = Some(new_bounds);
                }
            }
            if dbg { eprintln!("halo: gpu commit {:?}", t0.elapsed()); }
            return;
        }

        let stride = width as i32 * 4;
        // ABGR8888 is byte-order RGBA on little-endian hosts, which is exactly
        // tiny-skia's premultiplied output: the frame can be rasterised
        // straight into the compositor buffer with no channel swap or copy.
        let Ok((buffer, canvas)) = self.pool.create_buffer(
            width as i32,
            height as i32,
            stride,
            wl_shm::Format::Abgr8888,
        ) else {
            eprintln!("halo: could not create shm buffer");
            return;
        };
        let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(canvas, width, height) else {
            eprintln!("halo: bad shm buffer size");
            return;
        };
        render::draw(&mut self.shell, &layout, &mut pixmap, damage);
        if dbg { eprintln!("halo: render {:?}", t0.elapsed()); }
        if let Some(path) = crate::env_cached!("HALO_DUMP") {
            if let Some(mut copy) = tiny_skia::Pixmap::new(width, height) {
                copy.data_mut().copy_from_slice(pixmap.data_mut());
                let _ = copy.save_png(path);
            }
        }
        drop(pixmap);
        let (dx, dy, dx1, dy1) = damage;
        if dx1 > dx && dy1 > dy {
            surface.damage_buffer(dx, dy, dx1 - dx, dy1 - dy);
        }
        if crate::env_cached!("HALO_DAMAGE_TRACE").is_some() {
            eprintln!(
                "halo: damage {}x{} at {},{} ({} px)",
                dx1 - dx,
                dy1 - dy,
                dx,
                dy,
                (dx1 - dx) as i64 * (dy1 - dy) as i64
            );
        }
        surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        self.frame_pending = true;
        self.frame_at = Instant::now();
        if buffer.attach_to(&surface).is_ok() {
            self.layer().commit();
            self.last_bounds = Some(new_bounds);
        }
        if dbg { eprintln!("halo: commit {:?}", t0.elapsed()); }
    }

    /// Draw immediately when input or IPC arrived, unless a compositor frame
    /// is already in flight. Frame callbacks then take over for animations.
    fn present_now(&mut self) {
        if !self.configured || self.frame_pending {
            return;
        }
        let now = Instant::now();
        if self.shell.tick(now) {
            self.draw();
        }
    }

    fn init_gl(&mut self, conn: &Connection) {
        if self.gl.is_some() || self.gl_failed {
            return;
        }
        // wl_shm is the default: compositing the layer through EGL pulls in the
        // NVIDIA driver stack (libLLVM + libnvidia-gpucomp + gallium, ~200 MB
        // RSS) for a UI that only redraws on input. Frame pacing is identical
        // because both paths are driven by wl_surface.frame callbacks.
        // Set HALO_GPU=1 to opt back into the GL uploader.
        if crate::env_cached!("HALO_SHM").is_some() || crate::env_cached!("HALO_GPU").is_none() {
            self.gl_failed = true;
            if crate::env_cached!("HALO_DEBUG").is_some() {
                eprintln!("halo: using wl_shm (HALO_GPU not set)");
            }
            return;
        }
        let surface = self.layer().wl_surface().id();
        match crate::gl::Gl::new(conn, surface, self.width, self.height) {
            Ok(gl) => {
                eprintln!("halo: GPU renderer ready (EGL/GLES2)");
                self.gl = Some(gl);
            }
            Err(err) => {
                self.gl_failed = true;
                eprintln!("halo: GPU unavailable ({err}); using SHM");
            }
        }
    }

    fn update_input_region(&mut self, layout: &Layout) {
        let pill = layout.pill;
        if self.last_input == Some(pill) {
            return;
        }
        self.last_input = Some(pill);
        if crate::env_cached!("HALO_DEBUG").is_some() {
            eprintln!("halo: input region {:.0},{:.0} {:.0}x{:.0}", pill.x, pill.y, pill.w, pill.h);
        }
        let region = self.compositor.wl_compositor().create_region(&self.qh, ());
        // Match the drawn rounded silhouette so the transparent corner pixels
        // outside the island pass pointer input through to the windows below.
        for (x, y, w, h) in crate::state::rounded_region_spans(pill, crate::state::RADIUS) {
            region.add(x, y, w, h);
        }
        self.layer().wl_surface().set_input_region(Some(&region));
        region.destroy();
    }

    fn update_keyboard_interactivity(&mut self) {
        // Any open panel is modal for keyboard purposes: it must receive
        // Escape/arrow keys immediately, even when opened programmatically
        // (IPC or a keybinding) rather than by clicking the surface. OnDemand
        // only grants focus after a click, which left the media panel unable
        // to handle Escape until it was clicked once.
        let value = match self.shell.surface {
            crate::state::Surface::None => KeyboardInteractivity::None,
            _ => KeyboardInteractivity::Exclusive,
        };
        if self.last_keyboard != Some(value) {
            self.last_keyboard = Some(value);
            self.layer().set_keyboard_interactivity(value);
        }
    }
    fn update_cursor(&mut self, conn: &Connection, icon: CursorIcon) {
        if self.cursor_icon == Some(icon) {
            return;
        }
        if let Some(pointer) = &self.pointer {
            match pointer.set_cursor(conn, icon) {
                Ok(()) => {
                    self.cursor_icon = Some(icon);
                    if crate::env_cached!("HALO_DEBUG").is_some() {
                        eprintln!("halo: cursor -> {icon:?}");
                    }
                }
                Err(err) => {
                    if crate::env_cached!("HALO_DEBUG").is_some() {
                        eprintln!("halo: cursor {icon:?} failed: {err:?}");
                    }
                }
            }
        }
    }
}

/// Qt sets PointingHand on every clickable area and an I-beam in text inputs.
/// `Bar` is the empty strip and keeps the default arrow.
fn cursor_for(action: Option<Action>) -> CursorIcon {
    match action {
        Some(Action::LauncherInput) => CursorIcon::Text,
        Some(Action::Bar) | None => CursorIcon::Default,
        Some(_) => CursorIcon::Pointer,
    }
}


fn dump_frame(pixmap: &tiny_skia::Pixmap, _width: u32, _height: u32) {
    if let Some(path) = crate::env_cached!("HALO_DUMP") {
        let _ = pixmap.save_png(path);
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        if crate::env_cached!("HALO_DEBUG").is_some() && self.frame_pending {
            use std::sync::atomic::{AtomicU64, Ordering};
            static CALLBACKS: AtomicU64 = AtomicU64::new(0);
            let n = CALLBACKS.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 60 == 1 {
                eprintln!("halo: frame callback {n}");
            }
        }
        self.frame_pending = false;
        let now = Instant::now();
        if crate::env_cached!("HALO_FRAME_TRACE").is_some() {
            let interval = self.frame_cb_at.map(|t| now.duration_since(t));
            eprintln!(
                "halo: frame-cb interval={} latency={}",
                interval
                    .map(|d| format!("{:.2}ms", d.as_secs_f64() * 1e3))
                    .unwrap_or_else(|| "-".into()),
                now.duration_since(self.frame_at).as_secs_f64() * 1e3
            );
            self.frame_cb_at = Some(now);
        }
        if self.shell.tick(now) {
            self.draw();
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_output::WlOutput,
    ) {
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        std::process::exit(0);
    }

    fn configure(
        &mut self,
        conn: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        const MAX_DIM: u32 = 8192;
        // The layer is deliberately allocated at the configured maximum size
        // for its whole lifetime; the island is drawn and animated inside this
        // fixed buffer. Ignore compositor-suggested sizes (but still clamp them
        // when logging) instead of resizing the layer mid-session.
        let suggested = (
            configure.new_size.0.min(MAX_DIM),
            configure.new_size.1.min(MAX_DIM),
        );
        if (suggested.0 != 0 && suggested.0 != self.width)
            || (suggested.1 != 0 && suggested.1 != self.height)
        {
            if crate::env_cached!("HALO_DEBUG").is_some() {
                eprintln!(
                    "halo: ignoring configure size {}x{}, keeping fixed {}x{}",
                    suggested.0, suggested.1, self.width, self.height
                );
            }
        }
        let first = !self.configured;
        self.configured = true;
        eprintln!("halo: configure {}x{} first={first}", self.width, self.height);
        self.init_gl(conn);
        if let Some(gl) = self.gl.as_mut() {
            gl.resize(self.width, self.height);
        }
        if first {
            self.draw();
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if crate::env_cached!("HALO_DEBUG").is_some() {
            eprintln!("halo: seat capability {capability:?}");
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            let cursor_surface = self.compositor.create_surface(qh);
            match self.seat_state.get_pointer_with_theme::<_, ()>(
                qh,
                &seat,
                self.shm.wl_shm(),
                cursor_surface,
                ThemeSpec::default(),
            ) {
                Ok(pointer) => self.pointer = Some(pointer),
                Err(err) => eprintln!("halo: could not get pointer ({err})"),
            }
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            let handle = self.loop_handle.clone();
            match self.seat_state.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                handle,
                Box::new(|app: &mut App, _: &wl_keyboard::WlKeyboard, event: KeyEvent| {
                    app.shell
                        .key_press(event.keysym, event.utf8.as_deref(), Instant::now());
                    app.present_now();
                }),
            ) {
                Ok(keyboard) => self.keyboard = Some(keyboard),
                Err(err) => eprintln!("halo: could not get keyboard ({err})"),
            }
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            if let Some(pointer) = self.pointer.take() {
                pointer.pointer().release();
            }
            self.cursor_icon = None;
        }
        if capability == Capability::Keyboard {
            if let Some(keyboard) = self.keyboard.take() {
                keyboard.release();
            }
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        let now = Instant::now();
        self.shell.key_press(event.keysym, event.utf8.as_deref(), now);
        self.present_now();
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        let now = Instant::now();
        self.shell.key_press(event.keysym, event.utf8.as_deref(), now);
        self.present_now();
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.shell.set_modifiers(modifiers);
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        conn: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        if crate::env_cached!("HALO_DEBUG").is_some() {
            eprintln!("halo: pointer frame {} events", events.len());
        }
        let mut entered = false;
        for event in events {
            if crate::env_cached!("HALO_DEBUG").is_some() {
                eprintln!("halo: pointer event {:?} on {}", event.kind, &event.surface == self.layer().wl_surface());
            }
            if &event.surface != self.layer().wl_surface() {
                continue;
            }
            let (x, y) = (event.position.0 as f32, event.position.1 as f32);
            let now = Instant::now();
            match &event.kind {
                PointerEventKind::Enter { .. } => {
                    self.shell.pointer_enter(x, y);
                    // Seed hovered action for the cursor on the very first event.
                    self.shell.pointer_motion(x, y, now);
                    entered = true;
                }
                PointerEventKind::Leave { .. } => {
                    self.shell.pointer_leave(now);
                    self.cursor_icon = None;
                }
                PointerEventKind::Motion { .. } => self.shell.pointer_motion(x, y, now),
                PointerEventKind::Press { button, .. } => {
                    self.shell.pointer_button(x, y, *button, now)
                }
                PointerEventKind::Release { .. } => self.shell.pointer_release(now),
                PointerEventKind::Axis { vertical, .. } => {
                    let delta = if vertical.discrete != 0 {
                        -(vertical.discrete as f32)
                    } else {
                        -(vertical.absolute as f32)
                    };
                    if delta != 0.0 {
                        self.shell.pointer_axis(x, y, delta, now);
                    }
                }
            }
        }
        let icon = cursor_for(self.shell.hover_action);
        if entered {
            // wl_pointer.set_cursor must be re-sent with the new enter serial.
            self.cursor_icon = None;
        }
        self.update_cursor(conn, icon);
        self.present_now();
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl Dispatch<wl_region::WlRegion, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_region::WlRegion,
        _: <wl_region::WlRegion as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_registry!(App);
impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState, SeatState];
}
smithay_client_toolkit::delegate_dispatch2!(App);

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Config::load();
    if let Err(err) = crate::config::ensure_private_dir(&crate::config::state_dir()) {
        eprintln!("halo: could not secure state directory: {err}");
    }
    let conn = Connection::connect_to_env()?;
    let (globals, mut event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh)?;
    let layer_shell = LayerShell::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;

    let output_state = OutputState::new(&globals, &qh);

    let width = cfg.general.window_width as u32;
    let height = cfg.general.window_height as u32;
    // Reserve exactly the idle pill footprint; there is no painted shadow
    // outside it, so any extra reservation would leave dead space below the
    // island.
    let exclusive_zone = cfg.general.top_margin + cfg.general.bar_height;
    let pool_size = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .and_then(|bytes| bytes.checked_mul(2))
        .ok_or("window dimensions too large")?;
    let pool = SlotPool::new(pool_size, &shm)?;

    let (tx, rx) = calloop::channel::channel::<AppEvent>();
    // Take the IPC socket before creating any UI or D-Bus services. This also
    // makes a second launch exit cleanly instead of stacking another layer.
    crate::ipc::start(tx.clone())?;
    let notif = crate::start_services(tx.clone(), &cfg);

    let monitor = cfg.general.monitor.trim().to_string();
    let mut shell = Shell::new(cfg, tx.clone());
    shell.notif = Some(notif);

    let registry_state = RegistryState::new(&globals);
    let seat_state = SeatState::new(&globals, &qh);

    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    let mut app = App {
        gl: None,
        gl_failed: false,
        frame_pending: false,
        frame_at: Instant::now(),
        frame_cb_at: None,
        last_bounds: None,
        registry_state,
        seat_state,
        output_state,
        compositor,
        shm,
        layer: None,
        pool,
        qh,
        shell,
        configured: false,
        width,
        height,
        pointer: None,
        cursor_icon: None,
        keyboard: None,
        loop_handle: handle.clone(),
        last_input: None,
        last_keyboard: Some(KeyboardInteractivity::None),
    };

    // Dispatch initial output events so OutputState knows monitor names
    // before choosing the layer's target output. `Connection::roundtrip`
    // only waits for the server; it does not dispatch this event queue.
    event_queue.roundtrip(&mut app)?;

    let target_output = if monitor.is_empty() {
        None
    } else {
        app.output_state.outputs().find(|output| {
            app.output_state
                .info(output)
                .and_then(|info| info.name.clone())
                .as_deref()
                == Some(monitor.as_str())
        })
    };
    let surface = app.compositor.create_surface(&app.qh);
    let layer = layer_shell.create_layer_surface(
        &app.qh,
        surface,
        Layer::Top,
        Some("halo"),
        target_output.as_ref(),
    );
    layer.set_anchor(Anchor::TOP);
    layer.set_size(width, height);
    layer.set_margin(0, 0, 0, 0);
    layer.set_exclusive_zone(exclusive_zone);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer.commit();
    app.layer = Some(layer);

    WaylandSource::new(conn, event_queue).insert(handle.clone())?;

    if crate::env_cached!("HALO_DEBUG").is_some() {
        eprintln!("halo: wayland loop ready");
    }
    handle.insert_source(rx, |event, _, app: &mut App| {
        if crate::env_cached!("HALO_DEBUG").is_some() {
            use std::sync::atomic::{AtomicU64, Ordering};
            static EVENTS: AtomicU64 = AtomicU64::new(0);
            let n = EVENTS.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 120 == 1 {
                eprintln!("halo: app event {n}");
            }
        }
        if let calloop::channel::Event::Msg(event) = event {
            app.shell.handle(event, Instant::now());
            app.present_now();
        }
    })?;

    let timer = Timer::from_duration(Duration::from_millis(16));
    handle.insert_source(timer, |_, _, app: &mut App| {
        if crate::env_cached!("HALO_DEBUG").is_some() {
            use std::sync::atomic::{AtomicU64, Ordering};
            static TICKS: AtomicU64 = AtomicU64::new(0);
            let n = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 60 == 1 {
                eprintln!("halo: tick {n}");
            }
        }
        if app.configured {
            if app.frame_pending && app.frame_at.elapsed() > Duration::from_millis(100) {
                // A compositor can stop delivering frame callbacks (output
                // asleep, surface briefly occluded). Never let that freeze
                // the UI: retry with the timer-driven path.
                if crate::env_cached!("HALO_DEBUG").is_some() {
                    eprintln!("halo: frame callback late; retrying");
                }
                app.frame_pending = false;
            }
            if !app.frame_pending {
                let now = Instant::now();
                if app.shell.tick(now) {
                    app.draw();
                }
            }
        }
        // While a compositor frame callback is in flight it drives the next
        // frame at display rate; this timer is only a stall watchdog. When
        // idle, wake just for clock rollover or pending UI deadlines instead
        // of polling at 60 Hz forever.
        let delay = if !app.configured {
            Duration::from_millis(250)
        } else if app.frame_pending {
            Duration::from_millis(100)
        } else {
            app.shell.next_poll_delay(Instant::now())
        };
        TimeoutAction::ToDuration(delay)
    })?;

    event_loop.run(None, &mut app, |_| {})?;
    Ok(())
}
