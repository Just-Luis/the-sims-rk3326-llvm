# DeepSeek Task Brief — M2 Batch 5: x87 FPU & Cortex-A35 Gate Differential Test Suite (`diff_tests_x87.rs`)

> **Parallel Execution Ready:** This brief is 100% self-contained and has zero dependencies on Batches 1–4.
> **Target Drop-In File:** `crates/compiler/src/llvm_backend/diff_tests_x87.rs`

---

## 1. Your Deliverables (2 Outputs Required)

Produce **two clearly separated outputs**:

1. **Drop-in Rust Test Module (`crates/compiler/src/llvm_backend/diff_tests_x87.rs`):**
   Complete, drop-in Rust test module (wired into `mod.rs` as `#[cfg(test)] mod diff_tests_x87;`) testing **all x87 FPU instructions, rounding modes, integer saturation/indefinite values, reversed `DC`/`DE` register arithmetic, 80-bit `m80` extended floats, `fnsave`/`frstor`/`fnstenv`/`fldenv`, transcendentals, `fscale`/`fprem`/`fprem1`, and an all-ISA ThinLTO Cortex-A35 binary gate**, inside a single ` ```rust ... ``` ` code block.

2. **Brief Report Markdown (`docs/briefs/reports/m2_batch5_diff_tests_x87_report.md`):**
   A concise, structured Markdown report inside a single ` ```markdown ... ``` ` code block (see §5 for required sections: decisions, findings, test vector counts, edge cases covered, and verification notes).

---

## 2. Exact Shared Test Harness Already Built in `tests.rs`

Import these directly — do **NOT** redefine them:

```rust
use super::abi;
use super::tests::{has_tool, run_llvm_diff_cases, DiffCase};
```

Exact signatures (already implemented in `crates/compiler/src/llvm_backend/tests.rs`):
```rust
pub(super) struct DiffCase {
    pub name: &'static str,
    pub code: Vec<u8>,               // x86-32 machine code bytes ending in 0xC3 (`ret`)
    pub regs: [u32; 16],             // default: ESP(4)=0x1000, FP_TOP(9)=0, FP_STATUS(10)=0, TEB_BASE(15)=0x2000
    pub fp_control: u32,             // default: 0x027F (round-to-nearest)
    pub fp_regs: [f64; 8],           // physical slots 0..7 (ST(k) = fp_regs[(FP_TOP + k) & 7])
    pub mem_writes: Vec<(u32, Vec<u8>)>, // initial guest RAM writes (64 KiB RAM: 0x0000..0xFFFF)
    pub check_mem: Vec<(u32, u32)>,  // (addr, len) slices to read back in CaseResult::mem
}
impl DiffCase {
    pub fn new(name: &'static str, code: Vec<u8>) -> Self;
}

pub(super) struct CaseResult {
    pub trapped: bool,
    pub trap_code: u32,
    pub regs: [u32; 16],             // regs[9]=FP_TOP, regs[10]=FP_STATUS
    pub fp_control: u32,
    pub fp_regs: [f64; 8],
    pub mem: Vec<Vec<u8>>,
}

pub(super) fn run_llvm_diff_cases(
    suite_name: &str,
    cases: &[DiffCase],
    checked_memory: bool,
) -> Option<Vec<CaseResult>>;
```

**Helper convention:** Write a tiny local helper `fn st(res: &CaseResult, k: usize) -> f64 { res.fp_regs[((res.regs[9] as usize) + k) & 7] }` to inspect `ST(k)` cleanly!

---

## 3. Exact Test Suites & Edge Cases You MUST Cover

### Test 1: `diff_x87_mem_arith_loads_stores_and_int_conversions`
- **`D8` (m32 float) & `DC` (m64 float)** all 8 `/0..=/7` ops: `fadd`, `fmul`, `fcom`, `fcomp`, `fsub`, `fsubr`, `fdiv`, `fdivr`!
  - Explicitly verify `fsub` (`ST(0) - mem`) vs `fsubr` (`mem - ST(0)`) and `fdiv` (`ST(0) / mem`) vs `fdivr` (`mem / ST(0)`).
