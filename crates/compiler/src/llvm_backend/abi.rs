//! Guest-host 5-symbol `libsims_guest.so` ABI constants (compatible with `sims-host`)
//! and internal Regs-First `fastcc %GuestState` ABI (`ADR-006`).
//!
//! External boundary: strictly 5 `sims_guest_*` exports accepting `GuestCpu *cpu, uint8_t *mem`.
//! Internal compiled code: LLVM 16 `fastcc` functions pinned in `x0..x7`:
//!   `w0=eax, w1=ecx, w2=edx, w3=ebx, x4=esp|(ebp<<32), x5=esi|(edi<<32), x6=%cpu, x7=%mem`
//! returning `%GuestState = { i32, i32, i32, i32, i64, i64, ptr, ptr }` (1:1 identical layout,
//! zero stack arg spills, zero `x19`/`x20` spills, zero call-site register shuffles).

pub const SIMS_GUEST_ABI_VERSION: u32 = 1;

pub const ACTUAL_RETURN_UNWIND: u32 = 0xFFFF_FFFE;
pub const ACTUAL_RETURN_NONE: u32 = 0xFFFF_FFFF;
pub const SIMS_RESUME_RESOLVE_VA: u32 = 0xFFFF_FFFF;

pub const API_BASE: u32 = 0x0080_0000;
pub const API_END: u32 = 0x0090_0000;
pub const TAB_ADDR: u32 = 0x00A0_0000;
pub const COMMAND_LINE_ADDR: u32 = 0x00D0_0000;
pub const FP_OFFSET: u32 = 0x0400;
pub const CONTROL_WORD_INIT: u32 = 0x027F;
pub const CS_MIRROR_MAGIC: u32 = 0x4353_4D31;

/// Trap codes reported via `GuestHostCallbacks::trap`.
pub const TRAP_UNREACHABLE: u32 = 1;
pub const TRAP_UD2: u32 = 2;
pub const TRAP_INT3: u32 = 3;
pub const TRAP_DIV_ERROR: u32 = 4;
pub const TRAP_CALL_FALLTHROUGH: u32 = 5;
pub const TRAP_UNRESOLVED_CALL: u32 = 6;
pub const TRAP_MEM_OOB: u32 = 7;
pub const TRAP_UNKNOWN_HELPER: u32 = 8;

/// Indices into `GuestCpu::regs[16]`.
pub const EAX: u8 = 0;
pub const ECX: u8 = 1;
pub const EDX: u8 = 2;
pub const EBX: u8 = 3;
pub const ESP: u8 = 4;
pub const EBP: u8 = 5;
pub const ESI: u8 = 6;
pub const EDI: u8 = 7;
pub const FLAGS: u8 = 8;
pub const FP_TOP: u8 = 9;
pub const FP_STATUS: u8 = 10;
pub const TRAP_VA: u8 = 11;
pub const CALL_TARGET: u8 = 12;
pub const RESUME_NEXT: u8 = 13;
pub const ACTUAL_RETURN: u8 = 14;
pub const TEB_BASE: u8 = 15;

/// Byte offsets inside `GuestCpu` (must match `crates/native-host/src/guest_abi.rs`).
pub const CPU_OFF_REGS: u32 = 0;
pub const CPU_OFF_FP_CONTROL: u32 = 64;
pub const CPU_OFF_CHECKPOINT_BUDGET: u32 = 68;
pub const CPU_OFF_ABORT_FLAG: u32 = 72;
pub const CPU_OFF_HOOK_MASK: u32 = 76;
pub const CPU_OFF_FP_REGS: u32 = 80;
pub const CPU_OFF_HOST: u32 = 144;
pub const CPU_OFF_MEM_SIZE: u32 = 152;
pub const CPU_OFF_THREAD_ID: u32 = 160;
pub const CPU_OFF_FPU_DIRTY: u32 = 164;
pub const CPU_OFF_ICACHE: u32 = 168;

/// Byte offset of `cpu->regs[idx]`.
pub const fn cpu_reg_offset(idx: u8) -> u32 {
    CPU_OFF_REGS + (idx as u32) * 4
}

