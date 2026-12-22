# DeepSeek Task Brief — M2 Batch 4: Core x86-32 ISA Differential Test Suite (`diff_tests_core.rs`)

> **Parallel Execution Ready:** This brief is 100% self-contained and has zero dependencies on Batches 1–3, 5.
> **Target Drop-In File:** `crates/compiler/src/llvm_backend/diff_tests_core.rs`

---

## 1. Your Deliverables (2 Outputs Required)

Produce **two clearly separated outputs**:

1. **Drop-in Rust Test Module (`crates/compiler/src/llvm_backend/diff_tests_core.rs`):**
   Complete, drop-in Rust test module (wired into `mod.rs` as `#[cfg(test)] mod diff_tests_core;`) testing **every single x86-32 ALU, Data, Shift, Rotate, Bit, Conditional, String (`REP`/`REPE`/`REPNE`), `CPUID`, and `RDTSC` instruction** end-to-end through LLVM 16 IR emission, `llvm-as-16`, `opt-16 -passes=verify`, `ninja` (`clang-16` + `ld.lld-16` + `-flto=thin`), and `dlopen` execution, inside a single ` ```rust ... ``` ` code block.

2. **Brief Report Markdown (`docs/briefs/reports/m2_batch4_diff_tests_core_report.md`):**
   A concise, structured Markdown report inside a single ` ```markdown ... ``` ` code block (see §5 for required sections: decisions, findings, test vector counts, edge cases covered, and verification notes).

---

## 2. Exact Shared Test Harness Already Built in `tests.rs`

Import these directly — do **NOT** redefine them or shell out to `clang` yourself:

```rust
use super::abi;
use super::tests::{run_llvm_diff_cases, CaseResult, DiffCase};
```

Exact signatures (already implemented in `crates/compiler/src/llvm_backend/tests.rs`):
```rust
pub(super) struct DiffCase {
    pub name: &'static str,
    pub code: Vec<u8>,               // x86-32 machine code bytes (must end with 0xC3 `ret` or trap!)
    pub regs: [u32; 16],             // default: ESP(4)=0x1000, TEB_BASE(15)=0x2000, others 0
    pub fp_control: u32,             // default: 0x027F
    pub fp_regs: [f64; 8],           // default: [0.0; 8]
    pub mem_writes: Vec<(u32, Vec<u8>)>, // initial guest RAM writes (64 KiB RAM: 0x0000..0xFFFF)
    pub check_mem: Vec<(u32, u32)>,  // (addr, len) slices to read back in CaseResult::mem
}
impl DiffCase {
    pub fn new(name: &'static str, code: Vec<u8>) -> Self;
}

pub(super) struct CaseResult {
    pub trapped: bool,               // cpu.abort_flag != 0
    pub trap_code: u32,              // abi::TRAP_DIV_ERROR(4), abi::TRAP_MEM_OOB(7), etc.
    pub regs: [u32; 16],             // EAX=0,ECX=1,EDX=2,EBX=3,ESP=4,EBP=5,ESI=6,EDI=7,FLAGS=8
    pub fp_control: u32,
    pub fp_regs: [f64; 8],
    pub mem: Vec<Vec<u8>>,           // matches check_mem order
}

/// Returns None on hosts without clang-16/ninja/llvm-as-16 (skip gracefully with `let Some(res) = ... else { return; };`).
/// Compiles ALL cases in `cases` into ONE 2-shard ThinLTO libsims_guest.so and runs them all!
/// Built-in mock CPU_HELPER:
/// - helper 9 (RDTSC): sets EAX = 0x12345678, EDX = 0x9abcdef0
/// - helper 10 (CPUID): leaf 0 -> EAX=1, EBX="Auth", EDX="enti", ECX="cAMD"; leaf 1 -> EAX=0x633, EDX=0x11, EBX=ECX=0; other -> all 0
pub(super) fn run_llvm_diff_cases(
    suite_name: &str,
    cases: &[DiffCase],
    checked_memory: bool,
) -> Option<Vec<CaseResult>>;
```

