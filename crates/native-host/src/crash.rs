//! Zero-overhead async-signal-safe crash handler (`SIGSEGV` / `SIGBUS` / `SIGILL` / `SIGFPE`).
//!
//! Logs faulting address (plus offset inside the 4 GiB guest mmap), host ARM64/x86_64 PC/LR/SP,
//! `dladdr` shared-object symbol, active guest `thread_id`, `trap_va`, `esp`, GPRs, and last
//! dispatched Win32 API name directly to `stderr` (`sims.log`) using only async-signal-safe writes.

use crate::guest_abi::GuestCpu;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

static GUEST_MEM_BASE: AtomicUsize = AtomicUsize::new(0);
static GUEST_MEM_LIMIT: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_CPU_PTR: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_TID: AtomicU32 = AtomicU32::new(0);
static LAST_API_PTR: AtomicUsize = AtomicUsize::new(0);
static LAST_API_LEN: AtomicUsize = AtomicUsize::new(0);

/// Register the base address and reserved byte span of the guest `mmap` arena.
pub fn register_guest_memory(base: usize, reserved_bytes: usize) {
    GUEST_MEM_BASE.store(base, Ordering::Release);
    GUEST_MEM_LIMIT.store(reserved_bytes, Ordering::Release);
}

/// Record the most recently dispatched Win32 API (`&'static str` so pointer never dangles).
#[inline]
pub fn set_last_api(name: &'static str) {
    LAST_API_PTR.store(name.as_ptr() as usize, Ordering::Relaxed);
    LAST_API_LEN.store(name.len(), Ordering::Relaxed);
}

/// RAII guard tracking the active `GuestCpu` pointer across `sims_guest_call` / `run_at`.
pub struct ActiveCpuGuard {
    prev_cpu: usize,
    prev_tid: u32,
}

impl ActiveCpuGuard {
    #[inline]
    pub fn enter(cpu: *const GuestCpu, tid: u32) -> Self {
        let prev_cpu = ACTIVE_CPU_PTR.swap(cpu as usize, Ordering::AcqRel);
        let prev_tid = ACTIVE_TID.swap(tid, Ordering::AcqRel);
        Self { prev_cpu, prev_tid }
    }
}

impl Drop for ActiveCpuGuard {
    #[inline]
    fn drop(&mut self) {
        ACTIVE_CPU_PTR.store(self.prev_cpu, Ordering::Release);
        ACTIVE_TID.store(self.prev_tid, Ordering::Release);
    }
}

#[inline]
fn guest_addr_offset(addr: usize, base: usize, limit: usize) -> Option<usize> {
    if base == 0 || addr < base {
        return None;
    }
    let off = addr - base;
    (off < limit).then_some(off)
}

#[allow(dead_code)]
struct StackFmt {
    buf: [u8; 1024],
    pos: usize,
}

#[allow(dead_code)]
impl StackFmt {
    fn new() -> Self {
        Self {
            buf: [0u8; 1024],
            pos: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.pos]
    }

    fn push_bytes(&mut self, src: &[u8]) {
        let avail = self.buf.len().saturating_sub(self.pos);
        let n = src.len().min(avail);
        if n > 0 {
            self.buf[self.pos..self.pos + n].copy_from_slice(&src[..n]);
            self.pos += n;
        }
    }

    fn push_str(&mut self, s: &str) {
        self.push_bytes(s.as_bytes());
    }