/// LLVM IR struct type definition for the Regs-First `fastcc` ABI (`ADR-006`).
pub const GUEST_STATE_TYPE_DEF: &str =
    "%GuestState = type { i32, i32, i32, i32, i64, i64, ptr, ptr }";

/// LLVM IR formal parameter list for internal compiled guest functions.
pub const GUEST_FN_PARAMS: &str = "i32 %in_eax, i32 %in_ecx, i32 %in_edx, i32 %in_ebx, i64 %in_sp_bp, i64 %in_si_di, ptr noalias %cpu, ptr noalias %mem";

/// LLVM IR parameter type list for function declarations & indirect calls.
pub const GUEST_FN_PARAM_TYPES: &str = "i32, i32, i32, i32, i64, i64, ptr, ptr";

/// Standard x86 EFLAGS bit masks.
pub const EFLAG_CF: u32 = 1 << 0;
pub const EFLAG_RESERVED1: u32 = 1 << 1;
pub const EFLAG_PF: u32 = 1 << 2;
pub const EFLAG_AF: u32 = 1 << 4;
pub const EFLAG_ZF: u32 = 1 << 6;
pub const EFLAG_SF: u32 = 1 << 7;
pub const EFLAG_DF: u32 = 1 << 10;
pub const EFLAG_OF: u32 = 1 << 11;

/// Optional Bucket #1 hook domain bit masks (must match `crates/native-host/src/guest_abi.rs`).
pub const SIMS_HOOK_STRING_HASH: u32 = 1 << 0;
pub const SIMS_HOOK_COMPOSITOR_565: u32 = 1 << 1;
pub const SIMS_HOOK_STATIC_FTOL: u32 = 1 << 3;
pub const SIMS_HOOK_IAT_SHIMS: u32 = 1 << 4;
pub const SIMS_HOOK_2D_BLIT: u32 = 1 << 5;
pub const SIMS_HOOK_ISO_RENDER: u32 = 1 << 6;
pub const SIMS_HOOK_CONTAINERS: u32 = 1 << 7;
pub const SIMS_HOOK_AUDIO: u32 = 1 << 8;
pub const SIMS_HOOK_PAN: u32 = 1 << 9;

/// 19 Zero-FFI Win32 IAT leaf shims (Bucket 1A: 9 `user32` Rect*, 5 `kernel32` Interlocked*,
/// 2 `kernel32` CriticalSection via guest-RAM `CS_MIRROR_MAGIC` mirror, plus M8.2 stateless
/// `LCMapStringW`, `MultiByteToWideChar`, `WideCharToMultiByte` fast-paths; strictly `0` LSE).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InlineApi {
    OffsetRect,
    InflateRect,
    SetRect,
    SetRectEmpty,
    CopyRect,
    IntersectRect,
    UnionRect,
    IsRectEmpty,
    PtInRect,
    InterlockedIncrement,
    InterlockedDecrement,
    InterlockedExchange,
    InterlockedExchangeAdd,
    InterlockedCompareExchange,
    EnterCriticalSection,
    LeaveCriticalSection,
    LcMapStringW,
    MultiByteToWideChar,
    WideCharToMultiByte,
    MsvcrtFtol,
}

impl InlineApi {
    pub const ALL: [Self; 20] = [
        Self::OffsetRect,
        Self::InflateRect,
        Self::SetRect,
        Self::SetRectEmpty,
        Self::CopyRect,
        Self::IntersectRect,
        Self::UnionRect,
        Self::IsRectEmpty,
        Self::PtInRect,
        Self::InterlockedIncrement,
        Self::InterlockedDecrement,
        Self::InterlockedExchange,
        Self::InterlockedExchangeAdd,
        Self::InterlockedCompareExchange,
        Self::EnterCriticalSection,
        Self::LeaveCriticalSection,
        Self::LcMapStringW,
        Self::MultiByteToWideChar,
        Self::WideCharToMultiByte,
        Self::MsvcrtFtol,
    ];

