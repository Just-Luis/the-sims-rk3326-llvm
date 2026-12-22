# Project Tracker — `the-sims-rk3326-llvm`

Clean-slate tracker for the register-pinned LLVM IR (`fastcc`) + ThinLTO + PGO static recompilation port of *The Sims: Complete Collection* targeting RK3326 handhelds.

---

## Milestones

| ID | Status | Deliverable | Verification Gate |
| --- | --- | --- | --- |
| `M0` | `DONE` | Clean native workspace scaffold (`crates/{compiler,runtime,native-host}`, `portmaster/`, `tools/`, zero WASM/JS/C-backend cruft), `docs/IMPLEMENTATION_PLAN.md`, private GitHub repo (`Just-Luis/the-sims-rk3326-llvm`), and `sims-arm64` toolchain/baseline audit | Committed & pushed; `LLVM 16.0.6` (`clang-16`, `opt-16`, `llvm-as-16`, `ld.lld-16`, `llvm-profdata-16`, `libclang-rt-16-dev`) + PGO smoke verified; `cargo clippy --workspace --all-targets -- -D warnings` (`0`); `cargo test --workspace` (`290` passed); `bash -n` + `CR=0` |
| `M1` | `DONE` | Calling-convention ARM64 shootout (`ADR-006`: Regs-First `fastcc %GuestState`, `5`-insn leaf / `5`-insn 2-call caller, `0` arg spills, `0` `x19`/`x20` spills), LLVM 16 IR framework (`abi.rs`, `ir.rs`, `flags.rs`, `lower.rs`, `runtime_bridge.rs`, `build.rs`, `tests.rs`), 5-symbol C ABI trampoline, SSA GPR/flag lowering, reference lowerers per family, Ninja + `clang-16`/`ld.lld-16` ThinLTO driver | Shootout logged in `docs/FINDINGS.md` & locked in `ADR-006`; `cargo clippy` (`0`); `cargo test --workspace` (`292` passed incl. `llvm-as-16`/`opt-16 -passes=verify`, 5 end-to-end ThinLTO `dlopen` diff tests); `libsims_guest.so` has `0` LSE, `GLIBC <= 2.36`, strictly 5 exports |
| `M2` | `DONE` | Complete x86-32 (`74` mnemonics) + x87 (`463` real-binary forms) lowering (`lower_alu.rs`, `lower_bits_strings.rs`, `lower_fpu.rs`), 411-case ISA/x87 differential suites (`diff_tests_core.rs`, `diff_tests_x87.rs`) + reports, SEH unwind (`ACTUAL_RETURN` + `entry_sp` + shared `%fn_unwind_exit`), warm-boot mid-function resume (`g_resume_entries[]` + cold `%resume_dispatch`), exact `sims-host` ABI (`metadata_json`, `api_va`, WinMain stack), `minsize optsize` + `--icf=safe`, and `sims-compile` CLI | `cargo clippy --workspace --all-targets -- -D warnings` (`0`); `cargo test -p sims-compiler` (`23/23` passed: `209` core ISA + `202` x87 + SEH/resume/WinMain); full `Sims.exe` + `gimex.dll` + `ijl10.dll` (`25,617` fns) emitted in `6.76 s` & ThinLTO-linked in `296 s`; `.text = 20.54 MiB <= 25.00 MiB`, `0` LSE, `GLIBC <= 2.29`, strictly `5` exports |
| `M3` | `NEXT` | Full-game headless parity & `LZ4-v2` warm-boot verification on `sims-arm64` | Bit-exact splash/Neighborhood `frame_0001.png` (`e848c17f...`), `LZ4-v2` warm-boot roundtrip, `MP3Decode fb=0`, `0` crashes |
| `M4` | `TODO` | Whole-program ThinLTO + Clang PGO pipeline (`-fprofile-generate` -> gameplay trace -> `-fprofile-use`) within `.text <= 25 MiB` | Automated PGO build optimizes all hot functions globally with zero manual VA tables; `.text <= 25 MiB`, `0` LSE, `GLIBC <= 2.36` |
| `M5` | `TODO` | RG351MP real-hardware benchmark & PortMaster release | Verified smooth consistent FPS across Neighborhood, live Lot, and heavy panning with `0` crashes & `44100 Hz` audio |
