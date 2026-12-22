//! PE image mapper, IAT patcher, and DLL initialization order for `sims-host`.

use crate::guest_abi::LoadedModuleInfo;
use crate::host_memory::SharedGuestMemory;
use anyhow::{bail, Context, Result};
use sims_compiler::{complete_profile_json, Compiler, LoadPlan, ModuleMetadata};
use sims_runtime::{
    kernel::{manifest, resolve, Api, Kernel},
    GuestMemory, Process,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

pub const ALLOCATION_START: u32 = 0x0100_0000;
pub const MAIN_TEB: u32 = 0x1f00_0000;
pub const MAIN_STACK_BASE: u32 = 0x00ef_f010;

pub fn build_load_plan(game_dir: &Path) -> Result<(LoadPlan, Vec<String>)> {
    let profile: serde_json::Value =
        serde_json::from_str(complete_profile_json()).context("parse profile JSON")?;

    let exe_path = game_dir.join("Sims.exe");
    let exe_bytes = fs::read(&exe_path).with_context(|| format!("read {}", exe_path.display()))?;
    let mut compiler =
        Compiler::new(&exe_bytes).map_err(|e| anyhow::anyhow!("Compiler::new: {e}"))?;
    let mut image_paths = vec!["C:\\Sims\\Sims.exe".to_string()];

    if let Some(mods) = profile["modules"].as_array() {
        for m in mods {
            let name = m["name"].as_str().context("module name missing")?;
            let base = m["base"].as_u64().context("module base missing")? as u32;
            let mod_path = game_dir.join(name);
            let mod_bytes =
                fs::read(&mod_path).with_context(|| format!("read {}", mod_path.display()))?;
            compiler
                .add_module(&mod_bytes, base)
                .map_err(|e| anyhow::anyhow!("add_module({name} @ {base:#x}): {e}"))?;
            image_paths.push(format!("C:\\Sims\\{name}"));
        }
    }

    Ok((compiler.load_plan(), image_paths))
}

pub fn map_guest_memory<M: GuestMemory>(
    process: &mut Process<M>,
    kernel: &mut Kernel,
    shared_mem: &SharedGuestMemory,
    info: &LoadedModuleInfo,
    plan: &LoadPlan,
    command_line: &str,
) -> Result<()> {
    let cmd_addr = info.command_line_addr;
    if !(0x10000..=0xffff_f000).contains(&cmd_addr) || !cmd_addr.is_multiple_of(4096) {
        bail!("invalid command_line_addr {cmd_addr:#x}");
    }
    if command_line.contains('\0') || command_line.len() + 1 > 4096 {
        bail!("command line must fit in 4096 bytes with no NULs");
    }

    process
        .reserve(0, 0x10000)
        .map_err(|e| anyhow::anyhow!("reserve(0): {e}"))?;
    let api_span = info.api_end.saturating_sub(info.api_base).max(0x10_0000);
    process
        .reserve(info.api_base, api_span)
        .map_err(|e| anyhow::anyhow!("reserve(API_BASE): {e}"))?;
    process
        .adopt(0x00e0_0000, 0x10_0000, true)
        .map_err(|e| anyhow::anyhow!("adopt(stack): {e}"))?;
    process
        .adopt(MAIN_TEB, 0x10000, true)
        .map_err(|e| anyhow::anyhow!("adopt(MAIN_TEB): {e}"))?;
    process
        .adopt(cmd_addr, 4096, true)
        .map_err(|e| anyhow::anyhow!("adopt(commandLine): {e}"))?;

    for image in &plan.images {
        process
            .adopt(image.base, image.size_of_image, true)
            .map_err(|e| anyhow::anyhow!("adopt(image @ {:#x}): {e}", image.base))?;
    }

    for span in &plan.spans {
        let slice = &plan.bytes[span.offset..span.offset + span.length as usize];
        shared_mem
            .write_bytes(span.address, slice)
            .map_err(|e| anyhow::anyhow!("write span @ {:#x}: {e}", span.address))?;
    }

    let mut cmd_bytes = command_line.as_bytes().to_vec();
    cmd_bytes.push(0);
    process
        .write(cmd_addr, &cmd_bytes)
        .map_err(|e| anyhow::anyhow!("write commandLine: {e}"))?;
    kernel
        .set_command_line(process, cmd_addr)
        .map_err(|e| anyhow::anyhow!("set_command_line: {e}"))?;

    for (offset, value) in [
        (0x00u32, 0xffff_ffffu32),
        (0x04, 0x00f0_0000),
        (0x08, 0x00e0_0000),
        (0x18, MAIN_TEB),
        (0x24, 1),
    ] {
        shared_mem
            .write_u32(MAIN_TEB + offset, value)
            .map_err(|e| anyhow::anyhow!("write TEB+{offset:#x}: {e}"))?;
    }

    Ok(())
}

#[derive(Clone, Debug)]
pub struct Binding {
    pub label: String,
    pub api: Option<Api>,
}

pub struct PreparedImports {
    pub bindings: Vec<Binding>,
}

pub fn prepare_imports(
    kernel: &mut Kernel,
    plan: &LoadPlan,
    image_paths: &[String],
    info: &LoadedModuleInfo,
    shared_mem: &SharedGuestMemory,
) -> Result<PreparedImports> {
    let api_base = info.api_base;
    let api_end = info.api_end;
    let mut static_imports = Vec::new();
    for image in &plan.images {
        static_imports.extend(image.imports.iter().cloned());
    }

    let mut bindings: Vec<Binding> = static_imports
        .iter()
        .map(|imp| {
            let name = match &imp.name {
                Some(n) => n.clone(),
                None => format!("#{}", imp.ordinal.unwrap_or(0)),
            };
            Binding {
                label: format!("{}!{name}", imp.dll),
                api: resolve(&imp.dll, &name),
            }
        })
        .collect();

    let native_apis = manifest();
    let mut native_dlls = HashSet::new();
    let mut native_bindings_json = Vec::with_capacity(native_apis.len());

    for &api in native_apis {
        let address = api_base + (bindings.len() as u32) * 4;
        bindings.push(Binding {
            label: format!("{}!{}", api.dll, api.name),
            api: Some(api),
        });
        native_dlls.insert(api.dll.to_string());
        native_bindings_json.push(serde_json::json!({
            "dll": api.dll,
            "name": api.name,
            "address": address,
        }));
    }

    let end_needed = api_base.saturating_add((bindings.len() as u32) * 4);
    if end_needed > api_end {
        bail!(
            "Import slot range exceeded: need {end_needed:#x}, api_end={api_end:#x} ({} bindings)",
            bindings.len()
        );
    }

    let mut images_json = Vec::with_capacity(plan.images.len());
    for (idx, image) in plan.images.iter().enumerate() {
        let mut val = serde_json::to_value(image)?;
        if let Some(obj) = val.as_object_mut() {
            if let Some(path) = image_paths.get(idx) {
                obj.insert("path".to_string(), serde_json::Value::String(path.clone()));
            }
        }
        images_json.push(val);
    }
    let mut native_dlls_vec: Vec<String> = native_dlls.into_iter().collect();
    native_dlls_vec.sort();

    let module_config = serde_json::json!({
        "images": images_json,
        "nativeDlls": native_dlls_vec,
        "nativeBindings": native_bindings_json,
    });
    kernel
        .install_modules(&module_config.to_string())
        .map_err(|e| anyhow::anyhow!("install_modules: {e}"))?;

    for (index, imp) in static_imports.iter().enumerate() {
        let resolved = match &imp.name {
            Some(name) => kernel.export_address(&imp.dll, Some(name), None),
            None => kernel.export_address(&imp.dll, None, imp.ordinal),
        };
        let address = resolved.unwrap_or(api_base + (index as u32) * 4);
        shared_mem
            .write_u32(imp.iat_va, address)
            .map_err(|e| anyhow::anyhow!("patch IAT {:#x}: {e}", imp.iat_va))?;
    }

    Ok(PreparedImports { bindings })
}

/// Reconstruct the exact `PreparedImports` binding slot table from `libsims_guest.so` metadata
/// without re-reading PE binaries or modifying restored guest RAM (used on warm-snapshot restore).
pub fn prepare_bindings_from_metadata(info: &LoadedModuleInfo) -> Result<PreparedImports> {
    #[derive(serde::Deserialize)]
    struct MetaImport {
        dll: String,
        name: Option<String>,
        ordinal: Option<u16>,
    }
    #[derive(serde::Deserialize)]
    struct MetaModule {
        imports: Vec<MetaImport>,
    }
    #[derive(serde::Deserialize)]
    struct MetaRoot {
        imports: Vec<MetaImport>,
        modules: Vec<MetaModule>,
    }

    let root: MetaRoot =
        serde_json::from_str(&info.metadata_json).context("parse guest metadata_json")?;
    let mut bindings: Vec<Binding> = Vec::new();
    for imp in root
        .imports
        .iter()
        .chain(root.modules.iter().flat_map(|m| m.imports.iter()))
    {
        let name = match &imp.name {
            Some(n) => n.clone(),
            None => format!("#{}", imp.ordinal.unwrap_or(0)),
        };
        bindings.push(Binding {
            label: format!("{}!{name}", imp.dll),
            api: resolve(&imp.dll, &name),
        });
    }
    for &api in manifest() {
        bindings.push(Binding {
            label: format!("{}!{}", api.dll, api.name),
            api: Some(api),
        });
    }
    Ok(PreparedImports { bindings })
}

pub fn initialization_order(images: &[ModuleMetadata]) -> Vec<(String, u32, u32)> {
    let mut by_name: HashMap<String, &ModuleMetadata> = HashMap::new();
    for img in images.iter().filter(|i| i.is_dll) {
        if let Some(name) = &img.name {
            by_name.insert(name.to_ascii_lowercase(), img);
        }
    }

    let mut visited = HashSet::new();
    let mut order = Vec::new();

    fn visit(
        img: &ModuleMetadata,
        by_name: &HashMap<String, &ModuleMetadata>,
        visited: &mut HashSet<u32>,
        order: &mut Vec<(String, u32, u32)>,
    ) {
        if !visited.insert(img.base) {
            return;
        }
        for dep in &img.imports {
            if let Some(&dep_mod) = by_name.get(&dep.dll.to_ascii_lowercase()) {
                visit(dep_mod, by_name, visited, order);
            }
        }
        if let Some(entry) = img.entry {
            let name = img.name.clone().unwrap_or_else(|| format!("dll@{:#x}", img.base));
            order.push((name, img.base, entry));
        }
    }

    for img in images.iter().filter(|i| i.is_dll) {
        visit(img, &by_name, &mut visited, &mut order);
    }

    order
}