- **`DA` (m32 int) & `DE` (m16 int)** `fiadd`, `fimul`, `ficom`, `ficomp`, `fisub`, `fisubr`, `fidiv`, `fidivr` with signed negative integers (`-7`, `-1000`).
- **`D9` / `DD` / `DB` / `DF` loads & stores**:
  - `fld m32`/`fst m32`/`fstp m32`, `fld m64`/`fst m64`/`fstp m64`.
  - `fild m16` (`DF /0`), `fild m32` (`DB /0`), `fild m64` (`DF /5`) with negative values (e.g. `-1234567890123_i64`).
  - `fist m16`/`fistp m16` (`DF /2`, `DF /3`), `fist m32`/`fistp m32` (`DB /2`, `DB /3`), `fistp m64` (`DF /7`).
  - **Integer overflow / indefinite saturation:**
    - `fistp m16` on `40000.0` -> writes `i16::MIN` (`0x8000`) AND sets `FP_STATUS` IE bit 0 (`(regs[10] & 1) == 1`)!
    - `fistp m32` on `3e9` and `f64::NAN` -> writes `i32::MIN` (`0x8000_0000`) AND sets bit 0!
    - `fistp m64` on `1e20` -> writes `i64::MIN` (`0x8000_0000_0000_0000`) AND sets bit 0!
- **All 4 x87 rounding modes (`fp_control & 0x0C00`)** tested on BOTH `frndint` (`D9 FC`) AND `fistp m32` (`DB 1A`) for `2.5`, `-2.5`, `2.3`, `-2.3`:
  - `0x0000` (nearest-even): `2.5 -> 2.0`, `-2.5 -> -2.0`, `2.3 -> 2.0`
  - `0x0400` (floor / `-Inf`): `2.3 -> 2.0`, `-2.3 -> -3.0`
  - `0x0800` (ceil / `+Inf`): `2.3 -> 3.0`, `-2.3 -> -2.0`
  - `0x0C00` (trunc / toward 0): `2.9 -> 2.0`, `-2.9 -> -2.0`

### Test 2: `diff_x87_reg_arith_reversed_dc_de_and_stack_ops`
- **CRITICAL REVERSED `DC`/`DE` SUB/DIV ENCODING CHECK:**
  - Start with `ST(0) = 10.0, ST(1) = 3.0`:
    - `D8 E1` (`fsub st(0), st(1)`) -> `ST(0) = 7.0`
    - `D8 E9` (`fsubr st(0), st(1)`) -> `ST(0) = -7.0`
    - `D8 F1` (`fdiv st(0), st(1)`) -> `ST(0) = 10.0 / 3.0`
    - `D8 F9` (`fdivr st(0), st(1)`) -> `ST(0) = 3.0 / 10.0`
    - `DC E1` (`fsubr st(1), st(0)`) -> `ST(1) = ST(0) - ST(1) = 7.0`!
    - `DC E9` (`fsub st(1), st(0)`) -> `ST(1) = ST(1) - ST(0) = -7.0`!
    - `DC F1` (`fdivr st(1), st(0)`) -> `ST(1) = ST(0) / ST(1) = 10.0 / 3.0`!
    - `DC F9` (`fdiv st(1), st(0)`) -> `ST(1) = ST(1) / ST(0) = 3.0 / 10.0`!
    - `DE E1` (`fsubrp st(1), st(0)`) -> pops, new `ST(0) = 7.0`!
    - `DE E9` (`fsubp st(1), st(0)`) -> pops, new `ST(0) = -7.0`!
    - `DE F1` (`fdivrp st(1), st(0)`) -> pops, new `ST(0) = 10.0 / 3.0`!
    - `DE F9` (`fdivp st(1), st(0)`) -> pops, new `ST(0) = 3.0 / 10.0`!
    - `DE C1` (`faddp`), `DE C9` (`fmulp`), `DC C1` (`fadd`), `DC C9` (`fmul`).
