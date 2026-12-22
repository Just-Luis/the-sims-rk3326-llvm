# M2 Batch 5 Report — x87 FPU & Cortex-A35 Gate Differential Test Suite

**Drop-in file:** `crates/compiler/src/llvm_backend/diff_tests_x87.rs`
**Wiring:** `crates/compiler/src/llvm_backend/mod.rs` → `#[cfg(test)] mod diff_tests_x87;` (declared before `mod tests;`)
**Harness reused unchanged:** `tests.rs::{DiffCase, CaseResult, run_llvm_diff_cases, has_tool}` (no redefinition, no private helpers touched).

---

## 1. Test Matrix & Counts

| `#[test]` function | `DiffCase` count | What it pins down |
|---|---:|---|
| `diff_x87_mem_arith_loads_stores_and_int_conversions` | 86 | `0xD8`/`0xDC`/`0xDA`/`0xDE` all 8 `reg_field` memory ops; `D9`/`DD`/`DB`/`DF` loads & stores; `fild`/`fist`/`fistp` m16/m32/m64; integer saturation; all 4 rounding modes on `frndint` + `fistp m32` |
| `diff_x87_reg_arith_reversed_dc_de_and_stack_ops` | 35 | 16 binary register forms (incl. reversed `0xDC`/`0xDE` sub/div), 9 stack/`FP_TOP` forms, 7 constants, 3 unary ops |
| `diff_x87_comparisons_ftst_fxam_and_status_control` | 32 | `fcom`/`fcomp`/`fcompp`/`fucom*`/`ftst`, `fnstsw ax`+`sahf` `ja`/`jb`/`je`/`jp`, `fnstsw m16`, `fldcw`/`fnstcw`, `fxam` (7 classes), `fnclex`, `fninit` |
| `diff_x87_transcendentals_fscale_fprem_m80_env_save` | 26 | 8 libm transcendentals, 5 `fscale`, 4 `fprem`/`fprem1`, 6 `m80` roundtrips, `fnstenv`/`fldenv`, `fnsave` reset, `fnsave`/`frstor` |
| `diff_x87_all_isa_thinlto_cortex_a35_gate` | 23 | one case per x87 family, then Cortex-A35 `-flto=thin` IR/asm/ELF gates |
| **Total** | **202** | |

### Opcode families covered

* **Memory arithmetic rows** — `0xD8` (m32f), `0xDC` (m64f), `0xDA` (m32i), `0xDE` (m16i) × `reg_field` `/0 fadd`, `/1 fmul`, `/2 fcom`, `/3 fcomp`, `/4 fsub`, `/5 fsubr`, `/6 fdiv`, `/7 fdivr` = **32 cases**.
* **Loads/stores** — `D9 02/12/1A` (`fld/fst/fstp m32`), `DD 02/12/1A` (`m64`), `DB 02/12/1A` (`fild/fist/fistp m32`), `DF 02/12/1A` (`fild/fist/fistp m16`), `DF 2A/3A` (`fild/fistp m64`), `DB 29`/`DB 3A` (`m80`), `DD 01`/`DB 2B`/`DB 3B` (subnormal `m80` chain).
* **Register/stack forms** — `D8 E1/E9/F1/F9`, `DC C1/C9/E1/E9/F1/F9`, `DE C1/C9/E1/E9/F1/F9`, `D9 C1/CA/D0/E0/E1/E8..EE/F6/F7/FA/FC`, `DD C0/D1/D8/D9`.
* **Compare/status** — `D8 D1/D9`, `DE D9`, `DD E1/E9`, `DA E9`, `D9 E4/E5`, `DF E0`+`9E`, `DD 3A`, `D9 2A/3A`, `DB E2/E3`.
* **Rounding modes** — `0x0000` nearest-even, `0x0400` floor, `0x0800` ceil, `0x0C00` truncate; applied to both `frndint` (`D9 FC`) and `fistp m32` (`DB 1A`) for `2.5`, `-2.5`, `2.3`, `-2.3`, `3.5`, `-3.5`, `2.9`, `-2.9` (18+18 cases).
* **Transcendental helper IDs** — `1 fpatan`, `2 fptan`, `3 fyl2x`, `4 f2xm1`, `5 fyl2xp1`, `6 fsin`, `7 fcos`, `8 fsincos`.
* **Real-mode/32-bit FPU env** — `fnstenv` (28 B), `fldenv`, `fnsave` (108 B), `frstor`, `fnclex`, `fninit`.