    pub const fn suffix(self) -> &'static str {
        match self {
            Self::OffsetRect => "offset_rect",
            Self::InflateRect => "inflate_rect",
            Self::SetRect => "set_rect",
            Self::SetRectEmpty => "set_rect_empty",
            Self::CopyRect => "copy_rect",
            Self::IntersectRect => "intersect_rect",
            Self::UnionRect => "union_rect",
            Self::IsRectEmpty => "is_rect_empty",
            Self::PtInRect => "pt_in_rect",
            Self::InterlockedIncrement => "interlocked_inc",
            Self::InterlockedDecrement => "interlocked_dec",
            Self::InterlockedExchange => "interlocked_xchg",
            Self::InterlockedExchangeAdd => "interlocked_xadd",
            Self::InterlockedCompareExchange => "interlocked_cmpxchg",
            Self::EnterCriticalSection => "enter_cs",
            Self::LeaveCriticalSection => "leave_cs",
            Self::LcMapStringW => "lc_map_string_w",
            Self::MultiByteToWideChar => "mb_to_wc",
            Self::WideCharToMultiByte => "wc_to_mb",
            Self::MsvcrtFtol => "msvcrt_ftol",
        }
    }

    pub const fn arity(self) -> u32 {
        match self {
            Self::WideCharToMultiByte => 8,
            Self::LcMapStringW | Self::MultiByteToWideChar => 6,
            Self::SetRect => 5,
            Self::OffsetRect
            | Self::InflateRect
            | Self::IntersectRect
            | Self::UnionRect
            | Self::PtInRect
            | Self::InterlockedCompareExchange => 3,
            Self::CopyRect | Self::InterlockedExchange | Self::InterlockedExchangeAdd => 2,
            Self::SetRectEmpty
            | Self::IsRectEmpty
            | Self::InterlockedIncrement
            | Self::InterlockedDecrement
            | Self::EnterCriticalSection
            | Self::LeaveCriticalSection => 1,
            Self::MsvcrtFtol => 0,
        }
    }
}

/// Match a PE `(dll, name)` import to one of the 20 zero-FFI Win32 IAT leaf shims.
pub fn match_inline_api(dll: &str, name: &str) -> Option<InlineApi> {
    let lower = dll.to_ascii_lowercase();
    let stem = lower.strip_suffix(".dll").unwrap_or(&lower);
    match (stem, name) {
        ("user32", "OffsetRect") => Some(InlineApi::OffsetRect),
        ("user32", "InflateRect") => Some(InlineApi::InflateRect),
        ("user32", "SetRect") => Some(InlineApi::SetRect),
        ("user32", "SetRectEmpty") => Some(InlineApi::SetRectEmpty),
        ("user32", "CopyRect") => Some(InlineApi::CopyRect),
        ("user32", "IntersectRect") => Some(InlineApi::IntersectRect),
        ("user32", "UnionRect") => Some(InlineApi::UnionRect),
        ("user32", "IsRectEmpty") => Some(InlineApi::IsRectEmpty),
        ("user32", "PtInRect") => Some(InlineApi::PtInRect),
        ("kernel32", "InterlockedIncrement") => Some(InlineApi::InterlockedIncrement),
        ("kernel32", "InterlockedDecrement") => Some(InlineApi::InterlockedDecrement),
        ("kernel32", "InterlockedExchange") => Some(InlineApi::InterlockedExchange),
        ("kernel32", "InterlockedExchangeAdd") => Some(InlineApi::InterlockedExchangeAdd),
        ("kernel32", "InterlockedCompareExchange") => Some(InlineApi::InterlockedCompareExchange),
        ("kernel32", "EnterCriticalSection") => Some(InlineApi::EnterCriticalSection),
        ("kernel32", "LeaveCriticalSection") => Some(InlineApi::LeaveCriticalSection),
        ("kernel32", "LCMapStringW") => Some(InlineApi::LcMapStringW),
        ("kernel32", "MultiByteToWideChar") => Some(InlineApi::MultiByteToWideChar),
        ("kernel32", "WideCharToMultiByte") => Some(InlineApi::WideCharToMultiByte),
        ("msvcrt", "_ftol") => Some(InlineApi::MsvcrtFtol),
        _ => None,
    }
}
