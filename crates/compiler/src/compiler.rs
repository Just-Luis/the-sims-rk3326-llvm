//! PE32 image loader, relocation planner, and entry point for discovery & LLVM IR emission.

use crate::frontend::{discover_program, DiscoveredFunctions, ModuleImage};
use crate::guestmem::GuestMem;
use crate::llvm_backend::abi;
use crate::pe::{self, PeInfo};
use serde::Serialize;
use std::fmt;

/// An invalid executable or module mapping.
#[derive(Debug)]
pub struct CompileError(pub(crate) String);

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CompileError {}

impl From<String> for CompileError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

/// Load addresses and import/export metadata for a mapped PE image.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleMetadata {
    pub name: Option<String>,
    pub entry: Option<u32>,
    pub is_dll: bool,
    pub exports: Vec<crate::pe::PeExport>,
    pub base: u32,
    pub preferred_base: u32,
    pub size_of_image: u32,
    pub imports: Vec<crate::pe::PeImport>,
}

impl ModuleMetadata {
    pub(crate) fn mapped(base: u32, info: &PeInfo) -> Self {
        let imports = info
            .imports
            .iter()
            .cloned()
            .map(|mut import| {
                import.iat_va = base + (import.iat_va - info.image_base);
                import
            })
            .collect();
        let exports = info
            .exports
            .iter()
            .cloned()
            .map(|mut export| {
                if let pe::ExportTarget::Address { address } = &mut export.target {
                    *address = base + (*address - info.image_base);
                }
                export
            })
            .collect();
        Self {
            name: info.name.clone(),
            entry: (info.entry_va != info.image_base)
                .then(|| base + (info.entry_va - info.image_base)),
            is_dll: info.is_dll,
            exports,
            base,
            preferred_base: info.image_base,
            size_of_image: info.size_of_image,
            imports,
        }
    }
}

/// Owns a sparse guest image for PE relocation, x86 discovery, and LLVM IR static recompilation.
pub struct Compiler {
    memory: GuestMem,
    executable: PeInfo,
    modules: Vec<(u32, PeInfo)>,
    relocation_spans: Vec<(u32, u32)>,
}

impl Compiler {
    pub fn new(executable: &[u8]) -> Result<Self, CompileError> {
        let info = pe::parse(executable)?;
        let mut memory = GuestMem::new();
        map_image(&mut memory, executable, &info, info.image_base)?;
        Ok(Self {
            memory,
            executable: info,
            modules: Vec::new(),
            relocation_spans: Vec::new(),
        })
    }

    /// Map a DLL at its runtime load address before discovering its functions.
    pub fn add_module(&mut self, bytes: &[u8], base: u32) -> Result<(), CompileError> {
        let info = pe::parse(bytes)?;
        let relocations = pe::relocations(bytes, &info, base)?;
        let start = u64::from(base);
        let end = start + u64::from(info.size_of_image);
        let overlaps = |existing_base: u32, existing_size: u32| {
            start < u64::from(existing_base) + u64::from(existing_size)
                && u64::from(existing_base) < end
        };
        if overlaps(self.executable.image_base, self.executable.size_of_image)
            || self
                .modules
                .iter()
                .any(|(base, module)| overlaps(*base, module.size_of_image))
        {
            return Err(CompileError(format!(
                "module at {base:#x} overlaps an existing image"
            )));
        }
        map_image(&mut self.memory, bytes, &info, base)?;
        let delta = base.wrapping_sub(info.image_base);
        for address in relocations {
            let value = self.memory.u32_le(address as usize).wrapping_add(delta);
            self.memory.write_u32(address as usize, value);
            let rva = address - base;
            let initialized = rva + 4 <= info.size_of_headers
                || info.sections.iter().any(|section| {
                    rva >= section.rva && rva + 4 <= section.rva + section.size_of_raw_data
                });
            if !initialized {
                self.relocation_spans.push((address, 4));
            }
        }
        self.modules.push((base, info));
        Ok(())
    }

