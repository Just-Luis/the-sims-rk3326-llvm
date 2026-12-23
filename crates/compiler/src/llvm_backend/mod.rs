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
pub mod hooks;
pub mod ir;
pub mod lower;
pub mod lower_alu;
pub mod lower_bits_strings;
pub mod lower_fpu;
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
    pub pgo_generate: bool,
    pub pgo_profile_path: Option<String>,
    /// Optional set of executed guest function VAs from `sims.profdata`. When set, functions in
    /// this set compile at full `-O2` + ThinLTO + PGO while `0`-count cold functions retain
    /// `minsize optsize` to stay comfortably within the RK3326 `.text <= 25.00 MiB` budget.
    pub pgo_hot_funcs: Option<HashSet<u32>>,
    /// Optimization level override for Clang/ThinLTO (`"Os"`, `"O2"`, or `"O3"`).
    /// When `None`, defaults to `"O3"` for PGO-use, `"O2"` for PGO-generate, and `"Os"` otherwise.
    pub opt_level: Option<String>,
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
            pgo_generate: false,
            pgo_profile_path: None,
            pgo_hot_funcs: None,
            opt_level: None,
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

    // Collect static Win32 IAT VA -> synthetic API VA (`API_BASE + idx * 4`) map across main exe
    // and mapped DLLs. Slot indices MUST match `sims-host`'s `linker.rs::prepare_imports` order
    // (every import consumes a slot index, while imports belonging to mapped guest DLLs like
    // `gimex.dll` / `ijl10.dll` are omitted from `iat_by_va` so calls read their patched guest
    // code VA from guest RAM at runtime).
    let mapped_dlls: HashSet<String> = modules
        .iter()
        .filter_map(|(_, minfo)| minfo.name.as_ref().map(|n| n.to_ascii_lowercase()))
        .collect();
    let mut iat_by_va: HashMap<u32, u32> = HashMap::new();
    let mut iat_shims: HashMap<u32, abi::InlineApi> = HashMap::new();
    let mut shim_api_entries: Vec<(u32, u8)> = Vec::new();
    let mut iat_idx: u32 = 0;
    for imp in &info.imports {
        if !mapped_dlls.contains(&imp.dll.to_ascii_lowercase()) {
            let api_va = abi::API_BASE + iat_idx * 4;
            iat_by_va.insert(imp.iat_va, api_va);
            if let Some(shim) = imp
                .name
                .as_deref()
                .and_then(|n| abi::match_inline_api(&imp.dll, n))
            {
                iat_shims.insert(imp.iat_va, shim);
                if let Some(pos) = abi::InlineApi::ALL.iter().position(|&a| a == shim) {
                    shim_api_entries.push((api_va, pos as u8));
                }
            }
        }
        iat_idx += 1;
    }
    for (mbase, minfo) in modules {
        for imp in &minfo.imports {
            let rebased_va = mbase.wrapping_add(imp.iat_va.wrapping_sub(minfo.image_base));
            if !mapped_dlls.contains(&imp.dll.to_ascii_lowercase()) {
                let api_va = abi::API_BASE + iat_idx * 4;
                iat_by_va.insert(rebased_va, api_va);
                if let Some(shim) = imp
                    .name
                    .as_deref()
                    .and_then(|n| abi::match_inline_api(&imp.dll, n))
                {
                    iat_shims.insert(rebased_va, shim);
                    if let Some(pos) = abi::InlineApi::ALL.iter().position(|&a| a == shim) {
                        shim_api_entries.push((api_va, pos as u8));
                    }
                }
            }
            iat_idx += 1;
        }
    }

    // Also register canonical `manifest()` nativeBindings slots (`API_BASE + (iat_idx + m_idx) * 4`).
    // `sims-host::linker::prepare_imports` patches guest IAT slots and `GetProcAddress` with these
    // lowercase `nativeBindings` addresses, so indirect `call reg` dispatches (e.g. MSVC caching
    // `InterlockedExchange`, `InterlockedDecrement`, `InflateRect` in `esi`/`edi`) arrive at
    // `rt_dispatch_import` with the manifest slot VA rather than the static IAT slot VA.
    for (m_idx, api) in sims_runtime::kernel::manifest().iter().enumerate() {
        if let Some(shim) = abi::match_inline_api(api.dll, api.name) {
            if let Some(pos) = abi::InlineApi::ALL.iter().position(|&a| a == shim) {
                let api_va = abi::API_BASE + (iat_idx + m_idx as u32) * 4;
                shim_api_entries.push((api_va, pos as u8));
            }
        }
    }

    // Detect FNV-1a-verified Bucket #1 hooks across discovered main-exe functions
    let mut hook_plans: HashMap<u32, hooks::HookPlan> = HashMap::new();
    let mut hooks_available: u32 = if iat_shims.is_empty() {
        0
    } else {
        abi::SIMS_HOOK_IAT_SHIMS
    };
    for &va in funcs.keys() {
        if let Some(plan) = hooks::detect_hook_plan(image, base, va) {
            hooks_available |= plan.bit_mask;
            hook_plans.insert(va, plan);
        }
    }

    let exe_meta = crate::ModuleMetadata::mapped(info.image_base, info);
    let mod_metas: Vec<crate::ModuleMetadata> = modules
        .iter()
        .map(|(mbase, minfo)| crate::ModuleMetadata::mapped(*mbase, minfo))
        .collect();
    let metadata_json = serde_json::json!({
        "entryVa": entry_va,
        "funcCount": funcs.len(),
        "iatCount": iat_idx,
        "imports": exe_meta.imports,
        "modules": mod_metas,
    })
    .to_string();

    // Collect read-only PE section ranges (readable, non-writable: `.rdata`, `.text`) for `!invariant.load !0`.
    let mut ro_ranges: Vec<(u32, u32)> = Vec::new();
    for sec in &info.sections {
        if (sec.characteristics & 0xC000_0000) == 0x4000_0000 && sec.virtual_size > 0 {
            let start = base.wrapping_add(sec.rva);
            let end = start.saturating_add(sec.virtual_size);
            ro_ranges.push((start, end));
        }
    }
    for (mbase, minfo) in modules {
        for sec in &minfo.sections {
            if (sec.characteristics & 0xC000_0000) == 0x4000_0000 && sec.virtual_size > 0 {
                let start = mbase.wrapping_add(sec.rva);
                let end = start.saturating_add(sec.virtual_size);
                ro_ranges.push((start, end));
            }
        }
    }

    emit_from_discovered_with_hooks(
        entry_va,
        &funcs,
        &iat_by_va,
        &iat_shims,
        &shim_api_entries,
        &hook_plans,
        &ro_ranges,
        hooks_available,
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
    let empty_shims = HashMap::new();
    let empty_plans = HashMap::new();
    emit_from_discovered_with_hooks(
        entry_va,
        funcs,
        iat_by_va,
        &empty_shims,
        &[],
        &empty_plans,
        &[],
        0,
        iat_count,
        metadata_json,
        diagnostics,
        config,
    )
}

