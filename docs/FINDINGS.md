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

### `M5` RG351MP Real-Hardware Benchmark & PortMaster Release (`2026-12-22`, Pure LLVM IR `hooks_available = 0x0`)
- **Hardware & Environment:** RG351MP (`4× Cortex-A35 @ 1296 MHz` sustained, Mali-G31 OpenGL ES 3.2, `1 GB RAM`, `dArkOSen`, `Linux 4.4.189`, `SDL_VIDEODRIVER=kmsdrm`, `SDL_AUDIODRIVER=alsa`, `44100 Hz` stereo audio, `GO-Super Gamepad`).
- **Staged & Verified Package (`os.fsync` + read-back SHA-256):**
  - `sims-host.aarch64`: `4.57 MiB` stripped (`GLIBC_2.34 <= 2.36`, `0` Wasmtime, `0` unguarded LSE) — `130c2f32...`
  - `libsims_guest.so`: `32.66 MiB` ELF (`.text = 22.54 MiB <= 25.00 MiB`, `0` LSE, `GLIBC_2.29`, strictly `5` exports, `hooks_available = 0x0`) — `ed505203...`
  - `thesims-rk3326-portmaster.zip`: `1.91 MiB` (copyright-free, `bash -n` + `CR=0`) — `4c3e285a...`
- **Real-Hardware Session (`230.27 s`, `2,367` presented frames, `0` crashes, `0` traps, clean exit `0`):**
  - **Warm-Boot Restore:** `LZ4-v2` `warmboot.snap` (`61.54 MiB -> 101.25 MiB` RAM, `2` threads, `tid=1 @ 0x00604a20`) restored in **`4.93 s`** (`pre-entry ready in 5.75 s`, `RSS = 217.9 MiB`); refreshed on exit (`76.92 MiB LZ4 / 195.57 MiB raw = 2.54x`, `126.11 MiB` RAM) in **`4.28 s`**.
  - **Memory & Thermals:** `RSS = 217.9 -> 435.7 MiB` (peak well under 1 GB), `ZRAM = 5 MiB`, temp `56°C -> 62°C` at `1296 MHz` sustained (zero throttling).
  - **Audio:** `44100 Hz` ALSA playback 100% enabled (`4,180` `mix_audio` calls, `3,573.2 ms` = **`1.6%` of wall**).
  - **FPS by Phase (`hooks_available = 0x0`, ZERO hooks):**
    - Neighborhood steady-state: **`33.7 FPS`**
    - Live Lot steady-state: **`22.2–31.0 FPS`** (`24.8, 31.0, 22.2, 22.8, 26.2, 27.2, 27.8 FPS`)
    - Heavy Lot loading / ExpansionPack7 streaming (`64.11 MiB` reads) & heavy panning: **`5.6–17.6 FPS`** (`0.0–1.0 FPS` during multi-second Lot load screens)
    - Overall 230 s session average (including load pauses): `10.28 FPS` (`97.3 ms/f`: Guest `67.4 ms/f` = `69.2%`, Host API `29.1 ms/f` = `29.9%`, Wait `0.8 ms/f` = `0.8%`).
- **Actionable Post-`M5` Bottleneck Diagnosis (From Real RG351MP `sims.log`):**
  1. **Unwired Inline Win32 IAT Shims (Bucket 1A):** `EnterCriticalSection` (`1.74M` calls, `4.12 s`), `LeaveCriticalSection` (`1.74M`, `3.39 s`), `InterlockedExchange` (`1.60M`, `2.00 s`), `OffsetRect` (`829k`, `1.80 s`), `InterlockedIncrement`/`Decrement` (`952k`, `0.98 s`), `SetRect`/`IntersectRect` (`246k`, `0.64 s`) = **~7.1M host FFI crossings (`12.9+ s`)** eliminable with inline LLVM IR / C IAT shims.
  2. **Neighborhood-Only PGO Coverage Gap:** Pass 1 PGO only trained on headless Neighborhood (`5,344` functions), leaving live-Lot-only hot functions (`0x004017cd` `15.5%`, `0x005bed31` `11.1%`, `0x005b8e8c`/`f0` `21.2%`, `0x004c9e79` `6.2%`, `0x00633e62`/`6d` `9.2%`, `0x00634fa0`/`eb7` `5.6%`, `0x00638160`/`9f` `7.7%`) at `minsize optsize` instead of `-O2` + ThinLTO + PGO.
  3. **Unwired Bucket 1A/1C Architectural & NEON Bridges (`hooks_available = 0x0`):** `SmoothPan` (`0x004a8d7c`), `Pan-LOD` (`0x004ad3ba`/`0x005a0457`), `MP3Decode` (`0x0062f56b` `symphonia`), and the primary RGB565/Iso NEON compositors (Bucket 1C) are not wired yet — combining them with the register-pinned LLVM IR backend + live-Lot PGO is the clear path to surpass C-backend Build #5 across every scene.

