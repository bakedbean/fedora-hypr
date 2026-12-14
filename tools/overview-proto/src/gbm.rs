//! Minimal libgbm binding, loaded at runtime (the host has libgbm.so.1 but no
//! gbm-devel, and a prototype should not need -devel packages to build).

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

pub const USE_RENDERING: u32 = 1 << 2;
pub const USE_LINEAR: u32 = 1 << 4;
pub const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

type CreateDevice = unsafe extern "C" fn(i32) -> *mut c_void;
type BoCreate = unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32) -> *mut c_void;
type BoCreateMods2 =
    unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const u64, u32, u32) -> *mut c_void;
type BoGetU32 = unsafe extern "C" fn(*mut c_void) -> u32;
type BoGetI32 = unsafe extern "C" fn(*mut c_void) -> i32;
type BoGetU64 = unsafe extern "C" fn(*mut c_void) -> u64;
type BoPlaneI32 = unsafe extern "C" fn(*mut c_void, i32) -> i32;
type BoPlaneU32 = unsafe extern "C" fn(*mut c_void, i32) -> u32;
type BoDestroy = unsafe extern "C" fn(*mut c_void);

pub struct Gbm {
    _lib: libloading::Library,
    _file: File,
    dev: *mut c_void,
    bo_create: BoCreate,
    bo_create_mods2: BoCreateMods2,
    plane_count: BoGetI32,
    modifier: BoGetU64,
    fd_for_plane: BoPlaneI32,
    stride_for_plane: BoPlaneU32,
    offset: BoPlaneU32,
    destroy: BoDestroy,
    _width: BoGetU32,
}

pub struct Plane {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

pub struct Bo {
    ptr: *mut c_void,
    destroy: BoDestroy,
    pub modifier: u64,
    pub planes: Vec<Plane>,
}

impl Drop for Bo {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.ptr) }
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
            let create: CreateDevice = *lib.get(b"gbm_create_device\0").map_err(|e| e.to_string())?;
            let dev = create(file.as_raw_fd());
            if dev.is_null() {
                return Err("gbm_create_device failed".into());
            }
            macro_rules! sym {
                ($n:literal) => {
                    *lib.get($n).map_err(|e| e.to_string())?
                };
            }
            Ok(Gbm {
                dev,
                bo_create: sym!(b"gbm_bo_create\0"),
                bo_create_mods2: sym!(b"gbm_bo_create_with_modifiers2\0"),
                plane_count: sym!(b"gbm_bo_get_plane_count\0"),
                modifier: sym!(b"gbm_bo_get_modifier\0"),
                fd_for_plane: sym!(b"gbm_bo_get_fd_for_plane\0"),
                stride_for_plane: sym!(b"gbm_bo_get_stride_for_plane\0"),
                offset: sym!(b"gbm_bo_get_offset\0"),
                destroy: sym!(b"gbm_bo_destroy\0"),
                _width: sym!(b"gbm_bo_get_width\0"),
                _lib: lib,
                _file: file,
            })
        }
    }

    /// Allocate a buffer object. `mods` empty = implicit modifier (driver's choice,
    /// or linear with `linear`).
    pub fn alloc(&self, w: u32, h: u32, fourcc: u32, mods: &[u64], linear: bool) -> Result<Bo, String> {
        unsafe {
            let ptr = if !mods.is_empty() {
                (self.bo_create_mods2)(self.dev, w, h, fourcc, mods.as_ptr(), mods.len() as u32, USE_RENDERING)
            } else {
                let flags = USE_RENDERING | if linear { USE_LINEAR } else { 0 };
                (self.bo_create)(self.dev, w, h, fourcc, flags)
            };
            if ptr.is_null() {
                return Err(format!("gbm_bo_create {w}x{h} {} failed", fourcc_str(fourcc)));
            }
            let n = (self.plane_count)(ptr);
            let mut planes = Vec::new();
            for p in 0..n {
                let fd = (self.fd_for_plane)(ptr, p);
                if fd < 0 {
                    (self.destroy)(ptr);
                    return Err("gbm_bo_get_fd_for_plane failed".into());
                }
                planes.push(Plane {
                    fd: OwnedFd::from_raw_fd(fd),
                    offset: (self.offset)(ptr, p),
                    stride: (self.stride_for_plane)(ptr, p),
                });
            }
            Ok(Bo { ptr, destroy: self.destroy, modifier: (self.modifier)(ptr), planes })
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
