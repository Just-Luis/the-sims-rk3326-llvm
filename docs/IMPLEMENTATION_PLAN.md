# Implementation Plan — Register-Pinned LLVM IR Static Recompiler (`M0`–`M5`)

> Concrete engineering plan for `the-sims-rk3326-llvm`: clean-slate register-pinned LLVM IR + ThinLTO + Clang PGO static recompilation port of *The Sims: Complete Collection* targeting RK3326 handhelds (4× Cortex-A35 ARMv8.0-A, 1 GB RAM, PortMaster / dArkOSen).

---

## `M0` — Git Init, Toolchain Audit & Clean Baseline

1. **Local Git Initialization & Private GitHub Remote:**
   - Initialize `git init -b main` in `the-sims-rk3326-llvm`.
   - Verify `.gitignore` excludes all copyrighted assets and build artifacts (`*.ll`, `*.bc`, `*.o`, `*.so`, `*.snap`, `*.profraw`, `*.profdata`, `dist/`, `gamedata/`, `saves/`, `Sims.exe`, `gimex*.dll`, `ijl10.dll`).
   - Verify strictly Unix LF (`\n`, zero `\r`) on `portmaster/The Sims.sh`, `portmaster/thesims/*.cfg`, and `tools/*.sh`.
   - Create initial commit and push to private GitHub repository `Just-Luis/the-sims-rk3326-llvm`.
2. **`sims-arm64` Toolchain & Baseline Workspace Audit:**
   - Boot `sims-arm64` (`--project=gtasa-arm64 --zone=us-central1-a`), sync workspace into `/srv/sims-work/the-sims-rk3326-llvm` via `tar --touch -xzf /tmp/...`.
   - Run `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` with `CARGO_TARGET_DIR=/srv/sims-cache/target` and `RUSTFLAGS="-C target-cpu=cortex-a35"`.
   - Audit (and install if missing on Debian 12 ARM64) exact versions of: `rustc`, `cargo`, `clang`, `opt`, `llvm-as`, `llvm-dis`, `lld`/`ld.lld`, `ninja`, `llvm-objdump`, `llvm-profdata`, and `libclang_rt.profile` (verified with a minimal `-fprofile-generate` smoke compile).
   - Validate shell scripts with `bash -n`.
   - Record all measured versions and baseline test results in `docs/FINDINGS.md`, update `PROJECT_TRACKER.md` and `docs/HANDOFF.md`.

---

## `M1` — Calling-Convention Shootout & Core LLVM IR Framework

### 1. ARM64 Calling-Convention Shootout (Before Any Lowerer)
Because `%cpu`, `%mem`, and `eax..edi` total **10 hot values** while standard AArch64 AAPCS64 allocates 8 GPRs (`x0..x7`), run a 30-second assembly shootout on `sims-arm64` using `clang -O3 -S -mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics` on a minimal `.ll` benchmark with a leaf callee (`@leaf`) and non-leaf caller (`@caller` calling `@leaf` twice + guest memory load + `add` + returning `%Regs`):

- **(A) `fastcc`** — 10 args (`%cpu`, `%mem`, `eax..edi`) -> `%Regs`
- **(B) `ghccc`** — 10 args (`%cpu`, `%mem`, `eax..edi`) -> `%Regs` (and tail-call form)
- **(C) `preserve_most`** — 10 args (`%cpu`, `%mem`, `eax..edi`) -> `%Regs`
- **(D) `swiftcc`** — `ptr swiftself %cpu, ptr swifterror %mem, i32 eax..edi` -> `%Regs` (maps `cpu -> x20`, `mem -> x21`, `eax..edi -> w0..w7`) and/or packed `fastcc` if standard `fastcc` spills args 9–10 to the stack.

Inspect emitted Cortex-A35 `.s` for stack spills/reloads (`str`/`ldr [sp, ...]`), register shuffle overhead, callee-save prologue/epilogue cost, direct `bl` emission, and clean `%Regs` multi-register return (`w0..w7`, zero `sret`). Log exact results in `docs/FINDINGS.md` and lock the winner in `docs/DECISIONS.md` and `docs/ARCHITECTURE.md`.

