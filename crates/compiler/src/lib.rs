//! PE32/x86 discovery frontend and register-pinned LLVM IR static recompiler for RK3326 ARM64.

pub mod audit;
mod compiler;
pub mod frontend;
pub mod guestmem;
mod load;
pub mod llvm_backend;
pub mod pe;
mod profile;
pub mod x86;

pub use audit::OpcodeAudit;
pub use compiler::{CompileError, Compiler, ModuleMetadata};
pub use load::{LoadPlan, LoadSpan};
pub use llvm_backend::{LlvmBackendConfig, LlvmProject, TargetArch};
pub use pe::{ExportTarget, PeExport, PeImport, PeInfo};
pub use profile::complete_profile_json;