**IMPORTANT NOTES ON `run_llvm_diff_cases`:**
- Guest RAM size is **`0x10000` (64 KiB)**: valid addresses `0x0000..=0xFFFF`; address `0x10000` is OOB when `checked_memory = true`.
- Initial `ESP = 0x1000` (`[0x1000..0x1004]` is zeroed return address); after normal `ret` (`0xC3`), `ESP == 0x1004`.
- `EFLAGS` bit masks (`abi::EFLAG_*`): `CF=0x001`, `RESERVED1=0x002`, `PF=0x004`, `AF=0x010`, `ZF=0x040`, `SF=0x080`, `DF=0x400`, `OF=0x800`. Standard arithmetic mask = `0x08D5` (`OF|SF|ZF|AF|PF|CF`).
- Group related cases into **4–5 `#[test]` functions** so each `run_llvm_diff_cases` builds one fast shared library containing 15–50 cases!

---

## 3. Exact Test Suites & Edge Cases You MUST Cover (With Exact Expected Assertions!)

Every single assertion MUST be hand-verified mathematically for 100% x86-32 accuracy!

### Test 1: `diff_alu_data_movsx_movzx_xchg_adc_sbb_neg_not_cwde_cdq_bswap`
- `movsx` & `movzx`: `r32,r8`, `r32,m8`, `r32,r16`, `r32,m16`, `r16,r8`, `r16,m8` (negative `0x80`/`0x8000` sign-extending to `0xFFFFFF80`/`0xFFFF8000`, positive `0x7F`, zero-extending preserving high bits for `r16` dest!).
- `xchg`: `eax, ecx` (`0x91`), `ax, cx` (`66 87 C8`), `ah, al` (`86 E0`), `[ebx], ecx` (`87 0B` with `check_mem`).
- `adc` & `sbb`:
  - 32-bit, 16-bit, 8-bit carry chains (`CF=0` and `CF=1`).
  - **Edge case:** `adc eax, -1` when `CF=1` (`0 + 0xFFFFFFFF + 1 -> res=0, CF=1, OF=0, ZF=1, SF=0, PF=1, AF=1`) and `adc al, 0xFF` with `CF=1`!
  - **Edge case:** `sbb eax, -1` when `CF=1` (`0 - 0xFFFFFFFF - 1 -> res=0, CF=1, OF=0, ZF=1, SF=0, PF=1, AF=1`) and `sbb eax, eax` with `CF=1` (`res=0xFFFFFFFF, CF=1, OF=0, SF=1, ZF=0`)!
- `neg`: `0` (`CF=0, ZF=1, OF=0`), `0x8000_0000` (`res=0x8000_0000, CF=1, OF=1, SF=1`), `5` (`res=-5, CF=1, OF=0, SF=1`), and 8-bit `neg al` (`0x80 -> 0x80, CF=1, OF=1`).
- `not`: 32/16/8-bit verifying **flags completely untouched** (preset `FLAGS = 0x08D5`, verify still `0x08D5` after `not`!).
- `cwde` (`0x98`: `0x1234_8001 -> 0xFFFF_8001`, `0x1234_7FFF -> 0x0000_7FFF`), `cdq` (`0x99`: `0x8000_0000 -> EDX=0xFFFF_FFFF`, `0x7FFF_FFFF -> EDX=0`), `bswap` (`0x0F 0xC8`: `0x1234_5678 -> 0x7856_3412`).

### Test 2: `diff_xadd_cmpxchg_xlat_pushad_popad_pushf_popf`
- `xadd`: 32-bit (`0x8000_0005 + 0x8000_0003` -> `OF=1, CF=1`), mem `[ebx], edx`, 16-bit `xadd ax, cx` (`0x7FFF + 1 -> OF=1, SF=1`), 8-bit `xadd dl, dh` (`0x0F + 0x0F -> 0x1E, AF=1`).
- `cmpxchg`: equal & unequal across 32-bit (`0F B1 D1`), 16-bit (`66 0F B1 D1`), 8-bit (`0F B0 D1`), and mem `[ebx], edx` (`0F B1 13`), checking `ZF`, dest, and `EAX`/`AX`/`AL`!
- `xlat`:
  - 16-bit address-size wrap (`67 D7`: `EBX=0x0002_3300, AL=5` -> reads `[0x3305]`, NOT `0x23305`!).
  - 32-bit `xlatb` (`D7`: `EBX=0x3300, AL=0x20` -> reads `[0x3320]`).
  - `fs:xlat` (`64 D7`: `TEB=0x2000, EBX=0x10, AL=2` -> reads `[0x2012]`).
