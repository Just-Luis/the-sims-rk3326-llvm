# Lead Agent Cold-Start Handoff (`docs/HANDOFF.md`)

> Update this file at the end of every completed milestone or session pause so the next agent can resume immediately with zero context loss.

---

## 1. Required Reading Order

Read these files in exact order before editing code or running builds:

1. `PROJECT_TRACKER.md` — Active milestone status (`DONE` / `DOING` / `NEXT` / `TODO` / `BLOCKED`) and verification gates.
2. `docs/DECISIONS.md` — Accepted Architectural Decision Records (`ADR-001`–`ADR-005`).
3. `docs/ARCHITECTURE.md` — Register-pinned LLVM IR (`fastcc`), SSA flags, zero-cost loop checkpoints, and ThinLTO + Clang PGO design.
4. `docs/FINDINGS.md` — Distilled RK3326 hardware baseline, `Sims.exe` invariants, and LLVM IR benchmark/engineering findings.
5. `docs/ORCHESTRATION.md` — Lead/worker delegation rules, verification gates, and mandatory doc-update cadence.

---

## 2. Active State Summary

- **Workspace:** `C:\Users\luisd\Documents\The Sims - rk3326\the-sims-rk3326-llvm` (clean native 3-crate Rust workspace: `crates/compiler`, `crates/runtime`, `crates/native-host`, plus `portmaster/` and `tools/`).
- **Git / Remote:** Initialized on `main`, pushed to private GitHub repo `https://github.com/Just-Luis/the-sims-rk3326-llvm` (with `.gitattributes` enforcing Unix LF on `.sh`/`.cfg`/`.ll`/`.ninja`). Plan recorded in `docs/IMPLEMENTATION_PLAN.md`.
- **Current Milestone:** **`M0` (`DONE`) + `M1` (`DONE`)** -> **`M2` (`DOING` — 5 parallel DeepSeek briefs ready)**.
- **What Is Already Proven & Ready:**
  - `sims-arm64` toolchain audited & upgraded with official Debian 12 **`LLVM 16.0.6`** (`clang-16`, `opt-16`, `llvm-as-16`, `ld.lld-16`, `llvm-objdump-16`, `llvm-profdata-16`, `libclang-rt-16-dev`), `ninja 1.11.1`, `rustc 1.100.1`, **`GLIBC 2.36`**, and verified PGO smoke compile/merge.
  - **`ADR-006` Locked Calling Convention:** Regs-First `fastcc %GuestState` (`w0..w3 = eax..ebx`, `x4 = esp|ebp`, `x5 = esi|edi`, `x6 = %cpu`, `x7 = %mem`, returning `%GuestState` in `x0..x7`): `5`-instruction leaf, `5`-instruction 2-call caller, `0` stack arg spills, `0` `x19`/`x20` spills, `0` call-site `mov` shuffles.
  - Core LLVM 16 IR backend implemented & verified in `crates/compiler/src/llvm_backend/{abi.rs, ir.rs, flags.rs, lower.rs, runtime_bridge.rs, build.rs, mod.rs, tests.rs}`:
    - `cargo clippy --workspace --all-targets -- -D warnings`: `0` warnings.
    - `cargo test --workspace`: **`292` passed, `0` failed** (including `llvm-as-16`/`opt-16 -passes=verify`, 2-shard ThinLTO `libsims_guest.so` build via `ninja`, 5 end-to-end `dlopen` differential tests, `0` LSE, `GLIBC <= 2.36`, strictly 5 `sims_guest_*` exports).
  - `crates/runtime` & `crates/native-host`: clean Wasmtime-free native host/runtime passing all tests.
- **GCP Spot VM (`sims-arm64`):** `--project=gtasa-arm64 --zone=us-central1-a` (`t2a-standard-4`, Debian 12 ARM64, `GLIBC 2.36`, `LLVM 16.0.6`, `/srv/sims-gamedata` read-only 3.3 GiB assets). Stopped (**`TERMINATED`**).
- **Read-Only Sibling References (NEVER modify):**
  - `C:\Users\luisd\Documents\The Sims - rk3326\the-sims-rk3326-port` (legacy C-backend reference for `docs/OPCODE_INVENTORY.md`, x86/x87 edge cases, and `diff_tests*.rs` test vectors).
  - `C:\Users\luisd\Documents\The Sims - rk3326\the-sims-wasm-main` & `the-sims-wasm-r36-r36h-port`.

