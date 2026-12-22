# Project Tracker — `the-sims-rk3326-llvm`

Clean-slate tracker for the register-pinned LLVM IR (`fastcc`) + ThinLTO + PGO static recompilation port of *The Sims: Complete Collection* targeting RK3326 handhelds.

---

## Milestones

| ID | Status | Deliverable | Verification Gate |
| --- | --- | --- | --- |
| `M0` | `DOING` | Clean native workspace scaffold (`crates/{compiler,runtime,native-host}`, `portmaster/`, `tools/`, zero WASM/JS/C-backend cruft), local `git init` + initial commit, and `sims-arm64` toolchain/baseline check | `git init` committed; `cargo clippy --workspace --all-targets -- -D warnings` + `cargo test --workspace` pass on `sims-arm64`; verify/install `clang`, `opt`, `llvm-as`, `lld`, `llvm-profdata`, and `libclang_rt.profile` |
| `M1` | `NEXT` | Calling-convention ARM64 assembly shootout (`fastcc` vs `ghccc` vs `preserve_most` for `%cpu`/`%mem`/`eax..edi` via `clang -O3 -S -mcpu=cortex-a35`), LLVM IR core framework, 5-symbol C ABI trampolines, SSA GPR/flag lowering, 1–2 reference lowerers per family, Ninja + `clang`/`lld` driver | Shootout logged in `docs/FINDINGS.md` & locked in `ADR`; unit differential tests pass; `.o`/`.so` has `0` LSE, `GLIBC <= 2.36`, 5 exports |
| `M2` | `TODO` | Complete x86-32 + x87 lowering (all 74 mnemonics & 463 x87 forms, native LLVM overflow/cmp intrinsics, direct `bl` calls, SEH unwind & warm-boot resume, `0`-cost loop checkpoints), delegating bulk lowerers & adapted legacy `diff_tests*.rs` x86/x87 edge-case suites via DeepSeek `docs/briefs/` batches | Full `Sims.exe` + `gimexrtz.dll` + `ijl10.dll` (`25,617` fns) emit & link with `0` errors; full adapted ISA/x87 differential suite passes |
| `M3` | `TODO` | Full-game headless parity & `LZ4-v2` warm-boot verification on `sims-arm64` | Bit-exact splash/Neighborhood `frame_0001.png` (`e848c17f...`), `LZ4-v2` warm-boot roundtrip, `MP3Decode fb=0`, `0` crashes |
| `M4` | `TODO` | Whole-program ThinLTO + Clang PGO pipeline (`-fprofile-generate` -> gameplay trace -> `-fprofile-use`) within `.text <= 25 MiB` | Automated PGO build optimizes all hot functions globally with zero manual VA tables; `.text <= 25 MiB`, `0` LSE, `GLIBC <= 2.36` |
| `M5` | `TODO` | RG351MP real-hardware benchmark & PortMaster release | Verified smooth consistent FPS across Neighborhood, live Lot, and heavy panning with `0` crashes & `44100 Hz` audio |