### `M6` Bucket #1 Selective Hooks, Inline Win32 IAT Shims & Live-Lot PGO (`2026-12-22`, `sims-arm64`)
- **Architecture & Scope (`ADR-002` Compliant — Strictly Bucket #1, Zero Bucket #2):**
  - Added FNV-1a-verified Bucket #1 recognizer (`hooks.rs`), standalone `-O3 -Wall -Wextra -Werror` ARM64 NEON kernel file (`guest_kernels_b1.c`, 30 functions across 27 `Sims.exe` targets), 16 zero-FFI Win32 IAT leaf shims (`9× user32 Rect*`, `5× kernel32 Interlocked*`, `2× kernel32 CriticalSection` via `CS_MIRROR_MAGIC = 0x4353_4D31`, `0` LSE, covering both static `call`/`jmp [iat]` and multi-descriptor indirect `rt_dispatch_import`), and live-Lot hot-VA promotion (`tools/live_lot_hot_funcs.txt` matched against any instruction VA inside discovered functions).
  - **Key Mid-Hook Invariant Caught & Fixed:** `rt_hook_eaxa_decode_005fbf78` advances `cpu->regs[3]` (`ebx`) and `cpu->regs[7]` (`edi`) on partial-progress fallback (`return 0`). Moving `%reg.0..7` reload directly after the hook call (before branching on `rc != 0`) guarantees both hit and partial-progress fallback stay 100% coherent with zero overhead when `hook_mask` is disabled.
- **Verification & RK3326 Binary Gates (`/srv/sims-cache/llvm-m6-pgo/libsims_guest.so`):**
  - `cargo clippy --workspace --all-targets -- -D warnings`: **`0` warnings**; `cargo test -p sims-compiler`: **`24/24` passed** (including `m6_inline_iat_shims_and_bucket1_hooks`).
  - **`.text` = `24.44 MiB`** (`25,630,784 B`, under `25.00 MiB` even with all Bucket #1 NEON kernels + live-Lot PGO promotion!), **`0` LSE**, **`GLIBC_2.29`**, strictly **`5`** dynamic exports, **`hooks_available = 0x3fb`**.
  - **Bit-Exact A/B Parity (`--hooks off` vs `--hooks all`):** Both runs produced identical `frame_0001.png` SHA-256 = **`e848c17f99a398bb03572240354da54212e373d9b629d3a70cc49c9769cbdb79`** (`2.66 s` / `2.67 s`, `0` traps, `0` crashes).
  - **Key Host/Guest Metrics (`sims-arm64`, `--hooks all`):**
    - `tid=3` background asset loader finish: **`9.67 s`** (`-20.7%` vs `M4` `12.20 s`, **`-44.5%`** vs `M3` `17.42 s`).
    - `symphonia` `MP3Decode`: **`ok=59, fb=0, 1.59 ms (0.01 ms/frame)`**.
    - `EnterCriticalSection` host FFI calls: dropped to **`1`** (contended only); `LeaveCriticalSection`, `OffsetRect`, `SetRect`, `IntersectRect` eliminated from Top 25 Win32 APIs.
  - **Staged SHA-256 (`libsims_guest.so`, `35 MiB` ELF):** `976865e9efe54a75ede80cc0dca62b5ee49a95481b91369b8d9599cb54ae9523` (atomically staged to `dist/` and `E:\ports\thesims\` with `os.fsync` + read-back verification).
- **RG351MP Real-Hardware Benchmark (`E:\ports\thesims\sims.log`, `2026-12-22`, `133.83 s`, `2,039` frames, `hooks_available = 0x3fb`, `0` crashes, `0` traps, exit `0`):**
  - **Warm-Boot Restore:** `LZ4-v2` `warmboot.snap` (`57.38 MiB -> 98.81 MiB` RAM) restored in **`4.59 s`** (`pre-entry ready in 5.42 s`, `RSS = 201.5 -> 304.8 MiB`, `temp = 59°C` @ `1296 MHz` sustained).
  - **`symphonia` `MP3Decode`:** **`ok=279, nonzero=239, fb=0, 76.45 ms (0.04 ms/frame)`**; `44100 Hz` ALSA `mix_audio` = `1.1%` of wall (down from `1.6%`).
  - **`M5` (`hooks=0x0`) vs. `M6` (`hooks=0x3fb`) on RG351MP:**
    - Neighborhood steady-state: **`33.7 FPS -> 51.5 FPS`** (**`+52.8%`**)
    - Live Lot peak steady-state: **`31.0 FPS -> 37.7 FPS`** (`37.7, 34.1, 36.1 FPS`, **`+21.6%`**)
    - Overall session average (incl. load screens & heavy panning): **`10.28 FPS (97.3 ms/f) -> 15.24 FPS (65.6 ms/f)`** (**`+48.2%` FPS**: Guest `67.4 -> 53.8 ms/f` `-20.2%`, Host API `29.1 -> 11.8 ms/f` **`-59.5%`**)
    - Remaining live-Lot dips (`4.2–16.0 FPS`): `Guest C + dispatch` is now `81.9%` (`53.8 ms/f`) because ~20k non-Neighborhood functions (including most live-Lot SPR2/isometric/AI code) still compiled with `minsize optsize` under Neighborhood-only PGO, plus `D3DDevice_DrawIndexedPrimitive` (`9.81 s`, `4.81 ms/f`) and `Surface_Blt` (`5.26 s`, `2.58 ms/f`).

### M6b — Global `-O2` ThinLTO + PGO & O(1) `manifest()` Indirect IAT Shims (2026-12-22)
- **Root Cause of `1.29M` Lowercase IAT Shim Misses (`1.61 s` in `M6` `sims.log`):**
  - `sims-host`'s `linker.rs::prepare_imports` patches guest IAT slots and `GetProcAddress` with canonical lowercase `manifest()` `nativeBindings` slots (`API_BASE + (iat_idx + m_idx) * 4`). When MSVC loads hot IAT pointers (`InterlockedExchange`, `InterlockedDecrement`, `InflateRect`) into callee-saved registers (`mov esi, [iat]; call esi`), `rt_call_indirect` -> `rt_dispatch_import` receives the `manifest()` slot VA rather than the static import slot VA.
  - **Fix:** Added `sims-runtime` dependency to `crates/compiler/Cargo.toml` so `emit_llvm_project` registers all matching `sims_runtime::kernel::manifest()` slots alongside static IAT slots, and upgraded `rt_try_indirect_shim` in `runtime_bridge.rs` from a linear scan to an O(1) `< 1 KB` byte lookup table (`g_shim_kind_by_slot[(api_va - SIMS_API_BASE) >> 2]`). Verified by extending `m6_inline_iat_shims_and_bucket1_hooks` (`0` host FFI hits on high-slot `InterlockedExchange`).
- **Global `-O2` Pass 2 Rebuild (`GLOBAL_O2=1`, omitting `--pgo-hot-funcs`):**
  - Reused cached `/srv/sims-cache/pgo-m6/sims.profdata` (`SKIP_PASS1=1 GLOBAL_O2=1`) so all `25,617` functions compile at `-O2 -flto=thin -fprofile-use` with zero `minsize optsize`.
  - **Binary Gates (`/srv/sims-cache/llvm-m6b-o2/libsims_guest.so`, `35,250,480 B`, SHA-256 `2bf3306373870193daac0f58ada806f4fba988f4ed8fc31fb99bc031c8fe8cbb`):**
    - **`.text = 28.98 MiB`** (`30,386,704 B`; permitted per user `.text` override to benchmark RG351MP live-Lot performance first), **`0` LSE**, **`GLIBC_2.29`**, strictly **`5`** exports, `hooks_available = 0x3fb`.
  - **Headless Verification:** Bit-exact `frame_0001.png` (`e848c17f99a398bb03572240354da54212e373d9b629d3a70cc49c9769cbdb79`), **`0`** lowercase `InterlockedExchange`/`InterlockedDecrement`/`InflateRect` calls in Top 25 Win32 APIs, `0` crashes, `0` traps.
  - **Staged:** Atomically staged (`os.fsync` + read-back SHA-256 `2bf33063...`) to `dist/libsims_guest.so` and `E:\ports\thesims\libsims_guest.so`.
  - **RG351MP Real-Hardware Verification (`E:\ports\thesims\sims.log`, `198.03 s`, `7,546` frames, `hooks=0x3fb`, `0` crashes, `0` traps, clean `ExitProcess(0)`):**
    - **Neighborhood steady-state:** **`53.5–55.3 FPS`** (vs `51.5 FPS` in `M6`, `33.7 FPS` in `M5` -> **`+64.1%` vs `M5`**, confirming `.text = 28.98 MiB` caused zero i-cache regression on Cortex-A35).
    - **Live Lot steady-state:** **`44.1–51.9 FPS`** (peaked at **`51.9 FPS`**, sustained `44–49 FPS`; heavy panning/Buy-mode **`24.8–38.9 FPS`** vs `4.2–16.0 FPS` dips in `M6`).
    - **Overall session average:** **`38.10 FPS` (`26.2 ms/frame`)** vs `15.24 FPS` (`65.6 ms/f`) in `M6` (**`2.50×`**) and `10.28 FPS` (`97.3 ms/f`) in `M5` (**`3.71×`**):
      - `Guest C + dispatch`: **`18.4 ms/frame`** (`70.0%`) vs `53.8 ms/frame` in `M6` (**`2.92×` faster**) and `67.4 ms/frame` in `M5` (**`3.66×` faster**).
      - `tid=1 Host API exec`: **`7.9 ms/frame`** (`30.0%`) vs `11.8 ms/frame` in `M6` (**`-33.1%`**) and `29.1 ms/frame` in `M5` (**`-72.9%`**).
    - **O(1) `manifest()` IAT Shim Verification:** **`0`** calls to `kernel32.dll!InterlockedExchange`, `kernel32.dll!InterlockedDecrement`, or `user32.dll!InflateRect` in Top 25 Win32 APIs (down from `1,290,531` calls / `1.61 s` in `M6`).
    - **Audio & Stability:** `symphonia` `MP3Decode ok=5,353, nonzero=5,274, fallback=0, resets=0 (0.20 ms/f)` (`nhood1.mp3` + `buy1.mp3`); `44100 Hz` ALSA `mix_audio = 0.9%` wall; `LZ4-v2` restore `4.59 s`; `RSS = 201.8 -> 326.6 MiB`, `temp = 60°C` @ `1296 MHz`.
    - **Remaining Top Host Hotspots:** `ddraw.dll!Surface_Blt` (`26.58 s`, `3.52 ms/f`), `ddraw.dll!D3DDevice_DrawIndexedPrimitive` (`15.87 s`, `2.10 ms/f`), `USER32.dll!DispatchMessageA` (`4.88 s`, `0.65 ms/f`).

### M7 — Host `Surface_Blt` & `D3DDevice_DrawIndexedPrimitive` + `@rt_icall_fastcc` + Live-Lot PGO + Global `-O3` ThinLTO (2026-12-22)
- **Host `Surface_Blt` & `D3DDevice_DrawIndexedPrimitive` Optimizations (`crates/runtime` + `Cargo.toml`):**
  - Cached 8→16 RGB565 palette LUT on `Palette` (`#[serde(skip)]` — 100% `warmboot.snap`-compatible, updated on `create_palette` / `Palette_SetEntries`).
  - Eliminated per-call `Surface` struct clone in host-to-host `blit()`, added contiguous/pointer-increment row copy & NEON 16-bit `fill_u16_span`, removed redundant Cortex-A35 `vmaxvq_u16` branch in `blit_16_src_key`, and switched `blit_8to16_lut` unkeyed loop to unchecked `write_unaligned`.
  - In `D3DDevice_DrawIndexedPrimitive` (`d3d/{raster,texture,parallel}.rs`): added direct RGB565 texel fetch (`sample_nearest_rgb565_direct`, skipping RGB565→ARGB8888→RGB565 round-trip), dedicated Gouraud-modulated opaque 16bpp loop for 3D Sim characters, per-span `z_q` & `flat_rhw` hoisting, `f32` bilinear sampling, and `total_area >= 1536` floor before waking 3 worker threads on tiny Sim sub-meshes. (Preserved exact iterative `row_e0..e2` band stepping for 100% single-vs-multicore bit-exactness.)
  - Enabled `codegen-units = 1` in `[profile.release]` (`Cargo.toml`), shrinking stripped `sims-host.aarch64` from `4.57 MiB -> 3.9 MiB`.
- **Zero-Spill `fastcc` Indirect Call (`@rt_icall_fastcc`):**
  - Replaced `spill_gprs_to_cpu() + rt_call_indirect() + reload_gprs_from_cpu()` at indirect `call`/`jmp` sites with a single shared `fastcc %GuestState @rt_icall_fastcc(...)` helper in `guest_trampoline.ll` that checks `cpu->icache[slot]` and tail-calls the `fastcc` target directly in `x0..x7` with `0` GPR spills.
  - **Profile Discovery:** In the live-Lot PGO run (`sims.profdata`), **`rt_icall_fastcc` was the #1 hottest function in the entire binary with `501,221,524` hits** — eliminating ~16 billion memory spill/reload accesses across C++ vtable calls!
- **Automated Live-Lot + Panning PGO (`--headless-script` + `tools/pgo_live_lot.script`) & Global `-O3` ThinLTO:**
  - Added `--headless-script` to `sims-host` and captured a merged cold-Neighborhood + warm-live-Lot (`UserData/Houses/House02.iff`, Speed 2/3, 4-way right-drag & arrow panning, zoom/rotate, Buy/Live mode) `5.6 MiB` `sims.profdata`.
  - Added `--opt-level O3`, `-Wl,--lto-O3`, and `-Wl,--call-graph-profile-sort` so `ld.lld-16` packs hot live-Lot call chains onto the same 4 KB pages for Cortex-A35's L1I/iTLB.
- **Verification & Binary Gates (`sims-arm64`):**
  - `cargo clippy --workspace --all-targets -- -D warnings`: **`0` warnings**; `cargo test --workspace`: **`304/304` passed**.
  - `libsims_guest.so` (`35,818,112 B`, SHA-256 `bb5811ab9a62f62fbf0ee6c5d1fb5588e620bf922b8414b5eb1e55205c056e49`): **`.text = 29.50 MiB`** (`+0.52 MiB` vs `M6b` despite `-O3`), **`0` LSE**, **`GLIBC_2.29`**, strictly **`5`** exports, `hooks_available = 0x3fb`.
  - `sims-host.aarch64` (`4,071,376 B`, SHA-256 `5f170604e34930179428760f418fa03971ade5ca9f72df06f6020df2cda23c13`): **`GLIBC_2.34`**, **`WASMTIME_REFS = 0`**, `0` unguarded LSE (`17` guarded `libgcc` helpers).
  - Headless cold-boot `frame_0001.png` (`2.16 s`): SHA-256 **`e848c17f99a398bb03572240354da54212e373d9b629d3a70cc49c9769cbdb79` (BIT-EXACT)**; `LZ4-v2` warm-boot live-Lot (`1,344` D3D draw calls, `MP3Decode ok=155 fb=0`, `0` crashes).
  - Atomically staged (`os.fsync` + read-back SHA-256) to `dist/` and `E:\ports\thesims\`.
- **`M7b` Stability & `SmoothPan` Fix + RG351MP 7.9-Minute Real-Hardware Verification (`2026-12-22`, `E:\ports\thesims\sims.log`):**
  - **Root Causes Found via 8-Frame ARM64 `x29` Backtrace (`crash.rs`) & Post-`SDL_Init` Signal Re-Install (`main.rs`):**
    1. `-O3`/`--lto-O3` caused a reproducible `SIGSEGV` in `fn_00436af7` (`+0x1c50`) while moving in a live Lot; switching Pass 2 back to `-O2` (keeping `@rt_icall_fastcc` + live-Lot PGO + `--call-graph-profile-sort`) resolved it 100% (`0` crashes across `472.98 s`).
    2. `SmoothPan` (`rt_hook_smooth_pan_004a8d7c`) and `AABB` NEON (`fn_0059a1ce`) had mid-block jump targets (`0x004a8d72`) not present in `block_index`; splitting basic blocks at mid-hook targets in `lower.rs` activated true 360° analog `SmoothPan` + `Pan-LOD` + `0.35x -> 1.0x` hold-time ramp (`SIMS_PAN_SPEED="220"`, `SIMS_PAN_INVERT="1"`).
  - **Final `M7b` Binaries:** `libsims_guest.so` (`.text = 29.21 MiB`, `0` LSE, `GLIBC_2.29`, `5` exports, SHA-256 `674268ed...`) + `sims-host.aarch64` (`3.9 MiB`, `GLIBC_2.34`, `0` Wasmtime, SHA-256 `b9c7ae6f...`).
  - **RG351MP Results (`472.98 s`, `9,218` frames, multiple Lots, `0` crashes, clean `ExitProcess(0)`):**
    - Live-Lot peak FPS: **`56.3 FPS`** (`47.7–56.3 FPS` steady-state across both Lots; up from `51.9 FPS` in `M6b`).
    - `ddraw.dll!Surface_Blt`: **`2.50 ms/frame`** (down from `3.52 ms/f` in `M6b`, **`-29.0%`**).
    - `SmoothPan` & `Pan-LOD` verified active: `[hud-layout] live=3746 tall=973 hidden=2784 modal=1111` (`8,614` Lot frames), `[pan-lod] mode=smooth lod=auto activations=56 deactivations=56 gc_defers=384`.
    - Audio & thermals: `symphonia` `MP3Decode ok=770, nonzero=689, fb=0 (0.02 ms/f)`, `44100 Hz` ALSA `1.7%` wall, `temp = 58–59°C` @ `1296 MHz`.