---

## 3. Critical Invariants (Never Violate)

1. **No copyrighted assets or build artifacts in git:** Never commit `Sims.exe`, `gimex*.dll`, `ijl10.dll`, `gamedata/`, `saves/`, `*.ll`, `*.bc`, `*.o`, `*.so`, `*.snap`, `*.profraw`, `*.profdata`, or `dist/`.
2. **Strict RK3326 ARMv8.0-A Cortex-A35 ABI:** Always emit/compile with `-mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics` (C/LLVM) and `RUSTFLAGS="-C target-cpu=cortex-a35"` (Rust). Enforce `.text <= 25.00 MiB`, **`0` LSE**, **`GLIBC <= 2.36`**, strictly **5** `sims_guest_*` exports (`SIMS_GUEST_ABI_VERSION = 1`), and **`WASMTIME_REFS = 0`**.
3. **No per-function micro-hook treadmill:** Solve performance globally through LLVM IR `fastcc` register pinning, native SSA flags, zero-cost inner-loop checkpoints, and ThinLTO + Clang PGO (`ADR-002`).
4. **Audio stays 100% enabled:** `44100 Hz` `symphonia` MP3 + ALSA playback is a core feature.
5. **Unix LF & PowerShell 5.1 / GCP rules:** Keep all `.sh`/`.cfg` files strictly Unix LF (`\n`, zero `\r`). Use `tar --touch -xzf` when syncing to `sims-arm64` to avoid Windows/VM mtime skew. **Always stop `sims-arm64` (`TERMINATED`)** before ending any session or pausing work.

---

## 4. Next Steps

1. **`M2` Parallel DeepSeek Briefs (Staged — Ready to Run Simultaneously on 5 DeepSeek Agents):**
   - Shared M2 prep already committed: LLVM intrinsics + 13 x87 architectural helpers + libm transcendentals `1..=8` + `CPUID`/`RDTSC` in `runtime_bridge.rs` + `-lm` in `build.rs` + `sync_flags_at_boundary` + `run_llvm_diff_cases` shared differential test harness in `tests.rs`.
   - 5 completely independent briefs under `docs/briefs/`:
     - `docs/briefs/m2_batch1_alu_data.md` -> `crates/compiler/src/llvm_backend/lower_alu.rs`
     - `docs/briefs/m2_batch2_bits_shifts_strings.md` -> `crates/compiler/src/llvm_backend/lower_bits_strings.rs`
     - `docs/briefs/m2_batch3_x87_fpu.md` -> `crates/compiler/src/llvm_backend/lower_fpu.rs`
     - `docs/briefs/m2_batch4_diff_tests_core.md` -> `crates/compiler/src/llvm_backend/diff_tests_core.rs`
     - `docs/briefs/m2_batch5_diff_tests_x87.md` -> `crates/compiler/src/llvm_backend/diff_tests_x87.rs`
2. **`M2` Lead-Agent Integration & Architecture (Once DeepSeek Outputs Return):**
   - Review & integrate all 5 drop-in modules into `lower.rs` / `mod.rs`.
   - Implement SEH unwind (`fs:[0]` + `ACTUAL_RETURN_UNWIND = 0xFFFF_FFFE`), warm-boot mid-function resume (`g_resume_entries[]` / `sims_guest_run_at`), `sims-host` `dispatch_import` target_va contract & FPU TEB sync, and `sims-compile` CLI binary to emit the full `25,617`-function `Sims.exe` + `gimexrtz.dll` + `ijl10.dll` LLVM IR project.
   - Boot `sims-arm64`, verify full ISA/x87 differential suites + full `25,617`-fn emit/link + RK3326 binary gates (`.text <= 25 MiB`, `0` LSE, `GLIBC <= 2.36`, strictly 5 exports), update docs, push, and stop `sims-arm64`.