    /// Snapshot mapped PE bytes after relocation, separate from compiler-owned memory.
    pub fn load_plan(&self) -> crate::LoadPlan {
        let images = std::iter::once((self.executable.image_base, &self.executable))
            .chain(self.modules.iter().map(|(base, info)| (*base, info)));
        let mut plan = crate::LoadPlan::default();
        for (base, info) in images {
            plan.images.push(ModuleMetadata::mapped(base, info));
            plan.append(&self.memory, base, info.size_of_headers);
            for section in &info.sections {
                plan.append(&self.memory, base + section.rva, section.size_of_raw_data);
            }
            for &(address, length) in &self.relocation_spans {
                if address >= base
                    && u64::from(address) < u64::from(base) + u64::from(info.size_of_image)
                {
                    plan.append(&self.memory, address, length);
                }
            }
        }
        plan
    }

    /// Run PE/x86 function & basic-block discovery across the main executable and all mapped DLLs.
    pub fn discover(&self, roots: &[u32]) -> (DiscoveredFunctions, Vec<String>) {
        let modules: Vec<_> = self
            .modules
            .iter()
            .map(|(base, info)| ModuleImage {
                base: *base,
                size_of_image: info.size_of_image,
                info,
            })
            .collect();
        discover_program(
            &self.memory,
            0,
            self.executable.entry_va,
            &self.executable,
            roots,
            &modules,
        )
    }

    /// Inventory decoded guest opcodes, x87 escapes, REP/FS forms, and IAT imports.
    pub fn audit_opcodes(&self, roots: &[u32]) -> crate::audit::OpcodeAudit {
        let (funcs, diagnostics) = self.discover(roots);
        crate::audit::collect_audit(&funcs, &diagnostics, &self.executable, &self.modules)
    }

    /// Emit a register-pinned LLVM IR static recompilation project (`libsims_guest.so`).
    pub fn emit_llvm_project(
        &self,
        roots: &[u32],
        config: &crate::llvm_backend::LlvmBackendConfig,
    ) -> Result<crate::llvm_backend::LlvmProject, CompileError> {
        crate::llvm_backend::emit_llvm_project(
            &self.memory,
            0,
            self.executable.entry_va,
            &self.executable,
            roots,
            &self.modules,
            config,
        )
    }

    pub fn memory(&self) -> &GuestMem {
        &self.memory
    }

    pub fn executable(&self) -> &PeInfo {
        &self.executable
    }

    pub fn modules(&self) -> &[(u32, PeInfo)] {
        &self.modules
    }
}

fn map_image(
    memory: &mut GuestMem,
    bytes: &[u8],
    info: &PeInfo,
    base: u32,
) -> Result<(), CompileError> {
    let image_end = u64::from(base) + u64::from(info.size_of_image);
    if image_end > crate::guestmem::GUEST_SIZE as u64 {
        return Err(CompileError("image exceeds guest address space".into()));
    }
    for (start, end, name) in [
        (0, 0x1_0000, "null page"),
        (abi::API_BASE, abi::API_END, "API thunks"),
        (abi::TAB_ADDR, abi::TAB_ADDR + 0x10_0000, "function table"),
        (
            abi::COMMAND_LINE_ADDR,
            abi::COMMAND_LINE_ADDR + 4096,
            "command line",
        ),
        (0xe0_0000, 0xf0_0000, "main-thread stack"),
        (0x1f00_0000, 0x1f01_0000, "main-thread TEB"),
    ] {
        if u64::from(base) < u64::from(end) && u64::from(start) < image_end {
            return Err(CompileError(format!(
                "image at {base:#x} overlaps host {name}"
            )));
        }
    }
    if info.size_of_headers > info.size_of_image {
        return Err(CompileError("headers exceed image size".into()));
    }
    let headers = bytes
        .get(..info.size_of_headers as usize)
        .ok_or_else(|| CompileError("truncated PE headers".into()))?;
    let mut sections = Vec::new();
    for section in &info.sections {
        if section.size_of_raw_data == 0 {
            continue;
        }
        let start = section.file_offset as usize;
        let end = start
            .checked_add(section.size_of_raw_data as usize)
            .ok_or_else(|| CompileError("section range overflow".into()))?;
        let data = bytes
            .get(start..end)
            .ok_or_else(|| CompileError("truncated PE section".into()))?;
        let address = u64::from(base) + u64::from(section.rva);
        if address + data.len() as u64 > image_end {
            return Err(CompileError("section exceeds image size".into()));
        }
        sections.push((address as usize, data));
    }
    memory.write(base as usize, headers);
    for (address, data) in sections {
        memory.write(address, data);
    }
    Ok(())
}