    fn push_hex(&mut self, mut val: usize, min_digits: usize) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.push_bytes(b"0x");
        let mut tmp = [b'0'; 16];
        let mut len = 0usize;
        loop {
            tmp[len] = HEX[val & 0xf];
            val >>= 4;
            len += 1;
            if val == 0 {
                break;
            }
        }
        let digits = len.max(min_digits).min(tmp.len());
        let mut i = digits;
        while i > 0 {
            i -= 1;
            let ch = if i < len { tmp[i] } else { b'0' };
            self.push_bytes(&[ch]);
        }
    }

    fn push_u64(&mut self, mut val: u64) {
        let mut tmp = [b'0'; 20];
        let mut len = 0usize;
        loop {
            tmp[len] = b'0' + (val % 10) as u8;
            val /= 10;
            len += 1;
            if val == 0 {
                break;
            }
        }
        while len > 0 {
            len -= 1;
            self.push_bytes(&[tmp[len]]);
        }
    }

    fn push_i64(&mut self, val: i64) {
        if val < 0 {
            self.push_bytes(b"-");
            self.push_u64(val.wrapping_neg() as u64);
        } else {
            self.push_u64(val as u64);
        }
    }

    unsafe fn push_cstr_ptr(&mut self, ptr: *const libc::c_char, max_len: usize) {
        if ptr.is_null() {
            self.push_str("<null>");
            return;
        }
        let mut i = 0usize;
        while i < max_len {
            #[allow(clippy::unnecessary_cast)]
            let b = *ptr.add(i) as u8;
            if b == 0 {
                break;
            }
            self.push_bytes(&[b]);
            i += 1;
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_imp {
    use super::*;
    use std::ffi::c_void;

    fn signal_name(sig: libc::c_int) -> &'static str {
        match sig {
            libc::SIGSEGV => "SIGSEGV",
            libc::SIGBUS => "SIGBUS",
            libc::SIGILL => "SIGILL",
            libc::SIGFPE => "SIGFPE",
            _ => "UNKNOWN",
        }
    }

    #[cfg(target_arch = "aarch64")]
    unsafe fn extract_regs(ucontext: *const c_void) -> (usize, usize, usize, usize) {
        if ucontext.is_null() {
            return (0, 0, 0, 0);
        }
        let uc = &*(ucontext as *const libc::ucontext_t);
        (
            uc.uc_mcontext.pc as usize,
            uc.uc_mcontext.regs[30] as usize,
            uc.uc_mcontext.sp as usize,
            uc.uc_mcontext.regs[29] as usize,
        )
    }

    #[cfg(target_arch = "x86_64")]
    unsafe fn extract_regs(ucontext: *const c_void) -> (usize, usize, usize, usize) {
        if ucontext.is_null() {
            return (0, 0, 0, 0);
        }
        let uc = &*(ucontext as *const libc::ucontext_t);
        let rip = uc.uc_mcontext.gregs[libc::REG_RIP as usize] as usize;
        let rsp = uc.uc_mcontext.gregs[libc::REG_RSP as usize] as usize;
        let rbp = uc.uc_mcontext.gregs[libc::REG_RBP as usize] as usize;
        (rip, 0, rsp, rbp)
    }

    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    unsafe fn extract_regs(_ucontext: *const c_void) -> (usize, usize, usize, usize) {
        (0, 0, 0, 0)
    }

    unsafe fn write_stderr_all(bytes: &[u8]) {
        let mut off = 0usize;
        while off < bytes.len() {
            let n = libc::write(
                libc::STDERR_FILENO,
                bytes.as_ptr().add(off) as *const c_void,
                bytes.len() - off,
            );
            if n <= 0 {
                break;
            }
            off += n as usize;
        }
    }

    unsafe extern "C" fn crash_signal_handler(
        sig: libc::c_int,
        info: *mut libc::siginfo_t,
        ucontext: *mut c_void,
    ) {
        let si_addr = if info.is_null() {
            0usize
        } else {
            (*info).si_addr() as usize
        };
        let si_code = if info.is_null() { 0 } else { (*info).si_code };
        let (pc, lr, sp, fp) = extract_regs(ucontext);

        let g_base = GUEST_MEM_BASE.load(Ordering::Acquire);
        let g_limit = GUEST_MEM_LIMIT.load(Ordering::Acquire);
        let cpu_ptr = ACTIVE_CPU_PTR.load(Ordering::Acquire) as *const GuestCpu;
        let tid = ACTIVE_TID.load(Ordering::Acquire);

        let mut fmt = StackFmt::new();
        fmt.push_str("\n[crash] sig=");
        fmt.push_i64(i64::from(sig));
        fmt.push_str(" (");
        fmt.push_str(signal_name(sig));
        fmt.push_str(") code=");
        fmt.push_i64(i64::from(si_code));
        fmt.push_str(" si_addr=");
        fmt.push_hex(si_addr, 8);
        if let Some(off) = guest_addr_offset(si_addr, g_base, g_limit) {
            fmt.push_str(" guest_off=");
            fmt.push_hex(off, 8);
        } else {
            fmt.push_str(" outside_guest");
        }
        fmt.push_str(" pc=");
        fmt.push_hex(pc, 8);
        fmt.push_str(" lr=");
        fmt.push_hex(lr, 8);
        fmt.push_str(" sp=");
        fmt.push_hex(sp, 8);
        fmt.push_str(" tid=");
        fmt.push_u64(u64::from(tid));

        if !cpu_ptr.is_null() {
            let cpu = &*cpu_ptr;
            fmt.push_str(" trap_va=");
            fmt.push_hex(cpu.regs[11] as usize, 8);
            fmt.push_str(" esp=");
            fmt.push_hex(cpu.regs[4] as usize, 8);
        }

        let api_ptr = LAST_API_PTR.load(Ordering::Relaxed) as *const u8;
        let api_len = LAST_API_LEN.load(Ordering::Relaxed);
        if !api_ptr.is_null() && api_len > 0 && api_len <= 128 {
            fmt.push_str(" last_api=");
            fmt.push_bytes(std::slice::from_raw_parts(api_ptr, api_len));
        }
        fmt.push_str("\n");
        write_stderr_all(fmt.as_bytes());

        if !cpu_ptr.is_null() {
            let cpu = &*cpu_ptr;
            let mut rfmt = StackFmt::new();
            rfmt.push_str("[crash] regs");
            let names = ["eax", "ecx", "edx", "ebx", "esp", "ebp", "esi", "edi"];
            for (idx, name) in names.iter().enumerate() {
                rfmt.push_str(" ");
                rfmt.push_str(name);
                rfmt.push_str("=");
                rfmt.push_hex(cpu.regs[idx] as usize, 8);
            }
            rfmt.push_str(" abort=");
            rfmt.push_u64(u64::from(cpu.abort_flag));
            rfmt.push_str("\n");
            write_stderr_all(rfmt.as_bytes());
        }

        if pc != 0 {
            let mut dl: libc::Dl_info = std::mem::zeroed();
            if libc::dladdr(pc as *const c_void, &mut dl) != 0 {
                let mut dfmt = StackFmt::new();
                dfmt.push_str("[crash] dladdr file=");
                dfmt.push_cstr_ptr(dl.dli_fname, 192);
                dfmt.push_str(" sym=");
                dfmt.push_cstr_ptr(dl.dli_sname, 128);
                dfmt.push_str(" off=");
                dfmt.push_hex(pc.saturating_sub(dl.dli_fbase as usize), 4);
                dfmt.push_str("\n");
                write_stderr_all(dfmt.as_bytes());
            }
        }

        // Walk up to 8 frame-pointer frames (strictly monotonic within 512 KiB of sp) to expose callers.
        let mut cur_fp = fp;
        let max_fp = sp.saturating_add(512 * 1024);
        for depth in 0..8u64 {
            if cur_fp < sp || cur_fp >= max_fp || (cur_fp & 7) != 0 {
                break;
            }
            let next_fp = *(cur_fp as *const usize);
            let ret_pc = *((cur_fp + std::mem::size_of::<usize>()) as *const usize);
            if ret_pc == 0 {
                break;
            }
            let mut bfmt = StackFmt::new();
            bfmt.push_str("[crash] bt#");
            bfmt.push_u64(depth);
            bfmt.push_str(" pc=");
            bfmt.push_hex(ret_pc, 8);
            let mut dl: libc::Dl_info = std::mem::zeroed();
            if libc::dladdr(ret_pc as *const c_void, &mut dl) != 0 {
                bfmt.push_str(" ");
                bfmt.push_cstr_ptr(dl.dli_fname, 128);
                bfmt.push_str("+");
                bfmt.push_hex(ret_pc.saturating_sub(dl.dli_fbase as usize), 4);
            }
            bfmt.push_str("\n");
            write_stderr_all(bfmt.as_bytes());
            if next_fp <= cur_fp {
                break;
            }
            cur_fp = next_fp;
        }

        // Disposition was reset by SA_RESETHAND, so raise terminates with original signal.
        libc::raise(sig);
    }

    pub fn install_signal_handlers() {
        const ALTSTACK_BYTES: usize = 64 * 1024;
        unsafe {
            let mem = libc::malloc(ALTSTACK_BYTES);
            if !mem.is_null() {
                let ss = libc::stack_t {
                    ss_sp: mem,
                    ss_flags: 0,
                    ss_size: ALTSTACK_BYTES,
                };
                if libc::sigaltstack(&ss, std::ptr::null_mut()) != 0 {
                    libc::free(mem);
                }
            }

            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = crash_signal_handler as *const () as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_RESETHAND;

            for sig in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE] {
                let _ = libc::sigaction(sig, &sa, std::ptr::null_mut());
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod linux_imp {
    pub fn install_signal_handlers() {}
}

/// Install async-signal-safe `SIGSEGV` / `SIGBUS` / `SIGILL` / `SIGFPE` crash logging.
pub fn install_signal_handlers() {
    linux_imp::install_signal_handlers();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_formatter_renders_hex_dec_and_guest_offsets() {
        let mut f = StackFmt::new();
        f.push_str("sig=");
        f.push_i64(11);
        f.push_str(" guest_off=");
        f.push_hex(0x0049_91b0, 8);
        f.push_str(" tid=");
        f.push_u64(1);
        assert_eq!(
            std::str::from_utf8(f.as_bytes()).unwrap(),
            "sig=11 guest_off=0x004991b0 tid=1"
        );

        let base = 0x7000_0000_0000usize;
        let limit = 0x1_0400_0000usize;
        assert_eq!(guest_addr_offset(base + 0x1234, base, limit), Some(0x1234));
        assert_eq!(guest_addr_offset(base - 1, base, limit), None);
        assert_eq!(guest_addr_offset(base + limit, base, limit), None);
        assert_eq!(guest_addr_offset(0x1234, 0, limit), None);
    }

    #[test]
    fn install_signal_handlers_and_guard_roundtrip() {
        install_signal_handlers();
        set_last_api("Surface_Blt");
        assert_eq!(LAST_API_LEN.load(Ordering::Relaxed), "Surface_Blt".len());
        let dummy = 0x1000usize as *const GuestCpu;
        {
            let _g = ActiveCpuGuard::enter(dummy, 7);
            assert_eq!(ACTIVE_CPU_PTR.load(Ordering::Relaxed), dummy as usize);
            assert_eq!(ACTIVE_TID.load(Ordering::Relaxed), 7);
        }
        assert_eq!(ACTIVE_CPU_PTR.load(Ordering::Relaxed), 0);
        assert_eq!(ACTIVE_TID.load(Ordering::Relaxed), 0);
    }
}