- Stack manipulation: `fld st(1)` (`D9 C1`), `fxch st(2)` (`D9 CA`), `fst st(1)` (`DD D1`), `fstp st(0)` (`DD D8`), `fstp st(1)` (`DD D9`), `fdecstp` (`D9 F6`), `fincstp` (`D9 F7`), `fnop` (`D9 D0`), `ffree st(0)` (`DD C0`).
- Constants & unary ops: `fld1` (`D9 E8`), `fldl2t` (`D9 E9`), `fldl2e` (`D9 EA`), `fldpi` (`D9 EB`), `fldlg2` (`D9 EC`), `fldln2` (`D9 ED`), `fldz` (`D9 EE`), `fchs` (`D9 E0`), `fabs` (`D9 E1`), `fsqrt` (`D9 FA`). Verify each constant within `1e-15`!

### Test 3: `diff_x87_comparisons_ftst_fxam_and_status_control`
- `fcom`/`fcomp`/`fcompp` (`DE D9`), `fucom`/`fucomp`/`fucompp` (`DA E9`), `ftst` (`D9 E4`):
  - Test `<` (`0x0100`), `==` (`0x4000`), `>` (`0x0000`), and `NaN` unordered (`0x4500`).
  - Test `fnstsw ax` (`DF E0`) + `sahf` (`9E`) branching (`ja`/`jb`/`je`/`jp`) AND `fnstsw [edx]` (`DD 3A`)!
- `fxam` (`D9 E5`):
  - `+0.0` -> `0x4000` (C3=1, C1=0)
  - `-0.0` -> `0x4200` (C3=1, C1=1)
  - `+42.0` -> `0x0400` (C2=1, C1=0)
  - `-42.0` -> `0x0600` (C2=1, C1=1)
  - `+Inf` -> `0x0500` (C2=1, C0=1, C1=0)
  - `-Inf` -> `0x0700` (C2=1, C0=1, C1=1)
  - `+NaN` -> `0x0100` (C0=1, C1=0)
- `fldcw` (`D9 2A`) / `fnstcw` (`D9 3A`), `fnclex` (`DB E2` clears low byte + bit 15, preserves C0..C3), `fninit` (`DB E3` resets `FP_TOP=0, FP_STATUS=0, fp_control=0x027F`).

### Test 4: `diff_x87_transcendentals_fscale_fprem_m80_env_save`
- All 8 libm transcendentals (with exact tolerance `< 1e-12` and exact `FP_TOP` check!):
  - `fpatan` (`D9 F3`): `st0=1.0, st1=2.0` -> `top=1`, `ST(0) ≈ atan2(2.0, 1.0)`
  - `fptan` (`D9 F2`): `st0=0.5` -> `top=7`, `ST(0) == 1.0`, `ST(1) ≈ tan(0.5)`
  - `fyl2x` (`D9 F1`): `st0=8.0, st1=2.0` -> `top=1`, `ST(0) ≈ 6.0`
  - `f2xm1` (`D9 F0`): `st0=0.5` -> `top=0`, `ST(0) ≈ expm1(0.5 * ln(2))`
  - `fyl2xp1` (`D9 F9`): `st0=0.5, st1=3.0` -> `top=1`, `ST(0) ≈ 3.0 * log2(1.5)`
  - `fsin` (`D9 FE`): `st0=0.7` -> `top=0`, `ST(0) ≈ sin(0.7)`
  - `fcos` (`D9 FF`): `st0=0.7` -> `top=0`, `ST(0) ≈ cos(0.7)`
  - `fsincos` (`D9 FB`): `st0=0.7` -> `top=7`, `ST(0) ≈ cos(0.7)`, `ST(1) ≈ sin(0.7)`
- `fscale` (`D9 FD`):
  - `1.5 * 2^3.0 == 12.0`
  - `12.0 * 2^-2.9 == 3.0` (truncates `ST(1)` toward zero!)
  - `1.5` with `ST(1) = NaN` -> `NaN`
  - `1.5` with `ST(1) = 2000.0` -> `+Inf`; `-1.5` with `ST(1) = -2000.0` -> `-0.0`
