//! CLI driver to statically recompile `Sims.exe` + DLLs into a sharded LLVM 16 IR project
//! (`build.ninja` + `shard_*.ll` + `guest_trampoline.ll` + `guest_rt.c` + `sims_guest.ver`).

use sims_compiler::{complete_profile_json, Compiler, LlvmBackendConfig, TargetArch};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

fn usage() -> ! {
    eprintln!(
        "Usage: sims-compile --game-dir <DIR> --out-dir <DIR> [OPTIONS]\n\
         Options:\n\
           --shards <N>         Number of LLVM IR shards (default: 32)\n\
           --target <ARCH>      cortex-a35 | host (default: cortex-a35)\n\
           --no-thin-lto        Disable -flto=thin\n\
           --pgo-generate       Emit -fprofile-generate instrumented build\n\
           --pgo-use <PROFDATA> Emit -fprofile-use=<PROFDATA> optimized build\n\
           --pgo-hot-funcs <F>  File of executed fn_XXXXXXXX/hex VAs (others keep minsize optsize)\n\
           --opt-level <LVL>    Optimization level: Os | O2 | O3 (default: O3 for PGO-use)\n\
           --checked-memory     Enable per-access guest memory bounds checks\n"
    );
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut game_dir: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut config = LlvmBackendConfig::default();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--game-dir" => game_dir = args.next().map(PathBuf::from),
            "--out-dir" => out_dir = args.next().map(PathBuf::from),
            "--shards" => {
                let n: usize = args
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or_else(|| usage());
                config.shard_count = n.max(1);
            }
            "--target" => {
                config.target_arch = match args.next().as_deref() {
                    Some("cortex-a35") => TargetArch::Aarch64CortexA35,
                    Some("host") => TargetArch::HostNative,
                    _ => usage(),
                };
            }
            "--no-thin-lto" => config.enable_thin_lto = false,
            "--pgo-generate" => config.pgo_generate = true,
            "--pgo-use" => {
                let p = args.next().unwrap_or_else(|| usage());
                config.pgo_profile_path = Some(p);
            }
            "--pgo-hot-funcs" => {
                let p = args.next().unwrap_or_else(|| usage());
                let text = std::fs::read_to_string(&p)
                    .unwrap_or_else(|e| panic!("failed to read --pgo-hot-funcs {p}: {e}"));
                let mut set = HashSet::new();
                for line in text.lines() {
                    let s = line.trim();
                    if s.is_empty() || s.starts_with('#') {
                        continue;
                    }
                    let hex = s
                        .strip_prefix("fn_")
                        .or_else(|| s.strip_prefix("0x"))
                        .or_else(|| s.strip_prefix("0X"))
                        .unwrap_or(s);
                    if let Ok(va) = u32::from_str_radix(hex, 16) {
                        set.insert(va);
                    }
                }
                println!("[sims-compile] loaded {} hot PGO functions from {p}", set.len());
                config.pgo_hot_funcs = Some(set);
            }
            "--opt-level" => {
                let lvl = args.next().unwrap_or_else(|| usage());
                match lvl.as_str() {
                    "Os" | "O2" | "O3" => config.opt_level = Some(lvl),
                    _ => usage(),
                }
            }
            "--checked-memory" => config.checked_memory = true,
            "-h" | "--help" => usage(),
            other => {
                eprintln!("Unknown argument: {other}");
                usage();
            }
        }
    }

    let game_dir = game_dir.unwrap_or_else(|| usage());
    let out_dir = out_dir.unwrap_or_else(|| usage());

    let t0 = Instant::now();
    let profile: serde_json::Value =
        serde_json::from_str(complete_profile_json()).expect("parse embedded profile JSON");
    let roots: Vec<u32> = profile["roots"]
        .as_array()
        .expect("profile.roots missing")
        .iter()
        .map(|v| v.as_u64().expect("root u32") as u32)
        .collect();

    let exe_path = game_dir.join("Sims.exe");
    let exe_bytes = std::fs::read(&exe_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", exe_path.display()));
    let mut compiler =
        Compiler::new(&exe_bytes).unwrap_or_else(|e| panic!("Compiler::new failed: {e}"));

    if let Some(mods) = profile["modules"].as_array() {
        for m in mods {
            let name = m["name"].as_str().expect("module.name");
            let base = m["base"].as_u64().expect("module.base") as u32;
            let mod_path = game_dir.join(name);
            let mod_bytes = std::fs::read(&mod_path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", mod_path.display()));
            compiler
                .add_module(&mod_bytes, base)
                .unwrap_or_else(|e| panic!("add_module({name} @ {base:#x}) failed: {e}"));
            println!("[sims-compile] mapped {name} @ {base:#010x}");
        }
    }

    let project = compiler
        .emit_llvm_project(&roots, &config)
        .unwrap_or_else(|e| panic!("emit_llvm_project failed: {e}"));
    project
        .write_to_dir(&out_dir)
        .unwrap_or_else(|e| panic!("write_to_dir failed: {e}"));

    let total_bytes: usize = project.files.iter().map(|(_, c)| c.len()).sum();
    println!(
        "[sims-compile] emitted {} functions across {} files ({:.2} MiB IR+C) in {:.2}s -> {}",
        project.functions_emitted,
        project.files.len(),
        total_bytes as f64 / (1024.0 * 1024.0),
        t0.elapsed().as_secs_f64(),
        out_dir.display(),
    );
    if !project.diagnostics.is_empty() {
        println!(
            "[sims-compile] {} frontend diagnostics (first 5):",
            project.diagnostics.len()
        );
        for d in project.diagnostics.iter().take(5) {
            println!("  - {d}");
        }
    }
}
