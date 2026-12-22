//! Register-pinned LLVM IR static recompilation backend (x86-32 -> LLVM IR -> ARMv8.0-A).
//!
//! Design goals:
//! - Pass `eax..edi`, `mem`, and `cpu` in ARM64 hardware registers via LLVM `fastcc`
//!   (zero `cpu->regs[]` spills across internal calls).
//! - Direct `bl` calls + native LLVM overflow/comparison intrinsics (`adds`/`subs`/`cmp`).
//! - Zero-cost inner-loop checkpoints (cooperative yields at Win32 API calls / host timer flag).
//! - Whole-program Clang/LLVM ThinLTO + PGO optimization (no manual per-function hook treadmill).
//! - Strict Cortex-A35 binary gates: ARMv8.0-A (`0` LSE), `GLIBC <= 2.36`, 5 `sims_guest_*` exports.

pub mod abi;

use crate::guestmem::GuestMem;
use crate::pe::PeInfo;
use crate::CompileError;

/// Target CPU/architecture profile for LLVM IR compilation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetArch {
    /// ARMv8.0-A Cortex-A35 (`-mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics`, `0` LSE).
    Aarch64CortexA35,
    /// Host-native target for local differential testing.
    HostNative,
}

/// Configuration for emitting a sharded LLVM IR project + Ninja/ThinLTO/PGO build files.
#[derive(Clone, Debug)]
pub struct LlvmBackendConfig {
    pub shard_count: usize,
    pub target_arch: TargetArch,
    pub enable_thin_lto: bool,
    pub pgo_profile_path: Option<String>,
    pub checked_memory: bool,
}

impl Default for LlvmBackendConfig {
    fn default() -> Self {
        Self {
            shard_count: 32,
            target_arch: TargetArch::Aarch64CortexA35,
            enable_thin_lto: true,
            pgo_profile_path: None,
            checked_memory: false,
        }
    }
}

/// Emitted LLVM IR project files ready to write to disk and build with `clang`/`lld` + `ninja`.
#[derive(Debug)]
pub struct LlvmProject {
    pub files: Vec<(String, String)>,
    pub functions_emitted: usize,
    pub diagnostics: Vec<String>,
}

/// Scaffold entry point — will emit sharded `.ll` modules, runtime bridge, and Ninja build files.
#[allow(clippy::too_many_arguments)]
pub fn emit_llvm_project(
    _image: &GuestMem,
    _base: u32,
    _entry_va: u32,
    _info: &PeInfo,
    _roots: &[u32],
    _modules: &[(u32, PeInfo)],
    _config: &LlvmBackendConfig,
) -> Result<LlvmProject, CompileError> {
    Err(CompileError(
        "llvm_backend::emit_llvm_project is scaffolded and not yet implemented (see docs/ARCHITECTURE.md)".into(),
    ))
}
