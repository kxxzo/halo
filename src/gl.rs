//! GPU presentation path: an EGL/GLES2 window on the layer surface.
//!
//! Rasterisation still happens in tiny-skia on the CPU (which is cheap for
//! this UI); the frame is uploaded as a texture and composited by the GPU.
//! This removes the full-surface SHM blit and lets Hyprland present the layer
//! with normal buffer release / frame-callback pacing.

use std::ffi::c_void;

use glow::HasContext;
use khronos_egl as egl;
use wayland_client::Proxy;
use wayland_egl::WlEglSurface;

pub struct Gl {
    egl: egl::DynamicInstance<egl::EGL1_4>,
    display: egl::Display,
    context: egl::Context,
    surface: egl::Surface,
    window: WlEglSurface,
    gl: glow::Context,
    program: glow::Program,
    texture: glow::Texture,
    vbo: glow::Buffer,
    tex_uniform: Option<glow::UniformLocation>,
    width: i32,
    height: i32,
}

impl Gl {
    pub fn new(
        conn: &wayland_client::Connection,
        surface_id: wayland_client::backend::ObjectId,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let (width, height) = (width.max(1) as i32, height.max(1) as i32);
        let lib = unsafe { libloading::Library::new("libEGL.so.1") }
            .map_err(|e| format!("libEGL: {e}"))?;
        let egl = unsafe { egl::DynamicInstance::<egl::EGL1_4>::load_required_from(lib) }
            .map_err(|e| format!("load EGL: {e}"))?;

        // libwayland-client's wl_display pointer. wayland-egl enables the
        // `client_system` backend feature, which exposes ObjectId::as_ptr.
        let raw_display = conn.display().id().as_ptr() as *mut c_void;
        if raw_display.is_null() {
            return Err("null wl_display".into());
        }
        let display = unsafe { egl.get_display(raw_display) }
            .ok_or_else(|| "eglGetDisplay failed".to_string())?;
        egl.initialize(display)
            .map_err(|e| format!("eglInitialize: {e}"))?;

        let config_attrs = [
            egl::RED_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::BLUE_SIZE,
            8,
            egl::ALPHA_SIZE,
            8,
            egl::SURFACE_TYPE,
            egl::WINDOW_BIT,
            egl::RENDERABLE_TYPE,
            egl::OPENGL_ES2_BIT,
            egl::NONE,
        ];
        let config = egl
            .choose_first_config(display, &config_attrs)
            .map_err(|e| format!("eglChooseConfig: {e}"))?
            .ok_or_else(|| "no matching EGL config".to_string())?;

        let window = WlEglSurface::new(surface_id, width, height)
            .map_err(|e| format!("wl_egl_window: {e}"))?;
        let egl_surface = unsafe {
            egl.create_window_surface(display, config, window.ptr() as *mut c_void, None)
        }
        .map_err(|e| format!("eglCreateWindowSurface: {e}"))?;

        egl.bind_api(egl::OPENGL_ES_API)
            .map_err(|e| format!("eglBindAPI: {e}"))?;
        let context_attrs = [egl::CONTEXT_CLIENT_VERSION, 2, egl::NONE];
        let context = egl
            .create_context(display, config, None, &context_attrs)
            .map_err(|e| format!("eglCreateContext: {e}"))?;
        egl.make_current(display, Some(egl_surface), Some(egl_surface), Some(context))
            .map_err(|e| format!("eglMakeCurrent: {e}"))?;
        // Do not block the event loop on vblank; frame callbacks do the pacing.
        let _ = egl.swap_interval(display, 0);

        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                egl.get_proc_address(name)
                    .map(|f| f as *const c_void)
                    .unwrap_or(std::ptr::null())
            })
        };
        if crate::env_cached!("HALO_DEBUG").is_some() {
            unsafe {
                eprintln!(
                    "halo: GL renderer: {} ({})",
                    gl.get_parameter_string(glow::RENDERER),
                    gl.get_parameter_string(glow::VENDOR)
                );
            }
        }

        unsafe {
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.viewport(0, 0, width, height);

            let program = link_program(&gl)?;
            gl.use_program(Some(program));
            let tex_uniform = gl.get_uniform_location(program, "tex");

            let vbo = gl.create_buffer().map_err(|e| format!("gl buffer: {e}"))?;
            let verts: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                std::slice::from_raw_parts(
                    verts.as_ptr() as *const u8,
                    std::mem::size_of_val(&verts),
                ),
                glow::STATIC_DRAW,
            );

            let texture = gl.create_texture().map_err(|e| format!("gl texture: {e}"))?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::NEAREST as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::NEAREST as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA as i32,
                width,
                height,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );

            Ok(Self {
                egl,
                display,
                context,
                surface: egl_surface,
                window,
                gl,
                program,
                texture,
                vbo,
                tex_uniform,
                width,
                height,
            })
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let (width, height) = (width.max(1) as i32, height.max(1) as i32);
        if (width, height) == (self.width, self.height) {
            return;
        }
        self.width = width;
        self.height = height;
        self.window.resize(width, height, 0, 0);
        unsafe {
            self.gl.viewport(0, 0, width, height);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA as i32,
                width,
                height,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
        }
    }

    /// Upload one premultiplied RGBA frame and draw it over the whole surface.
    pub fn render(&mut self, data: &[u8]) {
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            self.gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                self.width,
                self.height,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(data)),
            );
            self.gl.clear(glow::COLOR_BUFFER_BIT);
            self.gl.use_program(Some(self.program));
            self.gl.active_texture(glow::TEXTURE0);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
            self.gl.enable_vertex_attrib_array(0);
            self.gl
                .vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 0, 0);
            if let Some(loc) = &self.tex_uniform {
                self.gl.uniform_1_i32(Some(loc), 0);
            }
            self.gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
    }

    pub fn swap(&mut self) -> Result<(), String> {
        self.egl
            .swap_buffers(self.display, self.surface)
            .map_err(|e| format!("eglSwapBuffers: {e}"))
    }
}

