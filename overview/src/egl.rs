//! Minimal EGL + GLES2 + wayland-egl binding, loaded at runtime like gbm.rs
//! (the image has libEGL.so.1, libGLESv2.so.2 and libwayland-egl.so.1, no
//! -devel packages), and the two shader programs the overview needs:
//!
//! - `down`: draws an imported capture dmabuf, box-filtered, into a window's
//!   tile texture. Runs in its own surfaceless context (`cctx`), so a
//!   downscale never queues behind a frame that waits for the compositor;
//! - `ui`: draws everything on the overlay surfaces (one per monitor, all in
//!   the window context `ctx`): rounded rectangles that are solid, textured
//!   (a tile) or an alpha mask (text), premultiplied and blended.
//!
//! Nothing here frees GL/EGL objects at exit: the process ends right after.

use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr, CString};
use std::os::fd::{FromRawFd, OwnedFd};

use libloading::Library;

pub type Ptr = *mut c_void;

// EGL
const EGL_NONE: i32 = 0x3038;
const EGL_PLATFORM_WAYLAND_KHR: u32 = 0x31D8;
const EGL_SURFACE_TYPE: i32 = 0x3033;
const EGL_WINDOW_BIT: i32 = 0x4;
const EGL_RENDERABLE_TYPE: i32 = 0x3040;
const EGL_OPENGL_ES2_BIT: i32 = 0x4;
const EGL_RED_SIZE: i32 = 0x3024;
const EGL_GREEN_SIZE: i32 = 0x3023;
const EGL_BLUE_SIZE: i32 = 0x3022;
const EGL_ALPHA_SIZE: i32 = 0x3021;
const EGL_OPENGL_ES_API: u32 = 0x30A0;
const EGL_CONTEXT_CLIENT_VERSION: i32 = 0x3098;
const EGL_EXTENSIONS: i32 = 0x3055;
const EGL_LINUX_DMA_BUF_EXT: u32 = 0x3270;
const EGL_WIDTH: i32 = 0x3057;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
const EGL_IMAGE_PRESERVED_KHR: i32 = 0x30D2;
/// per plane: FD, OFFSET, PITCH, MODIFIER_LO, MODIFIER_HI
const PLANE_ATTRS: [[i32; 5]; 4] = [
    [0x3272, 0x3273, 0x3274, 0x3443, 0x3444],
    [0x3275, 0x3276, 0x3277, 0x3445, 0x3446],
    [0x3278, 0x3279, 0x327A, 0x3447, 0x3448],
    [0x3440, 0x3441, 0x3442, 0x3449, 0x344A],
];
const EGL_DEVICE_EXT: i32 = 0x322C;
const EGL_DRM_RENDER_NODE_FILE_EXT: i32 = 0x3377;
const EGL_SYNC_NATIVE_FENCE_ANDROID: u32 = 0x3144;
const EGL_SYNC_NATIVE_FENCE_FD_ANDROID: i32 = 0x3145;
const EGL_NO_NATIVE_FENCE_FD_ANDROID: i32 = -1;

// GLES2
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE_EXTERNAL_OES: u32 = 0x8D65;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_LINEAR: i32 = 0x2601;
const GL_RGBA: u32 = 0x1908;
const GL_ALPHA: u32 = 0x1906;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
const GL_TRIANGLE_STRIP: u32 = 0x0005;
const GL_FLOAT: u32 = 0x1406;
const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_BLEND: u32 = 0x0BE2;
const GL_ONE: u32 = 1;
const GL_ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
const GL_UNPACK_ALIGNMENT: u32 = 0x0CF5;