/// Emit a sharded LLVM 16 IR project with explicit inline IAT shims and Bucket #1 hook plans.
#[allow(clippy::too_many_arguments)]
pub fn emit_from_discovered_with_hooks(
    entry_va: u32,
    funcs: &DiscoveredFunctions,
    iat_by_va: &HashMap<u32, u32>,
    iat_shims: &HashMap<u32, abi::InlineApi>,
    shim_api_entries: &[(u32, u8)],
    hook_plans: &HashMap<u32, hooks::HookPlan>,
    ro_ranges: &[(u32, u32)],
    hooks_available: u32,
    iat_count: u32,
    metadata_json: &str,
    diagnostics: Vec<String>,
    config: &LlvmBackendConfig,
) -> Result<LlvmProject, CompileError> {
    let mut sorted_vas: Vec<u32> = funcs.keys().copied().collect();
    sorted_vas.sort_unstable();
    let known_funcs: HashSet<u32> = sorted_vas.iter().copied().collect();
    let func_idx_by_va: HashMap<u32, u32> = sorted_vas
        .iter()
        .enumerate()
        .map(|(i, &va)| (va, i as u32))
        .collect();

    let shard_count = config.shard_count.max(1).min(sorted_vas.len().max(1));
    let mut files: Vec<(String, String)> = Vec::with_capacity(shard_count + 4);
    let mut shard_names: Vec<String> = Vec::with_capacity(shard_count);
    let mut resume_entries: Vec<(u32, u32)> = Vec::new();

    // Contiguous sharding by sorted VA
    let per_shard = sorted_vas.len().div_ceil(shard_count);
    for (shard_idx, chunk) in sorted_vas.chunks(per_shard.max(1)).enumerate() {
        let mut ctx = lower::LowerCtx {
            known_funcs: &known_funcs,
            iat_by_va,
            iat_shims,
            hook_plans,
            ro_ranges,
            checked_memory: config.checked_memory,
            sync_flags_at_boundary: config.sync_flags_at_boundary,
            minsize: config.pgo_profile_path.is_none() && !config.pgo_generate,
            external_calls: BTreeSet::new(),
            used_shims: BTreeSet::new(),
            used_whole_hooks: BTreeSet::new(),
            used_mid_hooks: BTreeSet::new(),
        };
        let mut defined = BTreeSet::new();
        let mut body = String::with_capacity(chunk.len() * 1024);

        for &va in chunk {
            defined.insert(va);
            let func_idx = func_idx_by_va[&va];
            let (blocks, block_index) = &funcs[&va];
            ctx.minsize = if let Some(hot) = &config.pgo_hot_funcs {
                !hot.contains(&va)
                    && !blocks
                        .iter()
                        .any(|b| b.insns.iter().any(|i| hot.contains(&i.va)))
            } else {
                config.pgo_profile_path.is_none() && !config.pgo_generate
            };
            let lowered = lower::lower_function(va, blocks, block_index, &mut ctx);
            body.push_str(&lowered.ir);
            if func_idx <= u16::MAX as u32 {
                for (ret_va, rid) in lowered.resume_points {
                    resume_entries.push((ret_va, (func_idx << 16) | u32::from(rid)));
                }
            }
        }

        let header = ir::emit_shard_header(
            config.target_arch,
            &ctx.external_calls,
            &defined,
            &ctx.used_shims,
            &ctx.used_whole_hooks,
            &ctx.used_mid_hooks,
        );
        let mut full_ir = String::with_capacity(
            header.len() + body.len() + ir::SHARD_METADATA_FOOTER.len(),
        );
        full_ir.push_str(&header);
        full_ir.push_str(&body);
        full_ir.push_str(ir::SHARD_METADATA_FOOTER);

        let shard_name = format!("shard_{shard_idx:02}.ll");
        shard_names.push(shard_name.clone());
        files.push((shard_name, full_ir));
    }

    resume_entries.sort_unstable_by_key(|&(ret_va, _)| ret_va);
    resume_entries.dedup_by_key(|entry| entry.0);

    if shard_names.is_empty() {
        let shard_name = "shard_00.ll".to_string();
        let empty_ir = ir::emit_shard_header(
            config.target_arch,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &BTreeSet::new(),
            &BTreeSet::new(),
            &BTreeSet::new(),
        );
        shard_names.push(shard_name.clone());
        files.push((shard_name, empty_ir));
    }

    files.push((
        "guest_rt.h".to_string(),
        runtime_bridge::emit_guest_rt_h(config.checked_memory),
    ));
    files.push((
        "guest_trampoline.ll".to_string(),
        runtime_bridge::emit_trampoline_ll(config.target_arch),
    ));
    files.push((
        "guest_rt.c".to_string(),
        runtime_bridge::emit_guest_rt_c(
            entry_va,
            &sorted_vas,
            &resume_entries,
            iat_count,
            hooks_available,
            shim_api_entries,
            metadata_json,
        ),
    ));
    files.push((
        "guest_kernels_b1.c".to_string(),
        include_str!("guest_kernels_b1.c").to_string(),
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
mod diff_tests_x87;
#[cfg(test)]
mod diff_tests_core;
#[cfg(test)]
mod tests;
