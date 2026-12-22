//! Register-pinned LLVM 16 IR static recompilation backend (x86-32 -> LLVM IR -> ARMv8.0-A).
//!
//! Architecture (`ADR-001`–`ADR-006`):
//! - Regs-First `fastcc %GuestState` calling convention pinned in ARM64 `x0..x7`
//!   (`w0..w3 = eax..ebx`, `x4 = esp|ebp`, `x5 = esi|edi`, `x6 = %cpu`, `x7 = %mem`),
//!   eliminating stack argument spills, `x19`/`x20` callee-save spills, and call-site shuffles.
//! - Direct `bl` calls + native LLVM overflow/comparison intrinsics (`adds`/`subs`/`cmp`).
//! - Zero-cost inner-loop checkpoints (cooperative yields at Win32 API boundaries).
//! - Whole-program Clang/LLVM 16 ThinLTO + PGO optimization (`build.ninja`).
//! - Strict Cortex-A35 binary gates: ARMv8.0-A (`0` LSE), `GLIBC <= 2.36`, strictly 5 exports.

pub mod abi;
pub mod build;
pub mod flags;
pub mod ir;
pub mod lower;
pub mod runtime_bridge;

use crate::frontend::{discover_program, DiscoveredFunctions, ModuleImage};
use crate::guestmem::GuestMem;
use crate::pe::PeInfo;
use crate::CompileError;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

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
    /// When `true` (ISA differential test mode), unpack/pack `cpu->regs[FLAGS]` at function
    /// entry/exit so tests can inspect every EFLAGS bit. Always `false` in production builds.
    pub sync_flags_at_boundary: bool,
}

impl Default for LlvmBackendConfig {
    fn default() -> Self {
        Self {
            shard_count: 32,
            target_arch: TargetArch::Aarch64CortexA35,
            enable_thin_lto: true,
            pgo_profile_path: None,
            checked_memory: false,
            sync_flags_at_boundary: false,
        }
    }
}

/// Emitted LLVM IR project files ready to write to disk and build with `clang-16`/`ld.lld-16` + `ninja`.
#[derive(Debug)]
pub struct LlvmProject {
    pub files: Vec<(String, String)>,
    pub functions_emitted: usize,
    pub diagnostics: Vec<String>,
}

impl LlvmProject {
    /// Write all generated `.ll`, `.c`, `.ver`, and `build.ninja` files into `dir`.
    pub fn write_to_dir(&self, dir: &Path) -> Result<(), CompileError> {
        std::fs::create_dir_all(dir)
            .map_err(|e| CompileError(format!("failed to create {}: {e}", dir.display())))?;
        std::fs::create_dir_all(dir.join("obj"))
            .map_err(|e| CompileError(format!("failed to create obj dir: {e}")))?;
        for (rel, content) in &self.files {
            let full = dir.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    CompileError(format!("failed to create {}: {e}", parent.display()))
                })?;
            }
            std::fs::write(&full, content)
                .map_err(|e| CompileError(format!("failed to write {}: {e}", full.display())))?;
        }
        Ok(())
    }
}

/// Emit a complete sharded LLVM 16 IR project from a mapped PE executable and its DLLs.
#[allow(clippy::too_many_arguments)]
pub fn emit_llvm_project(
    image: &GuestMem,
    base: u32,
    entry_va: u32,
    info: &PeInfo,
    roots: &[u32],
    modules: &[(u32, PeInfo)],
    config: &LlvmBackendConfig,
) -> Result<LlvmProject, CompileError> {
    let mod_images: Vec<_> = modules
        .iter()
        .map(|(mbase, minfo)| ModuleImage {
            base: *mbase,
            size_of_image: minfo.size_of_image,
            info: minfo,
        })
        .collect();

    let (funcs, diagnostics) = discover_program(image, base, entry_va, info, roots, &mod_images);

    // Collect static IAT VA -> import index map across main executable + mapped DLLs
    let mut iat_by_va: HashMap<u32, u32> = HashMap::new();
    let mut iat_idx: u32 = 0;
    for imp in &info.imports {
        iat_by_va.insert(imp.iat_va, iat_idx);
        iat_idx += 1;
    }
    for (mbase, minfo) in modules {
        for imp in &minfo.imports {
            let rebased_va = mbase.wrapping_add(imp.iat_va.wrapping_sub(minfo.image_base));
            iat_by_va.insert(rebased_va, iat_idx);
            iat_idx += 1;
        }
    }

    let metadata_json = serde_json::json!({
        "entryVa": entry_va,
        "funcCount": funcs.len(),
        "iatCount": iat_idx,
    })
    .to_string();

    emit_from_discovered(
        entry_va,
        &funcs,
        &iat_by_va,
        iat_idx,
        &metadata_json,
        diagnostics,
        config,
    )
}