- `pushad` / `popad`: overwrite saved ESP slot `[esp+12]` with `0xDEADBEEF` between `pushad` and `popad`; verify all 7 other GPRs restored, `ESP` unaffected (`0x1004` after `ret`), and saved 32 bytes at `0x0FE0..0x1000` match!
- `pushf` / `popf`: initial `FLAGS = 0x0024_0401`, execute `pushfd; push word 0x08d5; popfw; lahf; mov ah, 0x45; sahf; pushfd; pop edx; popfd; ret`; verify `popfw` preserved upper 16 bits `0x0024_0000` (seen in `EDX`!), `SAHF` updated `ZF|PF|CF`, and final `popfd` restored `0x0024_0401`!

### Test 3: `diff_mul_imul_div_idiv_and_de_traps`
- 1-op `mul` / `imul`:
  - `mul bl` (`F6 E3`): no-ovf (`0x10*5=0x50, CF=OF=0`) & ovf (`0x20*0x10=0x200, CF=OF=1`), verifying **`EDX` and upper 16 bits of `EAX` completely untouched!**
  - `imul bl` (`F6 EB`): `-10 * -5 = 50 (CF=OF=0)` & `-128 * -128 = 16384 = 0x4000 (CF=OF=1)`, `EDX` untouched!
  - `mul bx` / `imul bx` (`66 F7 E3` / `66 F7 EB`): verify `AX`, `DX`, upper 16 bits preserved, `CF=OF`.
  - `mul dword [ebx]` (`F7 23`): `0x8000_0001 * 4 -> EDX=2, EAX=4, CF=OF=1`.
  - `imul ecx` (`F7 E9`): fit (`-10 * 5 -> EAX=-50, EDX=-1, CF=OF=0`) and overflow (`-256 * 0x01000000 -> CF=OF=1`).
- 2-op & 3-op `imul`: `imul ax, cx`, `imul dx, cx, 7`, `imul esi, ecx`, `imul edi, esi, 2000` (overflow `CF=OF=1`).
- `div` / `idiv` normal + `#DE` traps (`trap_code == abi::TRAP_DIV_ERROR`):
  - `div cl` (`103 / 10 -> AL=10, AH=3`, `EDX` untouched), `idiv cl` (`-100 / 7 -> AL=-14 (0xF2), AH=-2 (0xFE)`), `div cl` ovf (`512 / 1 -> #DE`, `EAX` untouched!).
  - `div cx` (`0x10005 / 3 -> AX=0x5557, DX=0`), `idiv cx` (`-100 / -7 -> AX=14, DX=-2`), `idiv cx` `INT32_MIN / -1 -> #DE` (`EAX` untouched!).
  - `div ecx` (`0x1_8000_0005 / 3 -> EAX=0x8000_0001, EDX=2`), `idiv ecx` (`100 / -7 -> EAX=-14, EDX=2`), `idiv ecx` high-bit EAX (`0x0000_0001_8000_0000 / -4 -> EAX=0xA000_0000, EDX=0`), `div ecx` by `0 -> #DE`, `div ecx` overflow (`0x1_0000_0000 / 1 -> #DE`), `idiv ecx` `INT64_MIN / -1 -> #DE`!

### Test 4: `diff_shifts_rotates_shld_shrd_bt_bsf_bsr_setcc_jcxz`
- `shr` & `sar`: 8/16/32-bit across counts `0, 1, 7, 8, 15, 31, 32` — explicitly verify `cnt=0` and `cnt=32` preserve `CF`/`OF`/`ZF`/`SF`/`PF`! Verify `sar al, 1` (`0x81 -> 0xC0, CF=1, OF=0, SF=1`), `shr al, 1` (`0x81 -> 0x40, CF=1, OF=1, SF=0`), `sar eax, 31` (`0x8000_0000 -> 0xFFFF_FFFF, CF=0`).
- `rol`, `ror`, `rcl`, `rcr`: 8/16/32-bit across counts `0, 1, 7, 9, 31, 32` and `CF ∈ {0, 1}` — verify exact result, `CF`, `OF` (for `cnt==1`), and **preservation of `ZF`/`SF`/`PF`/`DF`**!
- `shld` & `shrd`: `cl` counts `0, 1, 15, 31, 32` + immediate forms (`0F A4 D0 0C`, `0F AC C2 07`).
- `bt`, `bts`, `btr`, `btc`: reg+imm, reg+reg, and **mem+reg dword walk** (`[ebx]` with `ecx=37` -> `[ebx+4]` bit 5, `edx=33` -> `[ebx+4]` bit 1, `esi=65` -> `[ebx+8]` bit 1; plus negative signed bit offset `ecx=-3` -> `[ebx-4]` bit 29!). Verify only `CF` changes!
- `bsf` & `bsr`: nonzero 32-bit & 16-bit (`0x0400_1080` -> `bsf=7, bsr=26, ZF=0`) AND zero source (`ZF=1`, destination sentinel `0xCAFE_BABE`/`0xFEED_FACE` MUST remain unchanged!).
- `setcc`: verify `sete`/`setne`/`setl`/`setge`/`setb`/`setae` on both `r8` and `m8`.
- `jcxz` (`E3 rel8`): test both `ECX == 0` (taken) and `ECX == 1` (not taken).

