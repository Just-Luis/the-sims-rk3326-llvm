//! Pure PE32/x86 function discovery, basic-block splitting, and segment CFG construction.

mod amd;
pub mod blocks;
pub mod discovery;
pub mod error;
mod images;
mod roots;
pub mod segments;

use crate::{guestmem::GuestMem, pe::PeInfo};

/// A mapped guest DLL image whose `PeInfo` holds preferred-base virtual addresses.
pub struct ModuleImage<'a> {
    pub base: u32,
    pub size_of_image: u32,
    pub info: &'a PeInfo,
}

/// Discovered functions mapped by entry VA to `(blocks, block_index)`.
pub type DiscoveredFunctions = discovery::Functions;

/// Discover all reachable functions (including callback roots and MSVC C++ EH catch continuations).
pub fn discover_program(
    image: &GuestMem,
    base: u32,
    entry: u32,
    info: &PeInfo,
    extra_roots: &[u32],
    modules: &[ModuleImage<'_>],
) -> (DiscoveredFunctions, Vec<String>) {
    let mut diagnostics = Vec::new();
    let funcs = discovery::discover(
        image,
        base,
        entry,
        info,
        extra_roots,
        modules,
        &mut diagnostics,
    );
    (funcs, diagnostics)
}
