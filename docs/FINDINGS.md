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

### `M0` Toolchain Audit & Clean Baseline (`2026-12-22`, `sims-arm64`)
- **Host OS & libc:** Debian 12 Bookworm ARM64 (`Linux 6.1.0-59-cloud-arm64`), **`GLIBC 2.36`** (`ldd (Debian GLIBC 2.36-9+deb12u15) 2.36`).
- **Rust Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1`.
- **LLVM / Clang / LLD / Ninja:**
  - Installed official Debian 12 **`LLVM 16.0.6`** suite (`clang-16`, `opt-16`, `llvm-as-16`, `llvm-dis-16`, `ld.lld-16`, `llvm-objdump-16`, `llvm-profdata-16`, `libclang-rt-16-dev`) alongside default LLVM 14.0.6 (`libclang-rt-14-dev` also installed) and `ninja 1.11.1`.
  - **PGO Smoke Verified:** `clang-16 -O2 -mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics -fprofile-generate=...` -> run -> `llvm-profdata-16 merge` passed (`632 B` `.profdata` produced).
- **Clean Workspace Baseline:**
  - `cargo clippy --workspace --all-targets -- -D warnings`: **`0` warnings**.
  - `cargo test --workspace`: **`290` passed, `0` failed** (`sims-compiler`: `10`, `sims-host`: `32`, `sims-runtime` unit: `229` + `3` ignored, `sims-runtime` integration: `19`).
  - `bash -n` + `CR=0` verified on `portmaster/The Sims.sh`, `tools/gcp_vm_setup.sh`, `tools/package_portmaster.sh`, and `.cfg` files.

### `M1` ARM64 Calling-Convention Shootout (`2026-12-22`, `clang-16 -O3 -mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics`)
Benchmarked non-specialized `dso_local noinline` `@leaf` (1 guest load + 2 ALU updates) and `@caller` (2 consecutive calls to `@leaf` with live state across calls):

| Variant | Leaf Insns | Caller Insns | Arg Stack Spills | Callee-Save Spills | Notes |
| --- | :---: | :---: | :---: | :---: | --- |
| `fastcc` 10-arg (`cpu, mem, eax..edi -> %Regs8`) | 12 | 27 | 2 (leaf) + 4 (caller) | `x30, x19` | Spills `esi`/`edi` onto stack on every call; 13 `mov` shuffles |
| `preserve_mostcc` 10-arg | 12 | 29 | 2 (leaf) + 4 (caller) | `x9, x10, x11, x30` | Worse than `fastcc10` (48B frame) |
| `ghccc` 10-arg | 9 | 14 *(UNSOUND)* | 0 | `x20` + **160B** C boundary | **BROKEN for `call`/`ret`**: omits saving `x30` (LR) across `bl` |
| `swiftcc` 9-arg hybrid (`swiftself cpu`, `mem`, `eax..ebp`, `si_di`) | 11 | 20 | 0 | `x30, x19` | Zero arg spills, but shifts `w0..w6 -> w1..w7` and blocks sibling tail-call |
| `fastcc` 8-arg hybrid (`cpu, mem, eax..ebx, sp_bp, si_di -> %Regs8`) | 12 | 19 | 0 | `x30, x19` | Zero arg spills, tail-call `b` works, still shuffles `x2..x7 <-> x0..x7` |
| `fastcc` 6-arg packed (`4×i64, cpu, mem -> %State6`) | 7 | 7 | 0 | `x30` only | Zero spills, zero `mov` shuffles, but packs/unpacks `eax..ebx` |
| **`fastcc` Regs-First `%GuestState` (`eax..ebx, sp_bp, si_di, cpu, mem -> %GuestState`)** | **5** | **5** | **0** | **`x30` only** | **WINNER (`ADR-006`)**: 0 arg spills, 0 `x19`/`x20` spills, 0 `mov` shuffles, native `bl`/tail `b` |

Winner Cortex-A35 assembly:
```asm
leaf_regsfirst_8:
    ldr w8, [x7, w5, uxtw]
    mov x9, #17179869184
    add x5, x5, x9
    add w0, w8, w0
    ret