- `fprem` (`D9 F8`) & `fprem1` (`D9 F5`):
  - `10.75` mod `3.25`: `fprem` -> `10.75 - 3*3.25 = 1.0` (`FP_STATUS == 0`); `fprem1` on `10.75, 3.25`: `ratio = 3.3077`, `rint = 3`, `1.0`; also test `5.5, 2.0`: `fprem` -> `1.5` vs `fprem1` -> `-0.5`!
- **`m80` 80-bit extended float (`DB 29` `fld tbyte [ecx]`, `DB 3A` `fstp tbyte [edx]`):**
  - Exact 10-byte encoding of `-42.25`: `[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA9, 0x04, 0xC0]` — verify roundtrip `fld` loads `-42.25` exactly and `fstp` writes the exact 10 bytes back!
  - Also test `+0.0`, `+Inf`, `-Inf`, subnormal `1e-310` roundtrip.
- **`fnstenv` / `fldenv`** (`D9 32; DB E3; D9 22` -> `fnstenv [edx]; fninit; fldenv [edx]`):
  - Preset `fp_control=0x1B3F, FP_TOP=2, FP_STATUS=0x0500`, verify `fldenv` restores exact `fp_control=0x1B3F, FP_TOP=2, FP_STATUS=0x0500`!
- **`fnsave` / `frstor`** (`DD 32; DD 22` -> `fnsave [edx]; ...; frstor [edx]`):
  - Verify `fnsave` writes 108 bytes and resets `FP_TOP=0, FP_STATUS=0, fp_control=0x027F`, and `frstor` restores `fp_control`, `FP_TOP`, `FP_STATUS`, and all 8 `ST(0..7)` values bit-exact!

---

## 4. Hard Quality Gates (Zero Tolerance)

- **Double-check every single x87 opcode byte encoding** (especially ModRM memory encodings: `[edx]` = `mod=00, rm=2`; `[ecx]` = `mod=00, rm=1`; `[ebx]` = `mod=00, rm=3`; so `fnstenv [edx]` = `D9 32` (`reg=6, rm=2`), `fldenv [edx]` = `D9 22` (`reg=4, rm=2`), `fnsave [edx]` = `DD 32` (`reg=6, rm=2`), `frstor [edx]` = `DD 22` (`reg=4, rm=2`), `fld tbyte [ecx]` = `DB 29` (`reg=5, rm=1`), `fstp tbyte [edx]` = `DB 3A` (`reg=7, rm=2`), `fistp dword [edx]` = `DB 1A` (`reg=3, rm=2`)!).
- **Every `#[test]` starts with `let Some(res) = run_llvm_diff_cases(...) else { return; };`** so offline Windows runs skip gracefully.
- **Zero Clippy Warnings:** Must compile cleanly under `cargo clippy --workspace --all-targets -- -D warnings`.

---

## 5. Required Report Format (`docs/briefs/reports/m2_batch5_diff_tests_x87_report.md`)

After the Rust code block, output a ` ```markdown ... ``` ` block formatted for `docs/briefs/reports/m2_batch5_diff_tests_x87_report.md` containing:
1. **Test Matrix & Counts:** Each `#[test]` function name, total `DiffCase` count, and every x87 opcode family/rounding mode/helper covered.
2. **Design Decisions:** Tolerances chosen (`exact` vs `1e-12` vs `1e-15`), `m80` test bit patterns, and stack-wrap (`FP_TOP`) assertions.
3. **Findings & Edge-Case Verification Data:** Hand-computed expected values & opcode byte derivations for reversed `0xDC`/`0xDE` sub/div, `fist` saturation + IE bit 0, `fxam` C0–C3 bit masks, `fscale` overflow/underflow/NaN, `fprem` vs `fprem1`, and 108-byte `fnsave`/`frstor` slot order.
4. **Known Risks / Review Focus:** Any platform/libm rounding subtleties on ARM64 Linux (`glibc 2.36`) the Lead Agent should watch for on `sims-arm64`.
