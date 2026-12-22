# The Sims: Complete Collection — RK3326 LLVM IR Static Recompiler (`the-sims-rk3326-llvm`)

Clean native ARM64 static recompilation port of *The Sims: Complete Collection* targeting RK3326 handhelds (RG351MP, R36S, R36H, BattleXP G350) under PortMaster.

## Architecture at a Glance

Unlike the legacy WebAssembly and C-struct recompilers, this workspace contains **zero WebAssembly, zero browser/JS glue, and zero per-function micro-hook files**:

- **`crates/compiler`**: Pure PE32/x86 discovery frontend (`pe`, `load`, `x86`, `frontend` including MSVC C++ EH `catch_continuation` roots) + a fresh **register-pinned LLVM IR (`fastcc`) + ThinLTO + PGO** backend (`llvm_backend`) emitting `libsims_guest.so`.
- **`crates/runtime`**: Native Win32 kernel, zero-copy DirectDraw + NEON blitter, 4-core parallel Direct3D rasterizer, DirectSound/MP3 audio, VFS + save journal, and warm-boot snapshot state.
- **`crates/native-host`**: Wasmtime-free SDL2 GLES2 + ALSA + `symphonia` MP3 + GameController + `.cur` cursor + `LZ4-v2` warm-boot + async-signal-safe crash reporter host (`sims-host.aarch64`), loading `libsims_guest.so` over the stable 5-symbol C ABI.
- **`portmaster/` & `tools/`**: Copyright-free RK3326 PortMaster package skeleton and Debian 12 ARM64 (`GLIBC <= 2.36`, ARMv8.0-A Cortex-A35, `0` LSE) build scripts.

See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the LLVM IR register-pinned ABI, ThinLTO/PGO pipeline, and milestone plan, and [`PROJECT_TRACKER.md`](PROJECT_TRACKER.md) for task tracking.

## Critical Invariants

1. **No copyrighted game assets or recompiled artifacts in git** (`Sims.exe`, `gimex.dll`, `ijl10.dll`, `gamedata/`, `*.ll`, `*.bc`, `*.so`, `*.snap`).
2. **Strict RK3326 ARMv8.0-A Cortex-A35 ABI:** `-mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics`, **`0` LSE instructions**, **`GLIBC <= 2.36`**, and strictly **5** `sims_guest_*` exports.
3. **Audio stays 100% enabled:** `44100 Hz` `symphonia` MP3 + ALSA playback is a core feature.