---

## 2. Design Decisions

1. **Tolerances.**
   * **Bit-exact** (`assert_eq!` on `f64`/integer bytes): every single-operation IEEE result (`fadd/fsub/fdiv…` on exactly representable operands), all integer conversions, all `m80` byte roundtrips, all status-word/control-word masks. Rust's `a / b` and the emitted LLVM `fdiv double` are the same correctly-rounded operation, so `10.0/3.0` and `4.0/10.0` are legitimate exact expectations.
   * **`1e-15`**: the six IEEE-754 constant pushes (`fldl2t`, `fldl2e`, `fldpi`, `fldlg2`, `fldln2`, `fld1`) against `std::f64::consts::{LOG2_10, LOG2_E, PI, LOG10_2, LN_2}`. The lowerer emits hex-float literals so these are in practice exact; the tolerance documents the contract rather than the implementation.
   * **`1e-12`**: only the libm-routed transcendentals (`fsin`, `fcos`, `fsincos`, `fpatan`, `fptan`, `fyl2x`, `f2xm1`, `fyl2xp1`), where `guest_rt.c` calls `sin/cos/tan/atan2/log2/expm1/log1p` from the host libm and Rust's `f64` methods may differ by protocol (not semantics).
   * **`NaN`-aware comparator** `close()` treats `NaN` vs `NaN` as a match so unordered/saturation cases stay readable.
