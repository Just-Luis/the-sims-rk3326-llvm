//! FFI bindings matching the C ABI emitted in `guest_rt.h`.

use anyhow::{bail, Context, Result};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;

pub const SIMS_GUEST_ABI_VERSION: u32 = 1;
pub const SIMS_FP_OFFSET: u32 = 0x400;
pub const SIMS_FP_CONTROL_INIT: u32 = 0x027f;
pub const SIMS_CHECKPOINT_BUDGET: i32 = 32768;

pub const ACTUAL_RETURN_UNWIND: u32 = 0xFFFF_FFFE;
pub const ACTUAL_RETURN_NONE: u32 = 0xFFFF_FFFF;
pub const SIMS_RESUME_RESOLVE_VA: u32 = 0xFFFF_FFFF;

pub const TRAP_UNREACHABLE: u32 = 1;
pub const TRAP_UD2: u32 = 2;
pub const TRAP_INT3: u32 = 3;
pub const TRAP_DIV_ERROR: u32 = 4;
pub const TRAP_CALL_FALLTHROUGH: u32 = 5;
pub const TRAP_UNRESOLVED_CALL: u32 = 6;
pub const TRAP_MEM_OOB: u32 = 7;
pub const TRAP_UNKNOWN_HELPER: u32 = 8;

#[allow(dead_code)]
pub const SIMS_HOOK_STRING_HASH: u32 = 1 << 0;
#[allow(dead_code)]
pub const SIMS_HOOK_COMPOSITOR_565: u32 = 1 << 1;
#[allow(dead_code)]
pub const SIMS_HOOK_GEOMETRY: u32 = 1 << 2;
#[allow(dead_code)]
pub const SIMS_HOOK_STATIC_FTOL: u32 = 1 << 3;
#[allow(dead_code)]
pub const SIMS_HOOK_IAT_SHIMS: u32 = 1 << 4;
#[allow(dead_code)]
pub const SIMS_HOOK_2D_BLIT: u32 = 1 << 5;
#[allow(dead_code)]
pub const SIMS_HOOK_ISO_RENDER: u32 = 1 << 6;
#[allow(dead_code)]
pub const SIMS_HOOK_CONTAINERS: u32 = 1 << 7;
#[allow(dead_code)]
pub const SIMS_HOOK_AUDIO: u32 = 1 << 8;
#[allow(dead_code)]
pub const SIMS_HOOK_PAN: u32 = 1 << 9;
pub const SIMS_HOOK_ALL: u32 = 0xFFFF_FFFF;

pub fn trap_name(code: u32) -> &'static str {
    match code {
        TRAP_UNREACHABLE => "UNREACHABLE",
        TRAP_UD2 => "UD2",
        TRAP_INT3 => "INT3",
        TRAP_DIV_ERROR => "DIV_ERROR",
        TRAP_CALL_FALLTHROUGH => "CALL_FALLTHROUGH",
        TRAP_UNRESOLVED_CALL => "UNRESOLVED_CALL",
        TRAP_MEM_OOB => "MEM_OOB",
        TRAP_UNKNOWN_HELPER => "UNKNOWN_HELPER",
        _ => "UNKNOWN",
    }
}

pub type GuestFnPtr = Option<unsafe extern "C" fn(*mut GuestCpu, *mut u8)>;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct GuestIndirectCacheSlot {
    pub va: u32,
    pub _pad: u32,
    pub fn_ptr: GuestFnPtr,
}

pub type DispatchImportFn = unsafe extern "C" fn(*mut c_void, *mut GuestCpu, *mut u8, u32);
pub type CheckpointFn = unsafe extern "C" fn(*mut c_void, *mut GuestCpu, *mut u8, u32);
pub type CpuHelperFn = unsafe extern "C" fn(*mut c_void, *mut GuestCpu, *mut u8, u32);
pub type TrapFn = unsafe extern "C" fn(*mut c_void, *mut GuestCpu, u32, u32);