macro_rules! fns {
    ($($name:ident : fn($($a:ty),*) $(-> $r:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Fns { $($name: unsafe extern "C" fn($($a),*) $(-> $r)?,)* }
        impl Fns {
            unsafe fn load(get: &dyn Fn(&CStr) -> Ptr) -> Result<Self, String> {
                Ok(Fns { $($name: {
                    let n = CString::new(stringify!($name)).unwrap();
                    let p = get(&n);
                    if p.is_null() {
                        return Err(format!("missing symbol {}", stringify!($name)));
                    }
                    std::mem::transmute::<Ptr, unsafe extern "C" fn($($a),*) $(-> $r)?>(p)
                },)* })
            }
        }
    };
}

fns! {
    eglGetPlatformDisplayEXT: fn(u32, Ptr, *const i32) -> Ptr;
    eglInitialize: fn(Ptr, *mut i32, *mut i32) -> u32;
    eglBindAPI: fn(u32) -> u32;
    eglChooseConfig: fn(Ptr, *const i32, *mut Ptr, i32, *mut i32) -> u32;
    eglCreateContext: fn(Ptr, Ptr, Ptr, *const i32) -> Ptr;
    eglCreatePlatformWindowSurfaceEXT: fn(Ptr, Ptr, Ptr, *const i32) -> Ptr;
    eglMakeCurrent: fn(Ptr, Ptr, Ptr, Ptr) -> u32;
    eglSwapBuffers: fn(Ptr, Ptr) -> u32;
    eglSwapBuffersWithDamageKHR: fn(Ptr, Ptr, *const i32, i32) -> u32;
    eglSwapInterval: fn(Ptr, i32) -> u32;
    eglGetError: fn() -> i32;
    eglQueryString: fn(Ptr, i32) -> *const c_char;
    eglCreateImageKHR: fn(Ptr, Ptr, u32, Ptr, *const i32) -> Ptr;
    eglDestroyImageKHR: fn(Ptr, Ptr) -> u32;
    eglQueryDmaBufModifiersEXT: fn(Ptr, i32, i32, *mut u64, *mut u32, *mut i32) -> u32;
    eglCreateSyncKHR: fn(Ptr, u32, *const i32) -> Ptr;
    eglDupNativeFenceFDANDROID: fn(Ptr, Ptr) -> i32;
    eglWaitSyncKHR: fn(Ptr, Ptr, i32) -> i32;
    eglDestroySyncKHR: fn(Ptr, Ptr) -> u32;
    wl_egl_window_create: fn(Ptr, i32, i32) -> Ptr;
    wl_egl_window_resize: fn(Ptr, i32, i32, i32, i32);
    glGenTextures: fn(i32, *mut u32);
    glDeleteTextures: fn(i32, *const u32);
    glBindTexture: fn(u32, u32);
    glTexParameteri: fn(u32, u32, i32);
    glTexImage2D: fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
    glPixelStorei: fn(u32, i32);
    glEGLImageTargetTexture2DOES: fn(u32, Ptr);
    glGenFramebuffers: fn(i32, *mut u32);
    glDeleteFramebuffers: fn(i32, *const u32);
    glBindFramebuffer: fn(u32, u32);
    glFramebufferTexture2D: fn(u32, u32, u32, u32, i32);
    glCheckFramebufferStatus: fn(u32) -> u32;
    glViewport: fn(i32, i32, i32, i32);
    glClearColor: fn(f32, f32, f32, f32);
    glClear: fn(u32);
    glEnable: fn(u32);
    glBlendFunc: fn(u32, u32);
    glCreateShader: fn(u32) -> u32;
    glShaderSource: fn(u32, i32, *const *const c_char, *const i32);
    glCompileShader: fn(u32);
    glGetShaderiv: fn(u32, u32, *mut i32);
    glGetShaderInfoLog: fn(u32, i32, *mut i32, *mut c_char);
    glCreateProgram: fn() -> u32;
    glAttachShader: fn(u32, u32);
    glBindAttribLocation: fn(u32, u32, *const c_char);
    glLinkProgram: fn(u32);
    glGetProgramiv: fn(u32, u32, *mut i32);
    glUseProgram: fn(u32);
    glGetUniformLocation: fn(u32, *const c_char) -> i32;
    glUniform1i: fn(i32, i32);
    glUniform1f: fn(i32, f32);
    glUniform2f: fn(i32, f32, f32);
    glUniform4f: fn(i32, f32, f32, f32, f32);
    glVertexAttribPointer: fn(u32, i32, u32, u8, i32, *const c_void);
    glEnableVertexAttribArray: fn(u32);
    glDrawArrays: fn(u32, i32, i32);
    glActiveTexture: fn(u32);
    glFlush: fn();
    glGetError: fn() -> u32;
}

const VS: &str = "
attribute vec2 pos;
uniform vec4 rect;   // NDC x, y, w, h
uniform float flip;  // 1.0 = sample the source upside down
varying vec2 uv;
void main() {
    uv = vec2(pos.x, mix(pos.y, 1.0 - pos.y, flip));
    gl_Position = vec4(rect.xy + pos * rect.zw, 0.0, 1.0);
}";

/// Box filter: n x n bilinear taps spread evenly over the source footprint of one
/// output pixel (`foot` source texels per axis). n = 1 is plain bilinear.
const FS_DOWN: &str = "
#extension GL_OES_EGL_image_external : require
precision highp float;
uniform samplerExternalOES src;
uniform vec2 texel;
uniform vec2 foot;
uniform int n;
varying vec2 uv;
void main() {
    vec4 acc = vec4(0.0);
    float fn_ = float(n);
    for (int j = 0; j < 8; j++) {
        if (j >= n) break;
        for (int i = 0; i < 8; i++) {
            if (i >= n) break;
            vec2 o = (vec2(float(i), float(j)) + 0.5) / fn_ - 0.5;
            acc += texture2D(src, uv + o * foot * texel);
        }
    }
    gl_FragColor = vec4(acc.rgb / (fn_ * fn_), 1.0);
}";

/// A rounded rectangle (signed distance, antialiased edge), optionally only its
/// outline. mode 0 = solid `color`, 1 = texture rgb (opaque), 2 = `color` times
/// the texture's alpha (text). Colours are premultiplied.
const FS_UI: &str = "
precision highp float;
uniform sampler2D tex;
uniform int mode;
uniform vec4 color;
uniform vec2 size;
uniform float radius;
uniform float alpha;
uniform float border;
varying vec2 uv;
void main() {
    vec2 p = (uv - 0.5) * size;
    vec2 q = abs(p) - (0.5 * size - vec2(radius));
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
    float cov = clamp(0.5 - d, 0.0, 1.0);
    if (border > 0.0) cov *= clamp(0.5 + d + border, 0.0, 1.0);
    vec4 c;
    if (mode == 0) c = color;
    else if (mode == 1) c = vec4(texture2D(tex, uv).rgb, 1.0);
    else c = color * texture2D(tex, uv).a;
    gl_FragColor = c * (cov * alpha);
}";

const QUAD: [f32; 8] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0];

struct Prog {
    id: u32,
    rect: i32,
    flip: i32,
    tex: i32,
    // down
    texel: i32,
    foot: i32,
    n: i32,
    // ui
    mode: i32,
    color: i32,
    size: i32,
    radius: i32,
    alpha: i32,
    border: i32,
}

/// An overlay's EGL window surface.
pub struct Surf {
    surf: Ptr,
    win: Ptr,
    pub size: (i32, i32),
}

/// What fills a `draw`.
#[derive(Clone, Copy)]
pub enum Fill {
    Solid([f32; 4]),
    Tex(u32),
    Mask(u32, [f32; 4]),
}

pub struct Egl {
    f: Fns,
    dpy: Ptr,
    cfg: Ptr,
    ctx: Ptr,
    cctx: Ptr,
    /// (context, surface) current now
    current: Cell<(Ptr, Ptr)>,
    down: Prog,
    ui: Prog,
    /// EGL_EXT_device_query, optional: which DRM device EGL renders with
    query_display_attrib: Option<unsafe extern "C" fn(Ptr, i32, *mut isize) -> u32>,
    query_device_string: Option<unsafe extern "C" fn(Ptr, i32) -> *const c_char>,
    _libs: [Library; 3],
}

/// One dmabuf plane, as gbm hands it out.
pub struct PlaneDesc {
    pub fd: i32,
    pub offset: u32,
    pub stride: u32,
}

impl Egl {
    /// Initialise EGL on the Wayland connection.
    ///
    /// # Safety
    /// `wl_display` must be libwayland's live display.
    pub unsafe fn new(wl_display: Ptr) -> Result<Self, String> {
        let le = Library::new("libEGL.so.1").map_err(|e| e.to_string())?;
        let lg = Library::new("libGLESv2.so.2").map_err(|e| e.to_string())?;
        let lw = Library::new("libwayland-egl.so.1").map_err(|e| e.to_string())?;
        type GetProc = unsafe extern "C" fn(*const c_char) -> Ptr;
        let gpa: GetProc = *le
            .get::<GetProc>(b"eglGetProcAddress\0")
            .map_err(|e| e.to_string())?;
        let get = |n: &CStr| -> Ptr {
            for l in [&le, &lg, &lw] {
                if let Ok(s) = l.get::<Ptr>(n.to_bytes_with_nul()) {
                    if !s.is_null() {
                        return *s;
                    }
                }
            }
            gpa(n.as_ptr())
        };
        let f = Fns::load(&get)?;
        type QueryAttrib = unsafe extern "C" fn(Ptr, i32, *mut isize) -> u32;
        type QueryString = unsafe extern "C" fn(Ptr, i32) -> *const c_char;
        let qda = get(c"eglQueryDisplayAttribEXT");
        let qds = get(c"eglQueryDeviceStringEXT");
        let query_display_attrib = (!qda.is_null()).then(|| std::mem::transmute::<Ptr, QueryAttrib>(qda));
        let query_device_string = (!qds.is_null()).then(|| std::mem::transmute::<Ptr, QueryString>(qds));
        let dpy =
            (f.eglGetPlatformDisplayEXT)(EGL_PLATFORM_WAYLAND_KHR, wl_display, std::ptr::null());
        if dpy.is_null() {
            return Err("eglGetPlatformDisplay failed".into());
        }
        let (mut maj, mut min) = (0, 0);
        if (f.eglInitialize)(dpy, &mut maj, &mut min) == 0 {
            return Err(format!("eglInitialize: {:#x}", (f.eglGetError)()));
        }
        let exts = CStr::from_ptr((f.eglQueryString)(dpy, EGL_EXTENSIONS))
            .to_string_lossy()
            .into_owned();
        for need in [
            "EGL_EXT_image_dma_buf_import_modifiers",
            "EGL_ANDROID_native_fence_sync",
            "EGL_KHR_wait_sync",
            "EGL_KHR_surfaceless_context",
            "EGL_KHR_swap_buffers_with_damage",
        ] {
            if !exts.contains(need) {
                return Err(format!("EGL lacks {need}"));
            }
        }
        (f.eglBindAPI)(EGL_OPENGL_ES_API);
        let attrs = [
            EGL_SURFACE_TYPE,
            EGL_WINDOW_BIT,
            EGL_RENDERABLE_TYPE,
            EGL_OPENGL_ES2_BIT,
            EGL_RED_SIZE,
            8,
            EGL_GREEN_SIZE,
            8,
            EGL_BLUE_SIZE,
            8,
            EGL_ALPHA_SIZE,
            8,
            EGL_NONE,
        ];
        let mut cfg: Ptr = std::ptr::null_mut();
        let mut n = 0;
        if (f.eglChooseConfig)(dpy, attrs.as_ptr(), &mut cfg, 1, &mut n) == 0 || n < 1 {
            return Err("eglChooseConfig: no ARGB8888 ES2 window config".into());
        }
        let ctx_attrs = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
        let ctx = (f.eglCreateContext)(dpy, cfg, std::ptr::null_mut(), ctx_attrs.as_ptr());
        if ctx.is_null() {
            return Err(format!("eglCreateContext: {:#x}", (f.eglGetError)()));
        }
        let cctx = (f.eglCreateContext)(dpy, cfg, ctx, ctx_attrs.as_ptr());
        if cctx.is_null() {
            return Err(format!("eglCreateContext (shared): {:#x}", (f.eglGetError)()));
        }
        let nul = std::ptr::null_mut();
        // vertex state is per context: set it up in both
        if (f.eglMakeCurrent)(dpy, nul, nul, cctx) == 0 {
            return Err(format!("eglMakeCurrent: {:#x}", (f.eglGetError)()));
        }
        let down = Self::program(&f, FS_DOWN, "src")?;
        (f.glVertexAttribPointer)(0, 2, GL_FLOAT, 0, 0, QUAD.as_ptr() as *const c_void);
        (f.glEnableVertexAttribArray)(0);
        if (f.eglMakeCurrent)(dpy, nul, nul, ctx) == 0 {
            return Err(format!("eglMakeCurrent: {:#x}", (f.eglGetError)()));
        }
        let ui = Self::program(&f, FS_UI, "tex")?;
        (f.glVertexAttribPointer)(0, 2, GL_FLOAT, 0, 0, QUAD.as_ptr() as *const c_void);
        (f.glEnableVertexAttribArray)(0);
        (f.glEnable)(GL_BLEND);
        (f.glBlendFunc)(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
        (f.glPixelStorei)(GL_UNPACK_ALIGNMENT, 1);
        Ok(Egl {
            f,
            dpy,
            cfg,
            ctx,
            cctx,
            current: Cell::new((ctx, nul)),
            down,
            ui,
            query_display_attrib,
            query_device_string,
            _libs: [le, lg, lw],
        })
    }

    /// The DRM render node EGL renders with (EGL_EXT_device_query), e.g.
    /// /dev/dri/renderD129: capture buffers must be allocated on the same GPU
    /// for EGL to import them.
    pub fn render_node(&self) -> Option<String> {
        let (qda, qds) = (self.query_display_attrib?, self.query_device_string?);
        unsafe {
            let mut dev: isize = 0;
            if qda(self.dpy, EGL_DEVICE_EXT, &mut dev) == 0 || dev == 0 {
                return None;
            }
            let s = qds(dev as Ptr, EGL_DRM_RENDER_NODE_FILE_EXT);
            if s.is_null() {
                return None;
            }
            Some(CStr::from_ptr(s).to_string_lossy().into_owned())
        }
    }

    unsafe fn program(f: &Fns, fs: &str, sampler: &str) -> Result<Prog, String> {
        let sh = |kind: u32, src: &str| -> Result<u32, String> {
            let s = (f.glCreateShader)(kind);
            let c = CString::new(src).unwrap();
            let p = c.as_ptr();
            (f.glShaderSource)(s, 1, &p, std::ptr::null());
            (f.glCompileShader)(s);
            let mut ok = 0;
            (f.glGetShaderiv)(s, GL_COMPILE_STATUS, &mut ok);
            if ok == 0 {
                let mut log = vec![0 as c_char; 2048];
                (f.glGetShaderInfoLog)(s, 2048, std::ptr::null_mut(), log.as_mut_ptr());
                return Err(format!(
                    "shader: {}",
                    CStr::from_ptr(log.as_ptr()).to_string_lossy()
                ));
            }
            Ok(s)
        };
        let p = (f.glCreateProgram)();
        (f.glAttachShader)(p, sh(GL_VERTEX_SHADER, VS)?);
        (f.glAttachShader)(p, sh(GL_FRAGMENT_SHADER, fs)?);
        (f.glBindAttribLocation)(p, 0, c"pos".as_ptr());
        (f.glLinkProgram)(p);
        let mut ok = 0;
        (f.glGetProgramiv)(p, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            return Err("program link failed".into());
        }
        let u = |n: &str| {
            let c = CString::new(n).unwrap();
            (f.glGetUniformLocation)(p, c.as_ptr())
        };
        Ok(Prog {
            id: p,
            rect: u("rect"),
            flip: u("flip"),
            tex: u(sampler),
            texel: u("texel"),
            foot: u("foot"),
            n: u("n"),
            mode: u("mode"),
            color: u("color"),
            size: u("size"),
            radius: u("radius"),
            alpha: u("alpha"),
            border: u("border"),
        })
    }

    /// Make the copy context (None) or the window context drawing to `surf` current.
    fn use_ctx(&self, surf: Option<&Surf>) {
        let want = match surf {
            Some(s) => (self.ctx, s.surf),
            None => (self.cctx, std::ptr::null_mut()),
        };
        if self.current.get() == want {
            return;
        }
        let ok = unsafe { (self.f.eglMakeCurrent)(self.dpy, want.1, want.1, want.0) };
        assert!(ok != 0, "eglMakeCurrent failed");
        self.current.set(want);
    }

    /// An EGL window surface of `size` (physical px) on `wl_surface`.
    ///
    /// # Safety
    /// `wl_surface` must be a live libwayland surface on this display.
    pub unsafe fn surface(&self, wl_surface: Ptr, size: (i32, i32)) -> Result<Surf, String> {
        let f = &self.f;
        let win = (f.wl_egl_window_create)(wl_surface, size.0, size.1);
        if win.is_null() {
            return Err("wl_egl_window_create failed".into());
        }
        let surf = (f.eglCreatePlatformWindowSurfaceEXT)(self.dpy, self.cfg, win, std::ptr::null());
        if surf.is_null() {
            return Err(format!("eglCreateWindowSurface: {:#x}", (f.eglGetError)()));
        }
        let s = Surf { surf, win, size };
        self.use_ctx(Some(&s));
        // paced by our own wl_surface.frame callbacks; never block in SwapBuffers
        (f.eglSwapInterval)(self.dpy, 0);
        Ok(s)
    }

    pub fn resize(&self, s: &mut Surf, size: (i32, i32)) {
        if size != s.size {
            unsafe { (self.f.wl_egl_window_resize)(s.win, size.0, size.1, 0, 0) };
            s.size = size;
        }
    }

    /// Modifiers EGL can import `fourcc` with for sampling (not external-only).
    pub fn modifiers(&self, fourcc: u32) -> Vec<u64> {
        unsafe {
            let mut n = 0;
            (self.f.eglQueryDmaBufModifiersEXT)(
                self.dpy,
                fourcc as i32,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut n,
            );
            let mut mods = vec![0u64; n as usize];
            let mut ext = vec![0u32; n as usize];
            (self.f.eglQueryDmaBufModifiersEXT)(
                self.dpy,
                fourcc as i32,
                n,
                mods.as_mut_ptr(),
                ext.as_mut_ptr(),
                &mut n,
            );
            mods.into_iter()
                .zip(ext)
                .take(n as usize)
                .filter(|(_, e)| *e == 0)
                .map(|(m, _)| m)
                .collect()
        }
    }

    /// Import a dmabuf as an EGLImage bound to a new external texture.
    /// Returns (image, texture).
    pub fn import(
        &self,
        w: u32,
        h: u32,
        fourcc: u32,
        modifier: u64,
        planes: &[PlaneDesc],
    ) -> Result<(Ptr, u32), String> {
        let mut a = vec![
            EGL_WIDTH,
            w as i32,
            EGL_HEIGHT,
            h as i32,
            EGL_LINUX_DRM_FOURCC_EXT,
            fourcc as i32,
            EGL_IMAGE_PRESERVED_KHR,
            1,
        ];
        for (i, p) in planes.iter().enumerate().take(4) {
            let k = PLANE_ATTRS[i];
            a.extend_from_slice(&[
                k[0],
                p.fd,
                k[1],
                p.offset as i32,
                k[2],
                p.stride as i32,
                k[3],
                modifier as u32 as i32,
                k[4],
                (modifier >> 32) as u32 as i32,
            ]);
        }
        a.push(EGL_NONE);
        self.use_ctx(None);
        unsafe {
            let f = &self.f;
            let img = (f.eglCreateImageKHR)(
                self.dpy,
                std::ptr::null_mut(),
                EGL_LINUX_DMA_BUF_EXT,
                std::ptr::null_mut(),
                a.as_ptr(),
            );
            if img.is_null() {
                return Err(format!("eglCreateImage: {:#x}", (f.eglGetError)()));
            }
            let mut tex = 0;
            (f.glGenTextures)(1, &mut tex);
            (f.glBindTexture)(GL_TEXTURE_EXTERNAL_OES, tex);
            (f.glTexParameteri)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (f.glTexParameteri)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (f.glTexParameteri)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (f.glTexParameteri)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            (f.glEGLImageTargetTexture2DOES)(GL_TEXTURE_EXTERNAL_OES, img);
            let e = (f.glGetError)();
            if e != 0 {
                (f.glDeleteTextures)(1, &tex);
                (f.eglDestroyImageKHR)(self.dpy, img);
                return Err(format!("glEGLImageTargetTexture2DOES: GL error {e:#x}"));
            }
            Ok((img, tex))
        }
    }

    pub fn release(&self, img: Ptr, tex: u32) {
        self.use_ctx(None);
        unsafe {
            (self.f.glDeleteTextures)(1, &tex);
            (self.f.eglDestroyImageKHR)(self.dpy, img);
        }
    }

    fn tex_params(&self) {
        unsafe {
            let f = &self.f;
            (f.glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (f.glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (f.glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (f.glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        }
    }

    /// A w x h RGBA texture with a framebuffer to render into. Returns (tex, fbo).
    pub fn tile(&self, w: i32, h: i32) -> Result<(u32, u32), String> {
        self.use_ctx(None);
        unsafe {
            let f = &self.f;
            let (mut tex, mut fbo) = (0, 0);
            (f.glGenTextures)(1, &mut tex);
            (f.glBindTexture)(GL_TEXTURE_2D, tex);
            // drawn scaled while animating and when enlarged
            self.tex_params();
            (f.glTexImage2D)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as i32,
                w,
                h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                std::ptr::null(),
            );
            (f.glGenFramebuffers)(1, &mut fbo);
            (f.glBindFramebuffer)(GL_FRAMEBUFFER, fbo);
            (f.glFramebufferTexture2D)(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
            let st = (f.glCheckFramebufferStatus)(GL_FRAMEBUFFER);
            (f.glBindFramebuffer)(GL_FRAMEBUFFER, 0);
            if st != GL_FRAMEBUFFER_COMPLETE {
                (f.glDeleteFramebuffers)(1, &fbo);
                (f.glDeleteTextures)(1, &tex);
                return Err(format!("tile framebuffer incomplete: {st:#x}"));
            }
            Ok((tex, fbo))
        }
    }

    pub fn delete_tile(&self, tex: u32, fbo: u32) {
        self.use_ctx(None);
        unsafe {
            (self.f.glDeleteFramebuffers)(1, &fbo);
            (self.f.glDeleteTextures)(1, &tex);
        }
    }

    /// An alpha-only texture (text), rows top to bottom.
    pub fn alpha_texture(&self, w: i32, h: i32, data: &[u8]) -> u32 {
        // created in the window context, where it is drawn; shared anyway
        let cur = self.current.get();
        if cur.0 != self.ctx {
            unsafe {
                let n = std::ptr::null_mut();
                (self.f.eglMakeCurrent)(self.dpy, n, n, self.ctx);
            }
            self.current.set((self.ctx, std::ptr::null_mut()));
        }
        unsafe {
            let f = &self.f;
            let mut tex = 0;
            (f.glGenTextures)(1, &mut tex);
            (f.glBindTexture)(GL_TEXTURE_2D, tex);
            self.tex_params();
            (f.glTexImage2D)(
                GL_TEXTURE_2D,
                0,
                GL_ALPHA as i32,
                w,
                h,
                0,
                GL_ALPHA,
                GL_UNSIGNED_BYTE,
                data.as_ptr() as *const c_void,
            );
            tex
        }
    }

    /// Delete a texture (text). GL defers it while a queued frame still samples it.
    pub fn delete_texture(&self, tex: u32) {
        unsafe { (self.f.glDeleteTextures)(1, &tex) };
    }

    /// Draw the imported texture `src` (src_w x src_h) downscaled into the tile
    /// framebuffer `fbo` (w x h), box-filtered to match the scale.
    #[allow(clippy::too_many_arguments)]
    pub fn downscale(&self, src: u32, src_w: u32, src_h: u32, fbo: u32, w: i32, h: i32, flip: bool) {
        let foot = (src_w as f64 / w as f64).max(src_h as f64 / h as f64);
        let taps = (foot / 2.0).ceil().clamp(1.0, 8.0) as i32;
        self.use_ctx(None);
        unsafe {
            let f = &self.f;
            let p = &self.down;
            (f.glBindFramebuffer)(GL_FRAMEBUFFER, fbo);
            (f.glViewport)(0, 0, w, h);
            (f.glUseProgram)(p.id);
            (f.glActiveTexture)(GL_TEXTURE0);
            (f.glBindTexture)(GL_TEXTURE_EXTERNAL_OES, src);
            (f.glUniform1i)(p.tex, 0);
            (f.glUniform4f)(p.rect, -1.0, -1.0, 2.0, 2.0);
            (f.glUniform1f)(p.flip, if flip { 1.0 } else { 0.0 });
            (f.glUniform2f)(p.texel, 1.0 / src_w as f32, 1.0 / src_h as f32);
            (f.glUniform2f)(p.foot, src_w as f32 / w as f32, src_h as f32 / h as f32);
            (f.glUniform1i)(p.n, taps);
            (f.glDrawArrays)(GL_TRIANGLE_STRIP, 0, 4);
            (f.glBindFramebuffer)(GL_FRAMEBUFFER, 0);
        }
    }

    /// Start a frame on `s`: clear to the premultiplied `rgba`.
    pub fn begin(&self, s: &Surf, rgba: [f32; 4]) {
        self.use_ctx(Some(s));
        unsafe {
            let f = &self.f;
            (f.glBindFramebuffer)(GL_FRAMEBUFFER, 0);
            (f.glViewport)(0, 0, s.size.0, s.size.1);
            (f.glClearColor)(rgba[0], rgba[1], rgba[2], rgba[3]);
            (f.glClear)(GL_COLOR_BUFFER_BIT);
            (f.glUseProgram)(self.ui.id);
            (f.glUniform1i)(self.ui.tex, 0);
            (f.glUniform1f)(self.ui.flip, 0.0);
            (f.glActiveTexture)(GL_TEXTURE0);
        }
    }

    /// Draw a rounded rect at physical (x, y, w, h), y down, on the surface of
    /// the current frame. `border` > 0 draws only an outline that wide.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, s: &Surf, r: (f32, f32, f32, f32), fill: Fill, radius: f32, alpha: f32, border: f32) {
        let (sw, sh) = (s.size.0 as f32, s.size.1 as f32);
        let (x, y, w, h) = r;
        if w <= 0.0 || h <= 0.0 || alpha <= 0.0 {
            return;
        }
        let p = &self.ui;
        unsafe {
            let f = &self.f;
            let (mode, color) = match fill {
                Fill::Solid(c) => (0, c),
                Fill::Tex(t) => {
                    (f.glBindTexture)(GL_TEXTURE_2D, t);
                    (1, [0.0; 4])
                }
                Fill::Mask(t, c) => {
                    (f.glBindTexture)(GL_TEXTURE_2D, t);
                    (2, c)
                }
            };
            (f.glUniform1i)(p.mode, mode);
            (f.glUniform4f)(p.color, color[0], color[1], color[2], color[3]);
            (f.glUniform2f)(p.size, w, h);
            (f.glUniform1f)(p.radius, radius.min(w / 2.0).min(h / 2.0).max(0.0));
            (f.glUniform1f)(p.alpha, alpha.min(1.0));
            (f.glUniform1f)(p.border, border);
            // pos.y = 0 is the rect's top row = the texture's first row
            (f.glUniform4f)(p.rect, 2.0 * x / sw - 1.0, 1.0 - 2.0 * y / sh, 2.0 * w / sw, -2.0 * h / sh);
            (f.glDrawArrays)(GL_TRIANGLE_STRIP, 0, 4);
        }
    }

    /// eglSwapBuffers on `s`: attaches the new buffer and commits the surface.
    /// `damage` = the physical rects (x, y, w, h; y down) that changed since the
    /// previous frame; None = all of it. Everything is redrawn either way.
    pub fn swap(&self, s: &Surf, damage: Option<&[(i32, i32, i32, i32)]>) -> bool {
        self.use_ctx(Some(s));
        unsafe {
            match damage {
                None => (self.f.eglSwapBuffers)(self.dpy, s.surf) != 0,
                Some(d) => {
                    // EGL damage rects have their origin at the bottom left
                    let r: Vec<i32> = d
                        .iter()
                        .flat_map(|&(x, y, w, h)| [x, s.size.1 - y - h, w, h])
                        .collect();
                    (self.f.eglSwapBuffersWithDamageKHR)(self.dpy, s.surf, r.as_ptr(), d.len() as i32) != 0
                }
            }
        }
    }

    /// A sync_file fd that signals once everything submitted so far in the copy
    /// context (`window` = false) or the window context has executed on the GPU
    /// (flushes). Poll it for POLLIN.
    pub fn fence(&self, window: bool) -> Result<OwnedFd, String> {
        if window {
            if self.current.get().0 != self.ctx {
                return Err("fence: window context not current".into());
            }
        } else {
            self.use_ctx(None);
        }
        unsafe {
            let f = &self.f;
            let a = [
                EGL_SYNC_NATIVE_FENCE_FD_ANDROID,
                EGL_NO_NATIVE_FENCE_FD_ANDROID,
                EGL_NONE,
            ];
            let s = (f.eglCreateSyncKHR)(self.dpy, EGL_SYNC_NATIVE_FENCE_ANDROID, a.as_ptr());
            if s.is_null() {
                return Err(format!("eglCreateSync: {:#x}", (f.eglGetError)()));
            }
            // the fence fd exists only once the commands are flushed
            (f.glFlush)();
            let fd = (f.eglDupNativeFenceFDANDROID)(self.dpy, s);
            (f.eglDestroySyncKHR)(self.dpy, s);
            if fd < 0 {
                return Err(format!("eglDupNativeFenceFD: {:#x}", (f.eglGetError)()));
            }
            Ok(OwnedFd::from_raw_fd(fd))
        }
    }

    /// Make the copy context's later GPU work wait (on the GPU, not the CPU) for
    /// the sync_file `fd`, e.g. a frame still sampling a tile texture.
    pub fn gpu_wait(&self, fd: &OwnedFd) -> Result<(), String> {
        self.use_ctx(None);
        let dup = fd.try_clone().map_err(|e| e.to_string())?;
        unsafe {
            let f = &self.f;
            // EGL takes ownership of the fd on success
            let a = [
                EGL_SYNC_NATIVE_FENCE_FD_ANDROID,
                std::os::fd::IntoRawFd::into_raw_fd(dup),
                EGL_NONE,
            ];
            let s = (f.eglCreateSyncKHR)(self.dpy, EGL_SYNC_NATIVE_FENCE_ANDROID, a.as_ptr());
            if s.is_null() {
                drop(OwnedFd::from_raw_fd(a[1]));
                return Err(format!("eglCreateSync (import): {:#x}", (f.eglGetError)()));
            }
            let ok = (f.eglWaitSyncKHR)(self.dpy, s, 0);
            (f.eglDestroySyncKHR)(self.dpy, s);
            if ok == 0 {
                return Err(format!("eglWaitSync: {:#x}", (f.eglGetError)()));
            }
            Ok(())
        }
    }
}
