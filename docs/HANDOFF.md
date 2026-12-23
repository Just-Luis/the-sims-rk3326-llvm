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
6. `docs/POST_M4_HOOK_CATALOG.md` — Reference inventory of Bucket #1 (high-value algorithmic/NEON/host hooks to consider post-`M4`) vs Bucket #2 (obsolete scalar hooks replaced by LLVM IR + ThinLTO + PGO).

---

## 2. Active State Summary

- **Workspace:** `C:\Users\luisd\Documents\The Sims - rk3326\the-sims-rk3326-llvm` (clean native 3-crate Rust workspace: `crates/compiler`, `crates/runtime`, `crates/native-host`, plus `portmaster/` and `tools/`).
- **Git / Remote:** Initialized on `main`, pushed to private GitHub repo `https://github.com/Just-Luis/the-sims-rk3326-llvm` (with `.gitattributes` enforcing Unix LF on `.sh`/`.cfg`/`.ll`/`.ninja`). Plan recorded in `docs/IMPLEMENTATION_PLAN.md`.
- **Current Milestone:** **`M8` (`DOING` — Built, Headless-Verified & Staged for RG351MP):** Tier 1 (`1.2`–`1.3`: `SIMS_VSYNC="0"`, `SIMS_GPU_SMOOTH_PAN="1"`, `MADV_RANDOM` + pinned `.far` LRU `mmap` pool) & Tier 2 (`2.4`–`2.7`: zero-FFI `LCMapStringW`/`MultiByteToWideChar`/`WideCharToMultiByte` shims, global `-O3` + `--lto-O3` with `fn_00436af7` isolated `noinline optnone`, non-escaping stack TBAA, static-depth x87 FPU SSA promotion across `195` functions) verified & atomically staged to `dist/` and `E:\ports\thesims\`.
- **What Is Already Proven & Ready:**
  - `sims-arm64` toolchain audited & upgraded with official Debian 12 **`LLVM 16.0.6`** (`clang-16`, `opt-16`, `llvm-as-16`, `ld.lld-16`, `llvm-objdump-16`, `llvm-profdata-16`, `libclang-rt-16-dev`), `ninja 1.11.1`, `rustc 1.100.1`, **`GLIBC 2.36`**, and verified PGO smoke compile/merge.
  - **`ADR-006` Locked Calling Convention:** Regs-First `fastcc %GuestState` (`w0..w3 = eax..ebx`, `x4 = esp|ebp`, `x5 = esi|edi`, `x6 = %cpu`, `x7 = %mem`, returning `%GuestState` in `x0..x7`): `5`-instruction leaf, `5`-instruction 2-call caller, `0` stack arg spills, `0` `x19`/`x20` spills, `0` call-site `mov` shuffles.
  - Complete `M2` LLVM 16 IR backend verified in `crates/compiler/src/llvm_backend/{abi.rs, ir.rs, flags.rs, lower.rs, lower_alu.rs, lower_bits_strings.rs, lower_fpu.rs, runtime_bridge.rs, build.rs, mod.rs, tests.rs, diff_tests_core.rs, diff_tests_x87.rs}` + `crates/compiler/src/bin/sims-compile.rs`:
    - `cargo clippy --workspace --all-targets -- -D warnings`: **`0` warnings**.
    - `cargo test -p sims-compiler`: **`23` passed, `0` failed** (`209` core x86-32 ISA differential cases, `202` x87 FPU differential cases, Cortex-A35 ThinLTO gates, and `m2_seh_unwind_and_warmboot_resume`).
    - Full `Sims.exe` + `gimex.dll` + `ijl10.dll` (`25,617` functions) emitted in **`6.76 s`** (`936.25 MiB` across 32 `.ll` shards) and ThinLTO-linked into `/srv/sims-cache/llvm-m2-build/libsims_guest.so` in **`296 s`** (`.text = 20.54 MiB`, `0` LSE, `GLIBC <= 2.29`, strictly `5` exports).
  - **`M3` Full-Game Headless Parity & `LZ4-v2` Warm-Boot (100% PASSED on First Run):**
    - `sims-host` Cortex-A35 release build (`/srv/sims-cache/target/release/sims-host`, `6.2 MiB`): `GLIBC <= 2.34`, `WASMTIME_REFS = 0`, `0` unguarded LSE instructions.
    - Cold-boot headless (`--headless-frames 5`): `3.77 s`, `0` crashes, `0` traps, **`frame_0001.png` SHA-256 = `e848c17f99a398bb03572240354da54212e373d9b629d3a70cc49c9769cbdb79` (EXACT)**.
    - Neighborhood boot + `LZ4-v2` snapshot (`--headless-seconds 65`): `tid=3` loaded at `17.42 s`, `51.90 MiB` `SIMS1SNAP02` captured in `625.90 ms`, `0` crashes.
    - Warm-boot restore roundtrip (`--snapshot warmboot.snap --headless-frames 5`): restored `114.30 MiB` RAM in **`251.73 ms`**, resumed `tid=1 @ 0x00604a20` + `tid=2` (streaming `nhood2.mp3` natively in LLVM IR), rendered **`63` Neighborhood frames in `1.30 s` (`48.46 FPS avg`)**, `0` crashes.
  - **`M4` Whole-Program ThinLTO + Clang-16 PGO (`tools/build_pgo.sh` + `--pgo-hot-funcs`, 100% PASSED):**
    - Built `/srv/sims-cache/llvm-m4-pgo/libsims_guest.so` from `5.6 MiB` merged `/srv/sims-cache/pgo/sims.profdata` (`25,640` functions; `5,344` executed hot functions at full `-O2` + ThinLTO + PGO, `0`-count cold functions kept at `minsize optsize` + `--icf=safe`).
    - RK3326 Binary Gates: **`.text = 22.54 MiB`** (`<= 25.00 MiB`, `2.46 MiB` headroom), **`0` LSE**, **`GLIBC_2.29`**, strictly **`5`** exports.
    - Parity & Benchmarks (`sims-arm64`, `hooks_available = 0x0`): exact `frame_0001.png` (`e848c17f...`, `2.80 s` vs `3.77 s` `-25.7%`); `tid=3` load `12.20 s` (vs `17.42 s`, `-30.0%`); 20s cold+Neighborhood **`22.45 FPS`** (`1.82×` guest speedup vs `13.37 FPS`); 20s `LZ4-v2` warm-boot steady-state Neighborhood **`61.01 FPS` (`16.4 ms/f`: Guest `13.8 ms/f`, Host `2.6 ms/f`)** vs `48.46 FPS` (`+25.9%`), `0` traps, `0` crashes.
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

## 4. Next Steps (`M8` Staged for RG351MP Hardware Verification)

Both `M8` (`-O3` + `--lto-O3` + Tier 1/2) binaries passed all `sims-arm64` gates (`304/304` tests, `0` LSE, `GLIBC <= 2.34`, `5` exports, bit-exact `frame_0001.png` for `--hooks all` & `--hooks off`, `0` crashes in headless live-Lot `-O3` stress test) and are atomically staged to `dist/` and `E:\ports\thesims\` (with `SIMS_VSYNC="0"`, `SIMS_GPU_SMOOTH_PAN="1"`, `SIMS_PROFILE="1"`):
- `libsims_guest.so` (`.text = 29.42 MiB`, `0` LSE, `GLIBC_2.29`, `5` exports, `hooks_available = 0x3fb`, SHA-256 `20c8c6fb4a7a5a26a5fce85cd1679eb0a8aad216a0b00ab4d26493169cec4b2f`)
- `sims-host.aarch64` (`3.9 MiB`, `GLIBC_2.34`, `0` Wasmtime, `0` unguarded LSE, SHA-256 `364cbec7e3ff734d1a6328fc360b370664bdf9118a14c5f0e124e69ba3e65a3f`)

Next:
1. Benchmark `M8` on RG351MP and inspect `E:\ports\thesims\sims.log` (compare against `M7b`'s `58.7 FPS` Nhood / `42.7–53.1 FPS` Lot / `2.07 ms/f` `Surface_Blt`).
2. Optionally proceed to Tier 3 (DeepSeek disassembly swarm on Top 30 hottest `sims.profdata` functions) or final PortMaster release zip packaging.