/// Emit a sharded LLVM 16 IR project directly from pre-discovered basic blocks (also used by unit/diff tests).
pub fn emit_from_discovered(
    entry_va: u32,
    funcs: &DiscoveredFunctions,
    iat_by_va: &HashMap<u32, u32>,
    iat_count: u32,
    metadata_json: &str,
    diagnostics: Vec<String>,
    config: &LlvmBackendConfig,
) -> Result<LlvmProject, CompileError> {
    let mut sorted_vas: Vec<u32> = funcs.keys().copied().collect();
    sorted_vas.sort_unstable();
    let known_funcs: HashSet<u32> = sorted_vas.iter().copied().collect();

    let shard_count = config.shard_count.max(1).min(sorted_vas.len().max(1));
    let mut files: Vec<(String, String)> = Vec::with_capacity(shard_count + 4);
    let mut shard_names: Vec<String> = Vec::with_capacity(shard_count);

    // Round-robin or contiguous sharding by sorted VA
    let per_shard = sorted_vas.len().div_ceil(shard_count);
    for (shard_idx, chunk) in sorted_vas.chunks(per_shard.max(1)).enumerate() {
        let mut ctx = lower::LowerCtx {
            known_funcs: &known_funcs,
            iat_by_va,
            checked_memory: config.checked_memory,
            sync_flags_at_boundary: config.sync_flags_at_boundary,
            external_calls: BTreeSet::new(),
        };
        let mut defined = BTreeSet::new();
        let mut body = String::with_capacity(chunk.len() * 1024);

        for &va in chunk {
            defined.insert(va);
            let (blocks, block_index) = &funcs[&va];
            let fn_ir = lower::lower_function(va, blocks, block_index, &mut ctx);
            body.push_str(&fn_ir);
        }

        let header = ir::emit_shard_header(config.target_arch, &ctx.external_calls, &defined);
        let mut full_ir = String::with_capacity(header.len() + body.len());
        full_ir.push_str(&header);
        full_ir.push_str(&body);

        let shard_name = format!("shard_{shard_idx:02}.ll");
        shard_names.push(shard_name.clone());
        files.push((shard_name, full_ir));
    }

    if shard_names.is_empty() {
        let shard_name = "shard_00.ll".to_string();
        let empty_ir = ir::emit_shard_header(config.target_arch, &BTreeSet::new(), &BTreeSet::new());
        shard_names.push(shard_name.clone());
        files.push((shard_name, empty_ir));
    }

    files.push((
        "guest_trampoline.ll".to_string(),
        runtime_bridge::emit_trampoline_ll(config.target_arch),
    ));
    files.push((
        "guest_rt.c".to_string(),
        runtime_bridge::emit_guest_rt_c(entry_va, &sorted_vas, iat_count, metadata_json),
    ));
    files.push((
        "sims_guest.ver".to_string(),
        runtime_bridge::emit_version_script(),
    ));
    files.push((
        "build.ninja".to_string(),
        build::emit_build_ninja(&shard_names, config),
    ));

    Ok(LlvmProject {
        files,
        functions_emitted: sorted_vas.len(),
        diagnostics,
    })
}

#[cfg(test)]
mod tests;
