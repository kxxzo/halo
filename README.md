# Halo

Rust reimplementation of the Quickshell island UI. The QML tree in
`~/.config/quickshell` is kept as the design reference; this crate is the live
shell.

## Build & run

```sh
cd ~/Repositories/Halo
cargo build --release
./target/release/halo --daemon
```

## Arch package

A `PKGBUILD` lives in the repo root. Build and install it with:

```sh
cd ~/Repositories/Halo
makepkg -si
```

This installs `/usr/bin/halo` (plus the README under `/usr/share/doc/halo`).
`halo` stores state in `~/.local/state/halo`.

## Configuration

`halo` reads `$XDG_CONFIG_HOME/halo/configuration.toml` (default
`~/.config/halo/configuration.toml`). On first start, if the file is missing,
a commented default configuration is written there automatically. Settings
cover panel geometry (`window_width`, `window_height`, `top_margin`,
`bar_height`, `monitor`), transparency and background blur (`blur`,
`transparency`; transparency is 0.0 opaque to 1.0 fully transparent and only
takes effect while `blur` is enabled), fonts, terminal and web-search command,
launcher width/list size/history, and notification width/history/preview
duration. The notification width also sets the shared compact pill width
(hover, notifications and tray; minimum 340) so those surfaces keep a stable
header. The media panel uses that compact width for wide artwork and shrinks
around taller artwork down to the same 340 px minimum; the launcher width is
the wide tier for the launcher and tools. See the generated file for every
option.

Hyprland autostarts the release binary (`modules/autostart.lua`). The layer
uses the `halo` namespace so the existing blur rule in `modules/skin.lua`
applies; the island is translucent by default (10% transparency, configurable in
`configuration.toml`) so that blur shows through.

## CLI / IPC

The binary acts as a client when given arguments; it talks to the daemon over
`$XDG_RUNTIME_DIR/halo.sock`.

```sh
halo launcher          # toggle launcher
halo notifications     # toggle notification centre
halo media             # toggle media panel
halo wallpaper         # toggle wallpaper switcher
halo close
halo volume up|down|mute|<0..1>
halo tray [index]      # open the tray item's dbusmenu
```

These replace the old `qs ipc call ...` bindings.

## Notes

- Launcher tools (`>`) include calculator, emoji, clipboard, shutdown and
  reboot. The standalone wallpaper switcher (`halo wallpaper`, bound to
  `SUPER + P`) shows images in `~/Pictures/Wallpapers` as a large
  center-focused carousel with parts of the previous and next wallpapers
  peeking in from both sides. Hover, click, the mouse wheel, or arrow keys
  change the centered wallpaper (previewing and applying it live), the current
  wallpaper from `~/.cache/current_wallpaper` starts centered, and Enter or a
  click closes the switcher after applying through `awww` across active
  outputs and regenerating the palette with `iris`.
- Palette reloads live from `~/.cache/iris/colors.json`; `bgs` is read from
  `~/.cache/iris/colors-quickshell.qml` (Qt `#AARRGGBB`).
- `vendor/fontdue` is patched to rasterize glyphs lazily. Upstream parses every
  glyph on load, which takes seconds and gigabytes for the 20 MB Maple Mono CJK
  font.