### Test 5: `diff_strings_rep_oob_cpuid_rdtsc` (`checked_memory: true`)
- Single non-REP `movsb`/`movsw`/`movsd`/`stosb`/`stosw`/`lodsb`/`lodsd` with both `cld` (`DF=0`) and `std` (`DF=1`).
- `REP` with `ECX == 0` (`rep movsb`, `rep stosb`, `rep lodsb`, `repe scasb`, `repne cmpsb`) -> zero changes to `ESI`/`EDI`/`FLAGS`/memory!
- Bulk `rep movsw` (`DF=0`), `rep stosd` (`DF=1`), `rep lodsd` (`DF=1`).
- `repe scasb` (early exit on mismatch, check remaining `ECX`, `EDI`, `ZF=0`) & `repne cmpsb` (early exit on match, check `ECX`, `ESI`, `EDI`, `ZF=1`).
- **Mid-REP OOB fault** (`checked_memory = true`): `cld; rep movsd; ret` with `ECX=3, ESI=0xFFFC, EDI=0x4200` -> iteration 0 copies `mem[0xFFFC..0x10000]` to `mem[0x4200..0x4204]` and updates `ESI=0x10000, EDI=0x4204, ECX=2`, then iteration 1 traps with `trapped == true && trap_code == abi::TRAP_MEM_OOB`!
- `cpuid` (`0F A2`): leaves `0`, `1`, `99` — verify exact `AuthenticAMD`, `0x633`, `(1<<0)|(1<<4)`, and zeros.
- `rdtsc` (`0F 31`): verify mock `EAX == 0x1234_5678 && EDX == 0x9ABC_DEF0`.

---

## 4. Hard Quality Gates (Zero Tolerance)

- **Double-check every single x86 opcode byte encoding** (especially ModRM `reg`/`rm` direction: remember `0x87 0xCA` is `xchg edx, ecx`, `0x0F 0xB1 0xD1` is `cmpxchg ecx, edx`, `0x0F 0xC1 0xC8` is `xadd eax, ecx`, `0xD2 C0/C8/D0/D8` is `rol/ror/rcl/rcr al, cl`!).
- **Every `#[test]` starts with `let Some(res) = run_llvm_diff_cases(...) else { return; };`** so offline Windows runs skip gracefully while `sims-arm64` executes every single case.
- **Zero Clippy Warnings:** Must compile cleanly under `cargo clippy --workspace --all-targets -- -D warnings`.

---

## 5. Required Report Format (`docs/briefs/reports/m2_batch4_diff_tests_core_report.md`)

After the Rust code block, output a ` ```markdown ... ``` ` block formatted for `docs/briefs/reports/m2_batch4_diff_tests_core_report.md` containing:
1. **Test Matrix & Counts:** Each `#[test]` function name, total `DiffCase` count, and every mnemonic/width/flag mask covered.
2. **Design Decisions:** How multi-instruction sequences, flag masks, memory layouts (`0x0000..0xFFFF`), and trap assertions were structured.
3. **Findings & Edge-Case Verification Data:** Hand-computed expected values & opcode byte derivations for tricky cases (e.g., `adc`/`sbb` `-1 + CF=1`, `idiv` high-bit `EAX` & `#DE`, `popfw` upper bits, `bt` mem+reg positive/negative bit offsets, `rcl`/`rcr` mod `9/17/33`, mid-REP OOB at `0xFFFC`).
4. **Known Risks / Review Focus:** Any undefined x86 flag bits intentionally masked out and anything the Lead Agent should inspect if a case fails on `sims-arm64`.