#[repr(C)]
pub struct GuestHostCallbacks {
    pub abi_version: u32,
    pub flags: u32,
    pub host_ctx: *mut c_void,
    pub dispatch_import: Option<DispatchImportFn>,
    pub checkpoint: Option<CheckpointFn>,
    pub cpu_helper: Option<CpuHelperFn>,
    pub trap: Option<TrapFn>,
}

#[repr(C)]
pub struct GuestCpu {
    pub regs: [u32; 16],
    pub fp_control: u32,
    pub checkpoint_budget: i32,
    pub abort_flag: u32,
    pub hook_mask: u32,
    pub fp_regs: [f64; 8],
    pub host: *const GuestHostCallbacks,
    pub mem_size: u64,
    pub thread_id: u32,
    pub fpu_dirty: u32,
    pub icache: [GuestIndirectCacheSlot; 1024],
}

impl GuestCpu {
    pub fn new(
        thread_id: u32,
        teb: u32,
        stack_base: u32,
        mem_size: u64,
        hook_mask: u32,
        host: *const GuestHostCallbacks,
    ) -> Box<Self> {
        let mut cpu = Box::new(Self {
            regs: [0u32; 16],
            fp_control: SIMS_FP_CONTROL_INIT,
            checkpoint_budget: SIMS_CHECKPOINT_BUDGET,
            abort_flag: 0,
            hook_mask,
            fp_regs: [0.0f64; 8],
            host,
            mem_size,
            thread_id,
            fpu_dirty: 0,
            icache: [GuestIndirectCacheSlot::default(); 1024],
        });
        cpu.regs[4] = stack_base.wrapping_sub(16); // ESP
        cpu.regs[9] = 7; // FP_TOP
        cpu.regs[14] = ACTUAL_RETURN_NONE; // ACTUAL_RETURN
        cpu.regs[15] = teb; // TEB_BASE
        cpu
    }
}

#[repr(C)]
pub struct GuestModuleInfo {
    pub abi_version: u32,
    pub entry_va: u32,
    pub func_count: u32,
    pub command_line_addr: u32,
    pub api_base: u32,
    pub api_end: u32,
    pub iat_count: u32,
    pub hooks_available: u32,
    pub metadata_json: *const c_char,
    pub func_addrs: *const u32,
}

#[derive(Clone, Debug)]
pub struct LoadedModuleInfo {
    pub entry_va: u32,
    pub func_count: u32,
    pub command_line_addr: u32,
    pub api_base: u32,
    pub api_end: u32,
    pub iat_count: u32,
    pub hooks_available: u32,
    pub metadata_json: String,
    pub func_addrs: Vec<u32>,
}

type AbiVersionFn = unsafe extern "C" fn() -> u32;
type InfoFn = unsafe extern "C" fn() -> *const GuestModuleInfo;
type InitFn = unsafe extern "C" fn(*const GuestHostCallbacks) -> i32;
type RunFn = unsafe extern "C" fn(*mut GuestCpu, *mut u8, u32);

pub struct GuestLibrary {
    handle: *mut c_void,
    init_fn: InitFn,
    pub run: RunFn,
    pub run_at: RunFn,
    pub info: LoadedModuleInfo,
}

unsafe impl Send for GuestLibrary {}
unsafe impl Sync for GuestLibrary {}