- Rasterisation is tiny-skia on the CPU, straight into the compositor's
  `wl_shm` buffer (`Abgr8888`, byte-order RGBA on little-endian, which matches
  tiny-skia's premultiplied output). There is no intermediate pixmap and no
  channel swap. Idle RSS is ~11.3 MB (~12.5 MB after opening the launcher or
  media panel); the
  optional EGL/GLES2 uploader (`HALO_GPU=1`, `src/gl.rs`) costs ~350 MB because
  it loads the NVIDIA compiler/LLVM stack, so it is opt-in and falls back to
  wl_shm on any failure.
- Font files are `mmap`ed read-only instead of copied into heap buffers
  (`vendor/fontdue` accepts a shared backing source), and fontdue builds its
  codepoint map lazily per glyph instead of tokenising all ~33k codepoints at
  load. That removed ~65 MB of font RSS. The mapping is split into 4 KB file
  pages (with alternating `MADV_DONTFORK` to stop VMA merging and large-folio
  readahead) so only touched pages become resident, and text measurement uses
  a cached `hmtx` advance lookup without parsing outlines. The default layer
  surface is 660×500 (widest panel + margin; the compositor still
  top-centres it), so the SHM buffer is ~1.3 MB instead of 8 MB and the blur
  area is smaller. Album art is decoded at 128 px for the pill thumbnail and
  512 px only for the open panel; `malloc_trim` returns decode scratch after
  image loads and panel closes. `HALO_MEM_TRACE=1` prints RSS after each startup
  stage.
- Launcher apps, web links and notification attachments are spawned in their
  own session/process group with closed standard streams, so closing or
  restarting Halo leaves them running.
- MPD connects over the Unix socket if available, otherwise TCP
  `127.0.0.1:6600` (rmpc's default). Image formats are guessed from file
  contents, so rmpc album art saves (extensionless or JPEG-in-`.png`) decode in
  the media panel and in notifications.
- Animations are paced by `wl_surface.frame` callbacks, one draw per compositor
  frame, instead of a fixed 16 ms timer. When nothing is animating no frame
  callbacks are requested, so idle CPU stays at 0%.
- Fractional pill geometry is kept by drawing directly in the layer buffer at
  the pill's subpixel coordinates, and corner rounding uses cubic Béziers
  (kappa) so 8 px dots are circles, not rounded squares.
- The pill and every inner list (launcher results, tray menu, pinned
  notifications) are clipped like QML's `clip: true` viewports, so content
  cannot spill out while the island animates or a list scrolls. An overflowing
  notification list fades its oldest end into the pill instead of painting an
  opaque cover over it.
- The visual language follows Material Design 3: role-based tonal surfaces
  derived from the iris palette (including light/dark variants), a 28 px
  extra-large island, 12 px tonal cards and artwork, a filled search bar with
  leading icon, selected list rows in `secondary_container`, tonal circular
  tray/volume controls, a filled primary play button, an inverse-surface
  snackbar, and non-linear M3 standard easing. Compact shell geometry is kept
  intact: abstract morphing workspace shapes (no labels), compact media
  metrics, and the original trash-tab notification close zone. All built-in
  interface icons are rounded Material Symbols embedded as SVG assets
  (`assets/icons`) with a soft round-capped outline, rasterized once per icon,
  pixel size and weight bucket into cached alpha masks and tinted directly into
  the frame with premultiplied alpha, so no SVG parsing or resvg work happens
  per frame. Stroke weight adapts to context (light metadata, regular rows,
  medium selected/primary, bold hover) and eases thinner alongside the alpha
  fade when icons appear or disappear. The volume glyph layers speaker waves and
  the mute slash independently, so level and mute transitions animate smoothly
  instead of swapping icon states; the media play/pause button morphs its
  triangle into the two pause capsules through blended signed distance fields
  rather than cross-fading two glyphs. The shared launcher search / hover
  volume leading icon morphs the magnifier into the live volume speaker the
  same way, carrying the current wave and mute layers through the transition.
  App/theme artwork and emoji remain images and color glyphs.
- Damage tracking: each frame clears and paints only the union of the previous
  and new painted bounds (padded 3 px) and sends `wl_surface.damage_buffer` for
  that region instead of clearing and uploading the whole layer.
  Resize and GL fallback reset to one full frame. In launcher open/close/OSD
  benchmarks average damage dropped from ~2.06 M px (full) to ~104 K px; hover
  damage is ~5.7 K px.
- Raster fast paths keep animation frames cheap: scanline rounded fills
  (bulk-store opaque interior, antialias only edge bands), radius-0 `fill_rect`
  / clip intersections, integer `blit_1to1` for 1:1 unrounded icons, integer
  glyph blending and fade compositing, and cached notification body wrapping.
- `HALO_DEBUG=1` logs layout/render/commit timings, `HALO_DAMAGE_TRACE=1` logs each
  frame's damage rect, `HALO_FRAME_TRACE=1` logs frame-callback intervals and
  latency, `HALO_CLIP_DEBUG=1` reports pixels painted outside the pill, and `HALO_DUMP*` writes PNG/raw frames. Debug/dump modes
  force a full clear so full-buffer scans remain meaningful.
  `HALO_SHM=1` forces wl_shm (the default); `HALO_GPU=1` opts into EGL.