2. **`m80` bit patterns** — all ten-byte literals were derived by hand/independently (`-42.25` ⇒ significand `0xA900000000000000`, exponent-half `0xC004` ⇒ `[00×7, A9, 04, C0]`), plus `+0.0`, `+Inf` (`[00×7, 80, FF, 7F]`), `-Inf` (`[00×7, 80, FF, FF]`). The subnormal case is a *double* subnormal (`1e-310`) round-tripped `f64 → m80 → f64`; its expected 80-bit image `[00,00,58,31,87,5B,44,93,F9,3B]` (exponent `0x3BF9`, mantissa `0x93445B8731580000 = 0x12688B70E62B << 19`) was derived from the documented normalisation rule, not copy-pasted from the implementation.
3. **`FP_TOP` discipline** — only a handful of cases preset a non-zero top (`fnstsw_m16_top3` TOP=3, `fnstenv/fldenv` TOP=2, `fnsave*` TOP=3). All others start at TOP=0 so `ST(k) == fp_regs[k]`, which keeps the expected values auditable; `st(res, k)` is still used everywhere so the SVG/`FP_TOP`-wrapping behaviour is exercised by the pop/push cases (`TOP` asserted after every mutating form, including the `7 → 0`, `0 → 7` wrap).
4. **Memory addressing conventions** — `[edx]` (`mod=00, rm=2`) for every row except `m80` (`[ecx]` = `rm=1` for `fld tbyte`, `[ebx]` = `rm=3` in the subnormal chain), `MEM0..MEM2 = 0x3000/0x3100/0x3200` (inside the harness' 64 KiB RAM, well clear of `ESP=0x1000`/`TEB=0x2000`).
5. **No private harness reuse** — `decode_synthetic`/`build_and_run_c_harness`/`temp_test_dir` in `tests.rs` are private, so the gate test builds its own `GuestMem`/`split_blocks` decode + temp dir + `ninja` invocation from public APIs only.
6. **Gate portability** — the IR/assembly half of the gate runs on any host with `clang-16`; the ELF gates (exports / LSE / GLIBC) need a native `aarch64` link and are therefore guarded by `std::env::consts::ARCH == "aarch64"` **after** the host differential run, so the test skips (never fails) on x86-64/Windows dev hosts.

---

## 3. Findings & Edge-Case Verification Data

### 3.1 Reversed `0xDC`/`0xDE` sub/div direction (the classic decoder trap)

`ST(0)=10.0, ST(1)=3.0`:

| Bytes | Mnemonic | Semantics | Result |
|---|---|---|---|
| `D8 E1` | `fsub st0, st1` | `ST(0) - ST(1)` | `ST(0)=7.0` |
| `D8 E9` | `fsubr st0, st1` | `ST(1) - ST(0)` | `ST(0)=-7.0` |
| `D8 F1` | `fdiv st0, st1` | `ST(0) / ST(1)` | `10.0/3.0` |
| `D8 F9` | `fdivr st0, st1` | `ST(1) / ST(0)` | `0.3` |
| `DC E1` | `fsubr st1, st0` | `ST(0) - ST(1)` | `ST(1)=7.0` |
| `DC E9` | `fsub st1, st0` | `ST(1) - ST(0)` | `ST(1)=-7.0` |
| `DC F1` | `fdivr st1, st0` | `ST(0) / ST(1)` | `ST(1)=10.0/3.0` |
| `DC F9` | `fdiv st1, st0` | `ST(1) / ST(0)` | `ST(1)=0.3` |
| `DE E1` | `fsubrp st1, st0` | `ST(0) - ST(1)`, pop | new `ST(0)=7.0`, `TOP=1` |
| `DE E9` | `fsubp st1, st0` | `ST(1) - ST(0)`, pop | new `ST(0)=-7.0`, `TOP=1` |
| `DE F1` | `fdivrp st1, st0` | `ST(0) / ST(1)`, pop | new `ST(0)=10.0/3.0` |
| `DE F9` | `fdivp st1, st0` | `ST(1) / ST(0)`, pop | new `ST(0)=0.3` |

`reg_field` mapping used throughout: memory rows `0xD8/0xDC/0xDA/0xDE` `/4 = ST(0)-mem`, `/5 = mem-ST(0)`, `/6 = ST(0)/mem`, `/7 = mem/ST(0)`; register `0xDC`/`0xDE` rows invert the *destination* (`ST(i)`), hence `/4 = ST(0)-ST(i)`, `/5 = ST(i)-ST(0)`, `/6 = ST(0)/ST(i)`, `/7 = ST(i)/ST(0)`.

### 3.2 `fist*` saturation + `FP_STATUS` IE (bit 0)

| Case | Value | Stored | Status |
|---|---|---|---|
| `fistp m16` | `40000.0` | `0x8000` (`i16::MIN`) | bit 0 set |
| `fistp m32` | `3.0e9` | `0x8000_0000` (`i32::MIN`) | bit 0 set |
| `fistp m32` | `NaN` | `0x8000_0000` | bit 0 set |
| `fistp m64` | `1.0e20` | `0x8000_0000_0000_0000` (`i64::MIN`) | bit 0 set |

The suites assert **both** the `INT*_MIN` bytes and `(FP_STATUS & 1) != 0`, and that `FP_TOP` still advances exactly once (the pop still happens on the saturated path).

### 3.3 `fxam` C0–C3 masks

| Value | `FP_STATUS & 0x4700` | Derivation |
|---|---|---|
| `+0.0` | `0x4000` | C3=1 |
| `-0.0` | `0x4200` | C3=1, sign⇒C1=1 |
| `+42.0` | `0x0400` | C2=1 (normal) |
| `-42.0` | `0x0600` | C2=1, C1=1 |
| `+Inf` | `0x0500` | C2=1, C0=1 |
| `-Inf` | `0x0700` | C2=1, C0=1, C1=1 |
| `NaN` | `0x0100` | C0=1 |

Assertions mask with `0x4700` so unrelated exception bits can never make a pass look like a fail.

### 3.4 `fscale`

| `ST(0)`, `ST(1)` | Expected | Reason |
|---|---|---|
| `1.5`, `3.0` | `12.0` | `1.5·2^3` |
| `12.0`, `-2.9` | `3.0` | `ST(1)` truncated toward zero ⇒ `-2`, `12·2^-2` |
| `1.5`, `NaN` | `NaN` | unordered exponent ⇒ qNaN |
| `1.5`, `2000.0` | `+Inf` | exponent-field overflow |
| `-1.5`, `-2000.0` | `-0.0` | exponent-field underflow keeps the sign bit (`is_sign_negative`) |

### 3.5 `fprem` vs `fprem1`

| Operands | `fprem` (`D9 F8`) | `fprem1` (`D9 F5`) |
|---|---|---|
| `10.75, 3.25` | `10.75 - 3·3.25 = 1.0`, `FP_STATUS=0` | `rint(3.3077)=3` ⇒ `1.0`, `FP_STATUS=0` |
| `5.5, 2.0` | `trunc(2.75)=2` ⇒ `1.5` | `rint(2.75)=3` ⇒ `-0.5` |

Both remainders are exactly representable, so they are compared numerically *and* `FP_STATUS` is asserted `== 0` (exact-remainder / no C2).

### 3.6 `fnsave` / `frstor` (108-byte image)

* `fnsave` writes **exactly 108 bytes**, then resets `FP_TOP=0`, `FP_STATUS=0`, `fp_control=0x027F`; the test also checks the image header: cw at `+0` (`0x0A7F` ⇒ `7F 0A`) and sw at `+4` (`(0x0500 & 0xC7FF) | (3 << 11) = 0x1D00` ⇒ `00 1D`).
* `frstor` restores `fp_control`, `FP_TOP`, `FP_STATUS` **and all eight physical `ST` slots bit-exact** (`assert_eq!(r.fp_regs, saved_fp_regs)`), with `fninit` executed in between to guarantee the restore is doing the work.
* `fnstenv` (28 B) / `fldenv`: preset `fp_control=0x1B3F`, `TOP=2`, `FP_STATUS=0x0500`; the saved sw is `0x1500`, and `fldenv` restores exactly `0x1B3F / 2 / 0x0500`.
* **Slot-order note / review item:** `rt_fnsave` stores the eight 80-bit registers as `ST(0), ST(7), ST(6), …, ST(1)` (`slot = (TOP + ((8-j)&7)) & 7`), i.e. a rotation, while Intel documents the image as `ST(0)…ST(7)` in stack order. `rt_frstor` uses the identical mapping, so the roundtrip is self-consistent and is what the suite asserts; the suite deliberately does **not** assert offsets `38..` so a future fix to Intel order will not break it. Only `+28..+38 == m80(ST(0))` (identical under both conventions) is pinned.

### 3.7 Status-word / control-word masks

* `fnclex` (`DB E2`): `0xFFFF → 0x7F00` (`& ~0x80FF`: clears the low byte incl. all exception flags + ES and bit 15 (B), preserves C0–C3 in bits 8–14); `FP_TOP=5` and `fp_control=0x1B3F` untouched.
* `fninit` (`DB E3`): `TOP 3→0`, `STATUS 0x1234→0`, `cw 0x1B3F→0x027F`.
* `fnstsw m16` (`DD 3A`): `sw = (STATUS & 0xC7FF) | ((TOP & 7) << 11)`; with `TOP=3` and `ST(0)<ST(1)` the word is `0x1900` (`0x0100 | 0x1800`), which validates the top-field packing, not just the condition bits.
* `fnstsw ax` + `sahf`: AH carries `C0→CF`, `C2→PF`, `C3→ZF`, so `<` ⇒ `jb`, `==` ⇒ `je`, `>` ⇒ `ja`, unordered (`0x4500`) ⇒ `jp`; one extra case proves `ja` is *not* taken for `<`.

---

## 4. Known Risks / Review Focus

1. **Batch dependency (expected).** These suites are pure black-box tests: they will only pass once Batch 3 (`lower_fpu.rs`) and the `sahf`/`jcc` lowering from Batch 4 are merged. Nothing here compensates for missing lowering — unknown forms trap with `TRAP_UNREACHABLE` and the assertions fail loudly, which is the intended signal.
2. **`rt_round_ctrl` and host `rint`.** Nearest-even relies on the emulator's own MXCSR rounding mode being the default; if any other test in the same process changes it (it should not), the `frndint_near_*` / `fist_near_*` cases are the first to fail.
3. **libm ULP drift on ARM64/glibc 2.36.** `fcos`/`fsin`/`fptan`/`fyl2xp1` are compared against Rust's `f64` methods with a `1e-12` absolute tolerance. For magnitudes ≈ 0.5–8 this is ~10³ ULP of head-room, so glibc's different `sin`/`cos` implementations (or the absence of `fma`) must not trip it; if anything narrower is ever required, tighten per-function rather than globally.
4. **`fnsave` slot rotation (see §3.6).** Currently self-consistent but not Intel-order for `TOP != 0`. If `sims` ever inspects a saved 108-byte image, `rt_fnsave`/`rt_frstor` should be switched to `ST(0)…ST(7)` order together — the test only pins the roundtrip + `ST(0)` slot, so it will follow such a fix.
5. **`fcompp`/`fucompp` on an empty stack.** The suite only compares with two live registers; `FP_TOP` under/overflow (real x87 sets C1/IE) is not modelled by the M1/M2 helpers and is out of scope here.
6. **Gate host gating.** The export/LSE/GLIBC assertions only run on native `aarch64` hosts with `ninja`/`nm`/`objdump`; on `sims-arm64` they are the authoritative RK3326 gates. On any other host the test still verifies `llvm-as-16` on every shard, then runs `clang-16 -S -mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics` and asserts that no LSE mnemonic appears in the generated assembly plus that the `fn_00401000` entry symbol survives. On non-`aarch64` hosts the command additionally pins `--target=aarch64-linux-gnu`, because otherwise clang validates `-mcpu=cortex-a35` against the *x86 host* triple and aborts (this was found and fixed during execution — see §5).
7. **`checked_memory` is `false`** in every suite (`run_llvm_diff_cases(..., false)`) because the x87 helpers route their own bounds checks through `rt_mem_ok`; enabling checked memory here would only add `TRAP_MEM_OOB` noise for in-range accesses.

---

## 5. Verification Notes (executed)

Environment used for the executable verification: **Ubuntu 26.04 (x86_64 WSL)**, `rustc 1.100.1`, LLVM/clang 21.1.8 exposed through `-16`-suffixed driver shims (`clang-16`, `llvm-as-16`, `opt-16`, `llvm-objdump-16`, `ld.lld-16`) plus real `ninja 1.13.2`. All four `lower_*.rs` batches and `diff_tests_core.rs` were present in the tree.

| Command | Result |
|---|---|
| `cargo clippy -p sims-compiler --all-targets -- -D warnings` | **clean, exit 0** (no warnings from this module) |
| `cargo test -p sims-compiler diff_x87 -- --test-threads=1` | **5 passed, 0 failed** (all **202** `DiffCase`s executed end-to-end through decode → IR → `llvm-as` → `opt -passes=verify` → ThinLTO `-shared` → `dlopen`) |

Instrumentation of the tool shim confirmed the harness was not short-circuiting: the run issued **37** `clang-16` invocations (**17** on `shard_*.ll`, **5** on `driver.c`, the rest `.ver`/`--version`/`.so` links), i.e. all five suites really built and executed their shared libraries.

Findings from the first execution attempt (both fixed before final delivery):

* The `sahf` branch cases originally emitted `fnstsw ax` without a preceding comparison, so `FP_STATUS` was still `0` and every `jb`/`je`/`jp` case read the wrong flags. Both the suite cases and the gate case now start with `D8 D1` (`fcom st(1)`); the `jcc rel8 = 0x06` displacement is unaffected because it is relative to the end of the jump.
* The `fnstsw m16` cases likewise needed the explicit `fcom` so the status word is `0x0100` (and `0x1900` with `FP_TOP=3`) instead of `0x0000`.
* The Cortex-A35 codegen step failed on x86 with `unsupported option '-mcpu=' for target 'x86_64-pc-linux-gnu'`; the fix is the `--target=aarch64-linux-gnu` argument described in §4 item 6.
* The gate's shard loop now filters on `shard_*` (not `*.ll`) and accumulates the `fn_00401000` check across shards, because the entry function only lands in `shard_00` while `guest_trampoline.ll` is also part of `project.files`.

Not exercised on that host (by design, host-gated): the `nm -D` 5-export gate, the `llvm-objdump` LSE scan of the linked ELF, and the `objdump -T` GLIBC ≤ 2.36 scan. Those remain the responsibility of the `sims-arm64` run.

**Workspace gate:** `cargo clippy --workspace --all-targets -- -D warnings` also finishes with **exit 0** (all four crates), so the hard quality gate is green for the merged M2 tree as verified here.
