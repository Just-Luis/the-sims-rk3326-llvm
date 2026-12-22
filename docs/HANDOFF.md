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
- **Current Milestone:** **`M0` (Scaffolded locally; awaiting first `sims-arm64` baseline check)** -> **`M1` (`NEXT`)**.
- **What Is Already Proven & Ready:**
  - `crates/compiler` has the clean PE32/x86 discovery frontend (`pe.rs`, `load.rs`, `guestmem.rs`, `profile.rs`, `audit.rs`, `x86/`, `frontend/` incl. MSVC C++ EH `catch_continuation` roots) and fresh `llvm_backend/{abi.rs, mod.rs}` scaffold — zero WASM, zero JS/browser glue, zero legacy `c_backend` micro-hooks.
  - `crates/runtime` has the full Win32 kernel, zero-copy DirectDraw + ARM64 NEON blitter, 4-core parallel D3D rasterizer, DirectSound/MP3, VFS + save journal, and snapshot serialization (stripped of `browser.rs` / `wasm-bindgen`).
  - `crates/native-host` has the complete Wasmtime-free SDL2 GLES2 + ALSA + `symphonia` MP3 + GameController + `.cur` + `LZ4-v2` warm-boot + async-signal-safe crash reporter host.
- **GCP Spot VM (`sims-arm64`):** `--project=gtasa-arm64 --zone=us-central1-a` (`t2a-standard-4`, Debian 12 ARM64, `GLIBC 2.36`, Clang/LLVM/lld/Ninja, `/srv/sims-gamedata` read-only 3.3 GiB Complete Collection assets). Currently **`TERMINATED`**.
- **Read-Only Sibling References (NEVER modify):**
  - `C:\Users\luisd\Documents\The Sims - rk3326\the-sims-rk3326-port` (legacy C-backend reference for `docs/OPCODE_INVENTORY.md`, x86/x87 edge cases, and differential test vectors).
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

1. **`M0` Verification & Setup:**
   - Initialize git (`git init` + initial commit of the clean `M0` scaffold; optionally link private `Just-Luis/the-sims-rk3326-llvm` remote if user approves).
   - Boot `sims-arm64`, sync `the-sims-rk3326-llvm` into `/srv/sims-work/the-sims-rk3326-llvm` (`tar --touch -xzf`), verify `cargo clippy --workspace --all-targets -- -D warnings` + `cargo test --workspace`, and check/install `clang`, `opt`, `llvm-as`, `lld`, `llvm-profdata`, and `libclang_rt.profile` (required for `M1` IR validation and `M4` PGO). Record exact versions in `docs/FINDINGS.md`.
2. **`M1` Calling-Convention Shootout & Core LLVM IR Framework:**
   - Before writing any lowerer, run a 30-second ARM64 assembly shootout on `sims-arm64` (`clang -O3 -S -mcpu=cortex-a35 -march=armv8-a`) comparing `fastcc` vs `ghccc` vs `preserve_most` for passing/returning our 10 hot values (`%cpu`, `%mem`, `eax..edi`) with zero stack spills. Lock the winner in `docs/DECISIONS.md` & `docs/ARCHITECTURE.md`.
   - Implement the 5-symbol C ABI trampoline, minimal C/LLVM runtime bridge, SSA GPR/flag lowering, 1–2 reference lowerers per instruction family, Ninja + `clang`/`lld` Cortex-A35 build emitter, and first differential + `0`-LSE binary gate tests.
3. **`M2` Bulk Lowering & Adapted Edge-Case Tests:** Delegate bulk mnemonic/x87 lowering and differential test matrices (adapting the proven x86/x87 edge-case vectors from read-only `the-sims-rk3326-port/crates/compiler/src/c_backend/diff_tests*.rs`) via `docs/briefs/m2_batch*.md` for DeepSeek.
