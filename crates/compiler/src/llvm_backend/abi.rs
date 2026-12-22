//! Guest-host 5-symbol `libsims_guest.so` ABI constants (compatible with `sims-host`).
//!
//! External boundary: 5 `sims_guest_*` exports accepting `GuestCpu *cpu, uint8_t *mem`.
//! Internal compiled code: LLVM `fastcc` functions keeping `eax..edi` + `mem` + `cpu` in
//! ARM64 hardware registers (`w0..w7`, `x8`, `x9`) and returning updated registers by value.

pub const SIMS_GUEST_ABI_VERSION: u32 = 1;

pub const ACTUAL_RETURN_UNWIND: u32 = 0xFFFF_FFFE;
pub const ACTUAL_RETURN_NONE: u32 = 0xFFFF_FFFF;

pub const API_BASE: u32 = 0x0080_0000;
pub const API_END: u32 = 0x0090_0000;
pub const TAB_ADDR: u32 = 0x00A0_0000;
pub const COMMAND_LINE_ADDR: u32 = 0x00D0_0000;
pub const FP_OFFSET: u32 = 0x0400;
pub const CONTROL_WORD_INIT: u32 = 0x037F;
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