impl GuestLibrary {
    pub fn open(path: &Path) -> Result<Self> {
        let c_path = CString::new(path.to_string_lossy().as_bytes())
            .with_context(|| format!("invalid library path {}", path.display()))?;
        let handle = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW) };
        if handle.is_null() {
            let err = unsafe {
                let ptr = libc::dlerror();
                if ptr.is_null() {
                    "unknown dlopen error".to_owned()
                } else {
                    CStr::from_ptr(ptr).to_string_lossy().into_owned()
                }
            };
            bail!("dlopen({}) failed: {err}", path.display());
        }

        let load_res = (|| -> Result<Self> {
            let abi_version_fn: AbiVersionFn = unsafe { load_sym(handle, c"sims_guest_abi_version")? };
            let ver = unsafe { abi_version_fn() };
            if ver != SIMS_GUEST_ABI_VERSION {
                bail!("ABI mismatch: expected {SIMS_GUEST_ABI_VERSION}, got {ver}");
            }

            let info_fn: InfoFn = unsafe { load_sym(handle, c"sims_guest_info")? };
            let raw_info = unsafe { info_fn() };
            if raw_info.is_null() {
                bail!("sims_guest_info returned NULL");
            }
            let info = unsafe {
                let r = &*raw_info;
                if r.abi_version != SIMS_GUEST_ABI_VERSION {
                    bail!(
                        "GuestModuleInfo ABI mismatch: expected {SIMS_GUEST_ABI_VERSION}, got {}",
                        r.abi_version
                    );
                }
                let metadata_json = if r.metadata_json.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(r.metadata_json)
                        .to_string_lossy()
                        .into_owned()
                };
                let func_addrs = if r.func_addrs.is_null() || r.func_count == 0 {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(r.func_addrs, r.func_count as usize).to_vec()
                };
                LoadedModuleInfo {
                    entry_va: r.entry_va,
                    func_count: r.func_count,
                    command_line_addr: r.command_line_addr,
                    api_base: r.api_base,
                    api_end: r.api_end,
                    iat_count: r.iat_count,
                    hooks_available: r.hooks_available,
                    metadata_json,
                    func_addrs,
                }
            };

            let init_fn: InitFn = unsafe { load_sym(handle, c"sims_guest_init")? };
            let run: RunFn = unsafe { load_sym(handle, c"sims_guest_run")? };
            let run_at: RunFn = unsafe { load_sym(handle, c"sims_guest_run_at")? };
            Ok(Self {
                handle,
                init_fn,
                run,
                run_at,
                info,
            })
        })();

        if load_res.is_err() {
            unsafe {
                libc::dlclose(handle);
            }
        }
        load_res
    }

    pub fn init(&self, callbacks: &GuestHostCallbacks) -> Result<()> {
        let rc = unsafe { (self.init_fn)(callbacks as *const GuestHostCallbacks) };
        if rc != 0 {
            bail!("sims_guest_init failed with status {rc}");
        }
        Ok(())
    }
}

impl Drop for GuestLibrary {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                libc::dlclose(self.handle);
            }
        }
    }
}

unsafe fn load_sym<T>(handle: *mut c_void, name: &CStr) -> Result<T> {
    let sym = libc::dlsym(handle, name.as_ptr());
    if sym.is_null() {
        bail!("missing symbol `{}`", name.to_string_lossy());
    }
    Ok(std::mem::transmute_copy(&sym))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    #[test]
    fn guest_abi_layout_matches_c_header() {
        assert_eq!(size_of::<GuestIndirectCacheSlot>(), 16);
        assert_eq!(align_of::<GuestIndirectCacheSlot>(), 8);
        assert_eq!(offset_of!(GuestHostCallbacks, host_ctx), 8);
        assert_eq!(size_of::<GuestHostCallbacks>(), 48);
        assert_eq!(offset_of!(GuestCpu, regs), 0);
        assert_eq!(offset_of!(GuestCpu, fp_control), 64);
        assert_eq!(offset_of!(GuestCpu, checkpoint_budget), 68);
        assert_eq!(offset_of!(GuestCpu, abort_flag), 72);
        assert_eq!(offset_of!(GuestCpu, hook_mask), 76);
        assert_eq!(offset_of!(GuestCpu, fp_regs), 80);
        assert_eq!(offset_of!(GuestCpu, host), 144);
        assert_eq!(offset_of!(GuestCpu, mem_size), 152);
        assert_eq!(offset_of!(GuestCpu, thread_id), 160);
        assert_eq!(offset_of!(GuestCpu, icache), 168);
        assert_eq!(size_of::<GuestCpu>(), 168 + 1024 * 16);
    }
}