fn link_program(gl: &glow::Context) -> Result<glow::Program, String> {
    const VERT: &str = r#"
attribute vec2 pos;
varying vec2 uv;
void main() {
    uv = vec2(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5);
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;
    const FRAG: &str = r#"
precision mediump float;
uniform sampler2D tex;
varying vec2 uv;
void main() {
    gl_FragColor = texture2D(tex, uv);
}
"#;
    unsafe {
        let program = gl.create_program().map_err(|e| format!("gl program: {e}"))?;
        let shaders = [(glow::VERTEX_SHADER, VERT), (glow::FRAGMENT_SHADER, FRAG)];
        for (kind, src) in shaders {
            let shader = gl.create_shader(kind).map_err(|e| format!("gl shader: {e}"))?;
            gl.shader_source(shader, src);
            gl.compile_shader(shader);
            let compiled = gl.get_shader_compile_status(shader);
            let log = if !compiled {
                gl.get_shader_info_log(shader)
            } else {
                String::new()
            };
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
            if !compiled {
                gl.delete_program(program);
                return Err(format!("shader compile failed: {log}"));
            }
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            let log = gl.get_program_info_log(program);
            gl.delete_program(program);
            return Err(format!("program link failed: {log}"));
        }
        Ok(program)
    }
}

impl Drop for Gl {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .egl
                .make_current(self.display, Some(self.surface), Some(self.surface), Some(self.context));
            self.gl.delete_program(self.program);
            self.gl.delete_texture(self.texture);
            self.gl.delete_buffer(self.vbo);
            let _ = self.egl.make_current(self.display, None, None, None);
        }
        let _ = self.egl.destroy_surface(self.display, self.surface);
        let _ = self.egl.destroy_context(self.display, self.context);
    }
}
