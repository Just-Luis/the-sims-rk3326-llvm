# Engineering Findings & Benchmarks (`docs/FINDINGS.md`)

> Log every measured benchmark, hardware profile, LLVM IR codegen discovery, and `Sims.exe` invariant here with exact numbers and dates.

---

## 1. Carried-Forward Hardware Baseline & `Sims.exe` Invariants (`2026-12-22`)

### Target Hardware Profile (Verified on RG351MP / dArkOSen)
- **SoC:** RK3326 — `4× ARM Cortex-A35` (ARMv8.0-A, **in-order** dual-issue, **no LSE atomics**, `1296 MHz` sustained without thermal throttling at `45–63°C`), Mali-G31 MP2 (OpenGL ES 3.2), `1 GB RAM` + `512 MiB` ZRAM.
- **Key Microarchitectural Lesson:** Because Cortex-A35 is an **in-order** core with small L1 caches, `-Oz` codegen, unnecessary memory loads/stores (`cpu->regs[]` spills across calls), and redundant branches (`--checkpoint_budget` in inner loops) stall the pipeline dramatically compared to register-resident `-O2`/`-O3` ARM64 instructions.

### Legacy C-Backend Baseline to Beat (RG351MP, `SIMS_AUDIO_RATE="44100"`, `SIMS_GPU_SMOOTH_PAN="0"`)
- **Build #3 + `T7.5c` (`2026-12-20`, heavy panning):** `11.22 FPS` avg (`89.1 ms/f`: Guest C `80.1 ms/f` = `89.8%`, Host API `9.0 ms/f` = `10.1%`, Audio `0.5%`).
- **Build #4 (`2026-12-22`, warm-boot panning, `64.64 s`, `1,381` frames, `0` crashes):** **`21.36 FPS` avg** (`46.8 ms/f`, `49.5 FPS` peak, `20.6–42.5 FPS` normal, `10.8–16.6 FPS` pan, `4.60 s` LZ4 warm restore; Guest C `38.9 ms/f`, Host API `7.9 ms/f`: D3D `0.373 ms/call`, `Surface_Blt` `0.116 ms/call`).
- **Build #5 (`2026-12-22`, cold-boot + live Lot, `225.28 s`, `4,059` frames, `0` crashes):** Neighborhood peak `55.3 FPS`, live Lot `23.4–43.5 FPS`, panning `14.8–24.6 FPS` — confirming diminishing returns from per-function micro-hooking while ~85% of CPU time remains in the recompiled guest long tail.

### Verified `Sims.exe` & Host Invariants (Must Preserve)
1. **Binary Scope (`Sims.exe` Complete Collection + `gimexrtz.dll` + `ijl10.dll`):** `25,617` discovered functions (including `87` MSVC C++ EH `catch_continuation` roots in `frontend/roots.rs` — required for Magic Town portal return-home without `UNRESOLVED_CALL`), `74` x86 mnemonics, `463` x87 forms, `286` IAT imports.
2. **Bit-Exact Headless Reference Frame:** `--headless-frames 5` splash/first frame `frame_0001.png` SHA-256 = `e848c17f99a398bb03572240354da54212e373d9b629d3a70cc49c9769cbdb79`.
3. **MSVC C++ SEH & Unwind:** Functions using `fs:[0]` SEH frames require faithful unwind support (`ACTUAL_RETURN_UNWIND = 0xFFFF_FFFE`).
4. **Warm-Boot Resume (`SIMS1SNAP02`):** Mid-function resume after call-return VAs (`g_resume_entries[]`) must stay supported so `LZ4-v2` `warmboot.snap` (`~51–61 MiB`, `~4.5 s` RG351MP restore) continues working across threads.
5. **MP3 Offload Invariant (`crates/native-host/src/audio_mp3.rs`):** If `HELPER_MP3_DECODE = 100` is invoked, preserve `[this+0x4a58] > 0` `skip_samples` decoder reset semantics (`MP3Decode fb=0`).
6. **Cooperative Threading:** `SuspendThread`, `DuplicateHandle(GetCurrentThread())`, and quiescent multi-thread snapshot capture are already fixed in `crates/runtime` and `crates/native-host`.

---

## 2. LLVM IR Backend Findings (`M0`+)

*(Append dated sections here as `M0`–`M5` toolchain checks, `fastcc` codegen audits, differential parity runs, ThinLTO/PGO builds, and RG351MP benchmarks complete.)*
