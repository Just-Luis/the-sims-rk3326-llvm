# Architectural Decision Records (`docs/DECISIONS.md`)

> Record every significant architectural or ABI decision here as an ADR (`Proposed` -> `Accepted` -> `Superseded`) before implementing it.

---

## ADR-001: Register-Pinned LLVM IR (`fastcc`) Static Recompilation Over C-Struct / JIT / Clean-Room Rewrite
- **Status:** Accepted (`2026-12-22`)
- **Context:** The legacy C-backend (`the-sims-rk3326-port`) inherited a browser-WASM execution model (`void fn(GuestCpu *cpu, uint8_t *mem)`, memory-resident `cpu->regs[]`, `-Oz` cold shards, per-loop `checkpoint_budget`, out-of-line `rt_call_direct`). After 5 builds and ~80 hand-written C+NEON hooks, RG351MP warm-boot panning reached `21.36 FPS` avg, but ~85% of CPU time remained spread across hundreds of small 0.5%–3% `-Oz` functions (Amdahl's Law long tail). Meanwhile, `Box86`+Wine struggles with RK3326's 1 GB RAM limit and loses `4 s` warm-boot, while a clean-room GPU engine or full decompilation of 25,617 MSVC98 C++ functions is a multi-year effort.
- **Decision:** Emit textual **LLVM IR (`.ll`)** from Rust using LLVM's **`fastcc`** calling convention to pass and return x86 GPRs (`eax..edi`) by value in ARM64 hardware registers (`w0..w7` / `x0..x7`) alongside `ptr noalias %cpu, ptr noalias %mem`, with native LLVM overflow/comparison intrinsics (`adds`/`subs`/`cmp`) and direct `call fastcc` (`bl`).
- **Consequences:** Lifts all `25,617` functions simultaneously across every scenario (boot, Neighborhood, Build/Buy, dense Lots, panning) while preserving 100% Complete Collection compatibility and avoiding `libLLVM` C++ API version lock-in.

---

## ADR-002: Whole-Program ThinLTO + Clang PGO Instead of Per-Function Micro-Hooking
- **Status:** Accepted (`2026-12-22`)
- **Context:** Manually disassembling, hooking, and parity-testing 15–20 functions per scenario does not scale to the long tail and creates brittle maintenance overhead.
- **Decision:** Replace manual `HOT_FUNC_VAS` curation and per-function pixel/sprite micro-hooks with an automated 2-pass **ThinLTO + Clang PGO** pipeline (`-fprofile-generate` -> gameplay trace -> `llvm-profdata merge` -> `-fprofile-use -flto=thin`). Keep only clean architectural host bridges already wired in `sims-host` (e.g., `symphonia` MP3 offload).
- **Consequences:** LLVM automatically inlines small C++ methods across shards and promotes every genuinely hot function across all gameplay modes to `-O3` while keeping cold functions compact under `.text <= 25.00 MiB`.

---

## ADR-003: Preserve Stable 5-Symbol `libsims_guest.so` C ABI and Proven Native Host/Runtime
- **Status:** Accepted (`2026-12-22`)
- **Context:** `crates/runtime` (Win32, zero-copy DirectDraw + NEON, 4-core D3D, DirectSound/MP3, VFS/save journal, snapshots) and `crates/native-host` (SDL2 GLES2, ALSA, `symphonia` MP3, GameController, `.cur`, `LZ4-v2` warm-boot, crash reporter) are already verified crash-free on RG351MP and account for only ~10–15% of frame time.
- **Decision:** Keep `SIMS_GUEST_ABI_VERSION = 1` and strictly 5 `sims_guest_*` exports (`sims_guest_abi_version`, `sims_guest_info`, `sims_guest_init`, `sims_guest_run`, `sims_guest_run_at`) as the clean boundary between `libsims_guest.so` and `sims-host.aarch64`. Internal compiled guest functions use `fastcc`; only the 5 C entry trampolines and Win32 IAT / resume boundaries touch `GuestCpu`.
- **Consequences:** Immediate drop-in compatibility with our working host, warm-boot, audio, profiler, and PortMaster package from day 1 of `M3`.

---

## ADR-004: Strict RK3326 Cortex-A35 Hardware, Binary & Audio Gates
- **Status:** Accepted (`2026-12-22`)
- **Context:** RK3326 handhelds run ARMv8.0-A Cortex-A35 (no ARMv8.1+ LSE atomics), 1 GB RAM, and PortMaster CFWs with `GLIBC <= 2.36` (dArkOSen / ArkOS / ROCKNIX). GCP `t2a` build VMs are Neoverse-N1 (ARMv8.2-A with LSE).
- **Decision:** Every build is gated on:
  - `-mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics` (C/LLVM) and `RUSTFLAGS="-C target-cpu=cortex-a35"` (Rust)
  - `0` LSE instructions (`llvm-objdump -d`) in both `libsims_guest.so` and `sims-host.aarch64`
  - `GLIBC <= 2.36`, `.text <= 25.00 MiB`, strictly 5 `sims_guest_*` exports, `WASMTIME_REFS = 0`
  - `44100 Hz` `symphonia` MP3 + ALSA audio remains 100% enabled (never disabled/degraded for FPS).
- **Consequences:** Prevents `SIGILL` crashes on RK3326 and guarantees portability across PortMaster CFWs.

---

## ADR-005: Clean Standalone Workspace Without Legacy WASM or Copyrighted Assets
- **Status:** Accepted (`2026-12-22`)
- **Context:** Carrying browser/JS/WASM crates (`web/`, `wasm/`, `translate/emit*`, `crates/tools/`) and legacy `c_backend` micro-hook files cluttered the workspace and coupled compiler changes to legacy browser constraints.
- **Decision:** Maintain `the-sims-rk3326-llvm` as a pure native 3-crate Rust workspace (`compiler`, `runtime`, `native-host`) with zero WASM dependencies and zero copyrighted game assets or compiled `.ll`/`.bc`/`.so`/`.snap` files committed to git.
- **Consequences:** Faster builds, simpler code review, and zero browser-WASM baggage.

---

## ADR-006: LLVM 16 Opaque-Pointer IR & Regs-First `fastcc %GuestState` Zero-Spill ABI (`M1` Shootout Winner)
- **Status:** Accepted (`2026-12-22`)
- **Context:** On AArch64, passing 10 scalar arguments `(ptr %cpu, ptr %mem, i32 eax..edi)` under `fastcc` or `preserve_mostcc` overflows `x0..x7`, causing **6 stack memory ops** (`esi`/`edi` spilled on every call) and **13 register-to-register `mov`s** (`27` instructions in a 2-call caller). Meanwhile, LLVM `ghccc` on AArch64 is designed for CPS tail-calls and **does not save `x30` (LR)** across `bl` (unsound for normal `call`/`ret`) while incurring a `160`-byte callee-save spill at C boundaries. Furthermore, Debian 12 Bookworm provides official `clang-16`/`llvm-16`/`lld-16`/`libclang-rt-16-dev` with native opaque pointers (`ptr`) and GLIBC 2.36 compatibility.
- **Decision:**
  1. Target **LLVM 16** opaque-pointer textual IR (`ptr`), compiled with `clang-16` + `ld.lld-16` (`-mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics`).
  2. Lock the internal guest calling convention to **Regs-First `fastcc` returning `%GuestState`**:
     ```llvm
     %GuestState = type { i32, i32, i32, i32, i64, i64, ptr, ptr }
     ; w0=eax, w1=ecx, w2=edx, w3=ebx, x4=esp|(ebp<<32), x5=esi|(edi<<32), x6=%cpu, x7=%mem
     define dso_local fastcc %GuestState @fn_XXXXXXXX(
         i32 %eax, i32 %ecx, i32 %edx, i32 %ebx,
         i64 %sp_bp, i64 %si_di, ptr noalias %cpu, ptr noalias %mem)
     ```
- **Consequences:** Verified on `sims-arm64` (`clang-16 -O3 -mcpu=cortex-a35`): **0 stack argument spills**, **0 `x19`/`x20` callee-save spills** (`%cpu`/`%mem` stay live in `x6`/`x7` via return value), **0 call-site register `mov` shuffles** (1:1 identical input/output register layout), native sibling tail-call `b`, and **5-instruction leaf / 5-instruction 2-call caller** (a **5.4×** instruction reduction vs naive 10-arg `fastcc`).
