//! Minimal libgbm binding, loaded at runtime (the image has libgbm.so.1 but no
//! gbm-devel, and the build stage should not need -devel packages either).
//! Allocates the dmabufs the compositor copies window contents into.
//!
//! Every Bo holds an Rc to the loaded library and device, so neither can be
//! unloaded/destroyed while a buffer object still exists, whatever order the
//! owners are dropped in.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;

pub const USE_RENDERING: u32 = 1 << 2;
pub const USE_LINEAR: u32 = 1 << 4;
pub const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

type CreateDevice = unsafe extern "C" fn(i32) -> *mut c_void;
type DeviceDestroy = unsafe extern "C" fn(*mut c_void);
type BoCreate = unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32) -> *mut c_void;
type BoCreateMods2 =
    unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const u64, u32, u32) -> *mut c_void;
type BoGetI32 = unsafe extern "C" fn(*mut c_void) -> i32;
type BoGetU64 = unsafe extern "C" fn(*mut c_void) -> u64;
type BoPlaneI32 = unsafe extern "C" fn(*mut c_void, i32) -> i32;
type BoPlaneU32 = unsafe extern "C" fn(*mut c_void, i32) -> u32;
type BoDestroy = unsafe extern "C" fn(*mut c_void);

struct Inner {
    dev: *mut c_void,
    device_destroy: DeviceDestroy,
    bo_create: BoCreate,
    bo_create_mods2: BoCreateMods2,
    plane_count: BoGetI32,
    modifier: BoGetU64,
    fd_for_plane: BoPlaneI32,
    stride_for_plane: BoPlaneU32,
    offset: BoPlaneU32,
    bo_destroy: BoDestroy,
    // dropped after Drop::drop ran gbm_device_destroy: device fd, then the library
    _file: File,
    _lib: libloading::Library,
}

impl Drop for Inner {
    fn drop(&mut self) {
        unsafe { (self.device_destroy)(self.dev) }
    }
}

pub struct Gbm(Rc<Inner>);

pub struct Plane {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

pub struct Bo {
    ptr: *mut c_void,
    gbm: Rc<Inner>,
    pub modifier: u64,
    pub planes: Vec<Plane>,
}

impl Drop for Bo {
    fn drop(&mut self) {
        unsafe { (self.gbm.bo_destroy)(self.ptr) }
    }
}

impl Gbm {
    pub fn open(node: &str) -> Result<Self, String> {
        unsafe {
            let lib = libloading::Library::new("libgbm.so.1").map_err(|e| e.to_string())?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(node)
                .map_err(|e| format!("{node}: {e}"))?;
            macro_rules! sym {
                ($n:literal) => {
                    *lib.get($n).map_err(|e| e.to_string())?
                };
            }
            let create: CreateDevice = sym!(b"gbm_create_device\0");
            let device_destroy: DeviceDestroy = sym!(b"gbm_device_destroy\0");
            let bo_create: BoCreate = sym!(b"gbm_bo_create\0");
            let bo_create_mods2: BoCreateMods2 = sym!(b"gbm_bo_create_with_modifiers2\0");
            let plane_count: BoGetI32 = sym!(b"gbm_bo_get_plane_count\0");
            let modifier: BoGetU64 = sym!(b"gbm_bo_get_modifier\0");
            let fd_for_plane: BoPlaneI32 = sym!(b"gbm_bo_get_fd_for_plane\0");
            let stride_for_plane: BoPlaneU32 = sym!(b"gbm_bo_get_stride_for_plane\0");
            let offset: BoPlaneU32 = sym!(b"gbm_bo_get_offset\0");
            let bo_destroy: BoDestroy = sym!(b"gbm_bo_destroy\0");
            let dev = create(file.as_raw_fd());
            if dev.is_null() {
                return Err("gbm_create_device failed".into());
            }
            Ok(Gbm(Rc::new(Inner {
                dev,
                device_destroy,
                bo_create,
                bo_create_mods2,
                plane_count,
                modifier,
                fd_for_plane,
                stride_for_plane,
                offset,
                bo_destroy,
                _file: file,
                _lib: lib,
            })))
        }
    }

    /// Allocate a buffer object. `mods` empty = implicit modifier (driver's choice,
    /// or linear with `linear`).
    pub fn alloc(
        &self,
        w: u32,
        h: u32,
        fourcc: u32,
        mods: &[u64],
        linear: bool,
    ) -> Result<Bo, String> {
        let g = &self.0;
        unsafe {
            let ptr = if !mods.is_empty() {
                (g.bo_create_mods2)(
                    g.dev,
                    w,
                    h,
                    fourcc,
                    mods.as_ptr(),
                    mods.len() as u32,
                    USE_RENDERING,
                )
            } else {
                let flags = USE_RENDERING | if linear { USE_LINEAR } else { 0 };
                (g.bo_create)(g.dev, w, h, fourcc, flags)
            };
            if ptr.is_null() {
                return Err(format!(
                    "gbm_bo_create {w}x{h} {} failed",
                    fourcc_str(fourcc)
                ));
            }
            // from here on, Bo's Drop destroys ptr on every return path
            let mut bo = Bo {
                ptr,
                gbm: Rc::clone(g),
                modifier: (g.modifier)(ptr),
                planes: Vec::new(),
            };
            for p in 0..(g.plane_count)(ptr) {
                let fd = (g.fd_for_plane)(ptr, p);
                if fd < 0 {
                    return Err("gbm_bo_get_fd_for_plane failed".into());
                }
                bo.planes.push(Plane {
                    fd: OwnedFd::from_raw_fd(fd),
                    offset: (g.offset)(ptr, p),
                    stride: (g.stride_for_plane)(ptr, p),
                });
            }
            Ok(bo)
        }
    }
}

pub fn fourcc_str(f: u32) -> String {
    let b = f.to_le_bytes();
    if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
        String::from_utf8_lossy(&b).into_owned()
    } else {
        format!("{f:#x}")
    }
}

impl Bo {
    /// Size of the whole buffer object in bytes (all planes, incl. compression
    /// metadata), as the kernel reports it for the dmabuf.
    pub fn bytes(&self) -> u64 {
        self.planes
            .first()
            .and_then(|p| rustix::fs::seek(&p.fd, rustix::fs::SeekFrom::End(0)).ok())
            .unwrap_or(0)
    }
}