caller_regsfirst_8:
    str x30, [sp, #-16]!
    bl  .Lleaf_regsfirst_8$local
    add w0, w0, #1
    ldr x30, [sp], #16
    b   .Lleaf_regsfirst_8$local
```

### `M1` End-to-End ThinLTO Build, Differential Tests & Cortex-A35 Codegen Verification (`2026-12-22`, `sims-arm64`)
- **Workspace Quality:** `cargo clippy --workspace --all-targets -- -D warnings` = **`0` warnings**; `cargo test --workspace` = **`292` passed, `0` failed** (`sims-compiler`: `12`, `sims-host`: `32`, `sims-runtime`: `229 + 19`).
- **IR & ThinLTO Verification:** Every emitted `.ll` shard & `guest_trampoline.ll` passed `llvm-as-16` + `opt-16 -passes=verify`, compiled and linked across 2 shards via `ninja` (`clang-16 -O2 -mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics -flto=thin` + `ld.lld-16 -Wl,--version-script=sims_guest.ver`).
- **End-to-End `dlopen` Differential Suite (`ALL_M1_DIFF_TESTS_OK`):**
  1. Loop ALU + native flags (`xor`/`add`/`dec`/`jnz`/`ret` sum `1..=10` = `55`)
  2. Direct `call` + `push`/`mov`/`lea`/`leave`/`ret 4` (`(10 + 7*4 + 3) + 1 = 42`, `ebp`/`esp` preserved)
  3. Partial 8-bit `al`/`ah` preservation (`0x1234CDAB`) + zero-count `shl eax, cl` preserving `CF=1`
  4. x87 FPU pipeline (`fld f32(1.5)` + `fadd f64(2.25)` -> `3.75` > `3.0` -> `fcomp` + `fnstsw ax` + `sahf` + `ja`)
  5. Static IAT import (`idx=7`) + indirect `call edx` via `GuestCpu::icache` (`fn_sum(142) = 10153`)
- **RK3326 Cortex-A35 Binary Gates (`libsims_guest.so`):**
  - Strictly **5** dynamic exports (`sims_guest_abi_version`, `sims_guest_info`, `sims_guest_init`, `sims_guest_run`, `sims_guest_run_at`)
  - **`0` LSE instructions** (`llvm-objdump-16 -d`)
  - **`GLIBC <= 2.36`** (`objdump -T`)
- **Cortex-A35 `-O3` Codegen Highlights (`m1_cortex_a35_codegen_inspection`):**
  - `fn_00401000` (x86 `sum 1..=ECX` loop): LLVM 16 SCEV closed the entire x86 loop to an $O(1)$ `umull`+`csel` sequence with **0 branches** and **0 `cpu->regs[]` touches** (`x6` unused).
  - `fn_00401100` (`push ebp; mov ebp, esp; mov eax, [ebp+8]; lea eax, [eax+ecx*4+3]; leave; ret 4`): compiled to **10 ARM64 instructions** (`add w8, w8, w1, lsl #2; add w0, w8, #3; ret`) with zero host stack frame.
  - `fn_00401200` -> `fn_00401100` direct `call fastcc %GuestState`: **inlined across functions** (`add w0, w8, #32`, zero `bl`, zero host stack frame, zero `cpu->regs[]` traffic).

### `M2` Full ISA/x87 Lowering, SEH/Resume & 25,617-Function `Sims.exe` ThinLTO Build (`2026-12-22`, `sims-arm64`)
- **Differential & Unit Verification:**
  - `cargo clippy --workspace --all-targets -- -D warnings`: **`0` warnings**.
  - `cargo test -p sims-compiler`: **`23` passed, `0` failed** (`4.41 s`), covering **`209`** core x86-32 ISA cases (`diff_tests_core.rs`), **`202`** x87 FPU cases (`diff_tests_x87.rs`), Cortex-A35 ThinLTO binary gates, and `m2_seh_unwind_and_warmboot_resume` (nested SEH unwind via `ACTUAL_RETURN_UNWIND`, `SIMS_RESUME_RESOLVE_VA` mid-function resume, and `sims_guest_run` 5-dword WinMain stack setup).
  - Pre-merge Lead audit caught & fixed 2 subtle issues before first ARM64 run: `RCR` count-1 `OF` using `MSB(res)` instead of `new_cf` (`lower_bits_strings.rs`), and `cpuid_leaf1` `ECX`/`EDX` mock expectation swap (`diff_tests_core.rs`).
- **Full `Sims.exe` + `gimex.dll` + `ijl10.dll` (`25,617` Functions) Size Optimization Progression:**
  - *Important LLVM 16 `.ll` discovery:* passing `-Os` on the `clang-16` CLI does **not** attach `optsize`/`minsize` attributes when compiling textual `.ll` inputs; functions must carry `minsize optsize` explicitly in `.ll` (for non-PGO builds) so LLVM suppresses cold unrolling/inlining and enables the ARM64 machine outliner.
  - | Iteration | IR+C Size | Ninja ThinLTO Time | `.text` Size | Notes |
    | --- | :---: | :---: | :---: | --- |
    | Initial `-O2`, per-call unwind/trap blocks | `1,163.10 MiB` | `381 s` | `35.94 MiB` | Exceeded 25.00 MiB cap |
    | Shared per-function `%fn_unwind_exit` + CLI `-Os` | `935.86 MiB` | `321 s` | `30.34 MiB` | `-5.60 MiB` from deduplicating ~150k call unwind blocks |
    | **Shared `%fn_unwind_exit` + `.ll` `minsize optsize` + `-Wl,--icf=safe`** | **`936.25 MiB`** (`6.76 s` emit) | **`296 s`** | **`20.54 MiB`** (`21,538,404 B`) | **PASS (`4.46 MiB` headroom for `M4` PGO hot-path inlining!)** |
- **Full `libsims_guest.so` RK3326 Binary Gates (ALL PASSED):**
  - `.text`: **`20.54 MiB`** (`<= 25.00 MiB`)
  - Dynamic exports: strictly **`5`** (`sims_guest_abi_version`, `sims_guest_info`, `sims_guest_init`, `sims_guest_run`, `sims_guest_run_at`)
  - ARMv8.1+ LSE instructions: **`0`** (`llvm-objdump-16 -d`)
  - Max GLIBC symbol version: **`GLIBC_2.29`** (`<= 2.36`)

### `M3` Full-Game Headless Parity & `LZ4-v2` Warm-Boot Verification (`2026-12-22`, `sims-arm64`)
- **`sims-host` Cortex-A35 Release Build (`RUSTFLAGS="-C target-cpu=cortex-a35"`):**
  - Binary size: `6.2 MiB` (`/srv/sims-cache/target/release/sims-host`).
  - RK3326 Gates: **`MAX_GLIBC = GLIBC_2.34`** (`<= 2.36`), **`WASMTIME_REFS = 0`**, and `0` unguarded LSE instructions (`17` total LSE opcodes in `llvm-objdump-16 -d` are exclusively inside `compiler-builtins` runtime-dispatched `__aarch64_{cas,swp,ldadd}*` outline-atomics helpers guarded by `AT_HWCAP`).
- **Test 1 — Cold-Boot Headless Parity (`--headless-frames 5 --profile-boot`, first run, `0` fixes needed):**
  - Booted `ijl10.dll`, `gimexrtz.dll`, and `Sims.exe` (`25,617` functions, `hooks_available = 0x0`) in **`3.77 s`** with **`0` traps, `0` crashes** (`4,264,297` Win32 API calls, `1,026` checkpoints, `RSS = 104.0 MiB`).
  - **`frame_0001.png` SHA-256:** `e848c17f99a398bb03572240354da54212e373d9b629d3a70cc49c9769cbdb79` (**EXACT MATCH**).
- **Test 2 — Full Neighborhood Boot + `LZ4-v2` `warmboot.snap` Capture (`--headless-seconds 65 --profile-boot`):**
  - Background asset loader `tid=3` completed cleanly at **`t = 17.42 s`** (`exit_code = 0x0`).
  - Initial `warmboot.snap` saved (`45.53 MiB` LZ4 / `125.24 MiB` raw = `2.75x`, `97.33 MiB` RAM) in `332.22 ms`; post-init auto-refresh saved **`51.90 MiB`** LZ4 (`159.16 MiB` raw = `3.07x`, `114.30 MiB` RAM across 689 runs, `SIMS1SNAP02`) in `625.90 ms` (`journal=27187940B:0x4910aa8d`).
  - Full `65.14 s` run: `1,525` presented frames (`23.41 FPS avg` including full cold load), `0` traps, `0` crashes, `Audio mix_audio: 1,996 calls, 60.8 ms (0.1% of wall)`.
- **Test 3 — `LZ4-v2` Warm-Boot Restore Roundtrip (`--snapshot warmboot.snap --headless-frames 5 --profile-boot`):**
  - Restored `51.90 MiB` `LZ4-v2` -> `114.30 MiB` RAM (`2` threads, `mono=45647.5 ms`) in **`251.73 ms`** (`pre-entry ready in 280.18 ms`, `RSS = 246.4 MiB`).
  - Resumed `tid=1` mid-function at **`0x00604a20`** (`esp=0x00efee4c`) + parked audio thread `tid=2` cleanly via `g_resume_entries[]` + cold `%resume_dispatch`.
  - Presented **`63` Neighborhood frames in `1.30 s` (`48.46 FPS avg`, `20.6 ms/frame`)** on `sims-arm64` (even with non-PGO `minsize optsize` guest code!), streaming `Music/Modes/NhoodUS/nhood2.mp3` natively in LLVM IR (`30` `mix_audio` calls, `1.0 ms`, `0.1%` of wall) with **`0` traps and `0` crashes**.

### `M4` Whole-Program ThinLTO + Clang-16 PGO Pipeline (`2026-12-22`, `sims-arm64`)
- **Automated 2-Pass Pipeline (`tools/build_pgo.sh` + `--pgo-hot-funcs`):**
  - **`.ll` IR-PGO Micro-Smoke:** Confirmed `clang-16 -O2 -fprofile-generate` natively instruments textual `.ll` IR (`Instrumentation level: IR`), links `libclang_rt.profile` cleanly with `-shared -Wl,--version-script=sims_guest.ver`, flushes `.profraw` on `dlopen` + exit, and `clang-16 -O2 -flto=thin -fprofile-use` consumes `.profdata` cleanly.
  - **Pass 1 (`--pgo-generate --no-thin-lto`, `-O2`):** Built instrumented `libsims_guest.so` (`25,617` functions), ran `65 s` cold-boot + Neighborhood trace (`4.8 MiB` `.profraw`) + `20 s` warm-boot steady-state Neighborhood trace (`4.8 MiB` `.profraw`), merged into `/srv/sims-cache/pgo/sims.profdata` (`5.6 MiB`, `25,640` total functions, `max_fn_count = 216,348,461`, `max_block_count = 7,442,909,722` in `fn_00606395`).
  - **Tier A vs. Tier B Size Budget:**
    - Tier A (`-O2 -flto=thin -fprofile-use` globally, no `minsize` on cold functions): `.text = 28.59 MiB` (`-1.75 MiB` vs unprofiled `-O2`, `3.59 MiB` over `25.00 MiB` cap).
    - **Tier B (`--pgo-hot-funcs hot_funcs.txt`):** Extracted all **`5,344`** executed guest functions (`count > 0`) for full unthrottled `-O2` + ThinLTO + PGO while keeping `0`-count cold functions at `minsize optsize` + `-Wl,--icf=safe`. Result: **`.text = 22.54 MiB`** (`23,633,772 B` <= `25.00 MiB`, **`2.46 MiB` spare headroom**), **`0` LSE**, **`GLIBC_2.29`**, strictly **`5`** dynamic exports.
- **Correctness & Before/After Benchmarks (`sims-arm64`, `hooks_available = 0x0`):**
  - **Cold-Boot Headless Parity (`--headless-frames 5`):** **`frame_0001.png` SHA-256 = `e848c17f99a398bb03572240354da54212e373d9b629d3a70cc49c9769cbdb79` (EXACT)**, `0` traps, `0` crashes.
  - **Side-by-Side Performance (`M3` Unprofiled `20.54 MiB` vs. `M4` ThinLTO + PGO `22.54 MiB`):**
    | Workload (`sims-arm64`, `hooks=0x0`) | `M3` Unprofiled (`minsize`) | `M4` ThinLTO + PGO (`5,344` hot fns `-O2`) | Delta |
    | --- | :---: | :---: | :---: |
    | Cold-boot `--headless-frames 5` | `3.77 s` | **`2.80 s`** | **`-25.7%` wall time** |
    | Background loader `tid=3` finish | `17.42 s` | **`12.20 s`** | **`-30.0%` load time** |
    | 20s Cold-Boot + Neighborhood (back-to-back) | `275` frames (`13.37 FPS`, Guest `63.1 ms/f`) | **`455` frames (`22.45 FPS`, Guest `34.6 ms/f`)** | **`+67.9%` FPS (`1.82×` guest)** |
    | Warm-Boot Steady-State Neighborhood (`LZ4-v2`) | `48.46 FPS` (`20.6 ms/f`) | **`61.01 FPS` (`16.4 ms/f`, Guest `13.8 ms/f`, Host `2.6 ms/f`)** | **`+25.9%` FPS** |
  - **Warm-Boot `LZ4-v2` Roundtrip (`M4` PGO):** Saved `51.49 MiB` `SIMS1SNAP02` (`114.03 MiB` RAM) in `629.96 ms`; restored ready in **`275.55 ms`** (`RSS = 245.7 MiB`), rendered **`1,237` frames in `20.28 s` (`61.01 FPS avg`)** streaming `nhood2.mp3` natively in LLVM IR (`0.1%` wall, `0` traps, `0` crashes).