### 2. SSA GPR, Flag & Memory Lowering Strategy
- **GPRs (`eax..edi`):** Function-local `alloca i32` slots initialized from incoming register arguments and packed into `%Regs` on `ret` / synced across calls. LLVM `mem2reg` (`SROA`) promotes them into SSA virtual registers across arbitrary CFGs with zero manual phi-placement bugs; partial 8/16-bit writes (`al`/`ah`/`ax`) lower to `and`/`or`/`shl` bitfield updates.
- **Native SSA Flags (`CF`, `ZF`, `SF`, `OF`, `PF`, `AF`, `DF`):**
  - Function-local `alloca i1` slots (`%cf`, `%zf`, `%sf`, `%of`, `%df`) plus lazy `i8` result slot for `PF` and lazy operands for `AF`.
  - Arithmetic/logic lower directly to `@llvm.{uadd,usub,sadd,ssub}.with.overflow.i{8,16,32}` and `icmp eq / slt`; `Inc`/`Dec` omit writing `%cf` to preserve carry automatically.
  - Under `-O2`/`-O3`, `mem2reg` + DCE eliminates unused flags (`PF`, `AF`, dead `OF`/`CF`) and lowers live flags straight to ARM64 `adds`/`subs`/`cmp`/`tst` + `b.cond`/`cset`.
  - Cross-block flags (`fnstsw ax; sahf; jcc`) remain sound via SSA phis, and `Pushf`/`Popf`/`Lahf`/`Sahf` pack/unpack the standard EFLAGS bitmask on demand.
- **Guest Memory:** `getelementptr inbounds i8, ptr %mem, i64 (zext i32 %va)` with `align 1` loads/stores (plus optional bounds-checked path when `config.checked_memory = true`).

### 3. Core LLVM IR Framework & 5-Symbol C ABI Trampoline (`crates/compiler/src/llvm_backend/`)
- `abi.rs` — `SIMS_GUEST_ABI_VERSION = 1` constants + exact `GuestCpu` struct byte offsets matching `crates/native-host/src/guest_abi.rs`.
- `ir.rs` — Structured textual `.ll` emitter (AArch64/HostNative target triple & datalayout, SSA counter, type/intrinsic declarations, `mem`/`fs:` GEP helpers, `GuestCpu` sync helpers).
- `flags.rs` — Native SSA flag emission (`Arith`, `Logic`, `IncDec`, `Shift`, `Neg`) + `Jcc` condition evaluation (`cc 0..15`).
- `runtime_bridge.rs` — Minimal `guest_rt.c` + `guest_trampoline.ll` exporting strictly 5 `default`-visibility symbols (`sims_guest_abi_version`, `sims_guest_info`, `sims_guest_init`, `sims_guest_run`, `sims_guest_run_at`), keeping all internals hidden/internal, and avoiding inner-loop `--checkpoint_budget` decrements.
- `lower.rs` — Function/block CFG emitter + 1–2 working reference lowerers per instruction family:
  - Data/Stack: `Mov`, `Lea`, `Push`, `Pop`
  - ALU/Compare: `Add`, `Sub`, `Cmp`, `Xor`
  - Shifts: `Shl` (including zero-count flag no-op)
  - Control Flow: `Jcc`, `Jmp` (direct + switch table), `Call` (direct native `call <winner_cc>` + IAT boundary), `Ret`
  - x87 Reference: `Fpu` (`fld m32/m64`, `fadd`, `fstp`, `fnstsw ax`)
- `build.rs` — Sharded `.ll` + `build.ninja` emitter targeting `clang`/`ld.lld` with `-mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics -fvisibility=hidden` (plus `HostNative` mode for local unit tests).

### 4. `M1` Verification Gates
- `llvm-as` / `opt -passes=verify` passes with `0` errors on all emitted `.ll` modules.
- Differential unit tests compile synthetic x86 programs via `emit_llvm_project` -> `clang` -> `dlopen` (`GuestLibrary::open`) and verify exact GPR/flag/memory outputs.
- Binary gates on `libsims_guest.so`: `0` LSE (`llvm-objdump -d`), `GLIBC <= 2.36`, strictly 5 `sims_guest_*` exports (`nm -D --defined-only`), verified direct `bl` calls and zero `cpu->regs[]` spills on internal calls.
- `cargo clippy --workspace --all-targets -- -D warnings` (`0`) & `cargo test --workspace` pass green.

---

## `M2` — Full x86-32 + x87 Lowering (With DeepSeek `.md` Brief Batches)

- **Lead Agent Owns Directly:** Indirect dispatch (`icache`), IAT thunk fast-paths & `dispatch_import` boundary, SEH unwind (`fs:[0]` / `ACTUAL_RETURN_UNWIND`), warm-boot mid-function resume (`g_resume_entries[]`), integration, and `25,617`-function `Sims.exe` emit/link verification.
- **Delegated to DeepSeek via `docs/briefs/`:**
  1. `docs/briefs/m2_batch1_alu_data.md` — `Movsx`, `Movzx`, `Xchg`, `Or`, `And`, `Test`, `Adc`, `Sbb`, `Inc`, `Dec`, `Neg`, `Not`, `Mul`, `Imul`, `Div`, `Idiv`, `Cwde`, `Cdq`, `Bswap`, `Xadd`, `Cmpxchg`, `Xlat`, `Pushad`, `Popad`, `Leave`, `Pushf`/`Popf`/`Lahf`/`Sahf`/`Clc`/`Stc`/`Cmc`/`Cld`/`Std`.
  2. `docs/briefs/m2_batch2_bits_shifts_strings.md` — `Shr`, `Sar`, `Rol`, `Ror`, `Rcl`, `Rcr`, `Shld`, `Shrd`, `Bt`/`Bts`/`Btr`/`Btc`, `Bsf`/`Bsr`, `Setcc`, `Jcxz`, `Movs`/`Stos`/`Lods`/`Scas`/`Cmps` (with `REP`/`REPE`/`REPNE`), `Cpuid`/`Rdtsc`/`Int3`/`Ud2`/`Nop`.
  3. `docs/briefs/m2_batch3_x87_fpu.md` — Complete x87 FPU lowerer covering all `463` real-binary forms (`D8`–`DF`, `m80` 80-bit load/store, transcendental/trig/`fprem`/`frndint`, rounding modes, `_ftol`, stack wrap & indefinite values).
  4. `docs/briefs/m2_batch4_diff_tests_core.md` — Core ISA differential tests adapted from read-only legacy `diff_tests_{core_alu,bits_strings,fpu_flow}.rs`.
  5. `docs/briefs/m2_batch5_diff_tests_x87_edge.md` — Deep x87 & edge-case differential tests adapted from read-only legacy `diff_tests.rs` & `diff_tests_wave3.rs`.

---

## `M3`–`M5` — Headless Parity, ThinLTO + PGO & RG351MP Release

- **`M3`:** Headless `--headless-frames 5` bit-exact `frame_0001.png` (`e848c17f99a398bb03572240354da54212e373d9b629d3a70cc49c9769cbdb79`), Neighborhood boot, `LZ4-v2` warm-boot capture + restore roundtrip (`MP3Decode fb=0`, `0` crashes).
- **`M4`:** Automated 2-pass ThinLTO + Clang PGO pipeline (`-fprofile-generate` -> gameplay trace -> `llvm-profdata merge` -> `-fprofile-use -flto=thin`) targeting Cortex-A35 within `.text <= 25.00 MiB` and `0` LSE.
- **`M5`:** Package via `tools/package_portmaster.sh`, atomic `.tmp` + `fsync` + SHA-256 staging to `dist/` (and `E:\ports\thesims\` if mounted), RG351MP `sims.log` benchmark verification (`44100 Hz` audio 100% enabled), and confirm `sims-arm64` `TERMINATED`.
