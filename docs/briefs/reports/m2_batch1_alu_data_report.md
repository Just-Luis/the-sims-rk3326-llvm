# M2 Batch 1 Report — x86-32 ALU & Data Movement Lowerer (`lower_alu.rs`)

**File delivered:** `crates/compiler/src/llvm_backend/lower_alu.rs` (single public entry point
`pub fn lower_alu_data_insn(b: &mut FnBuilder, insn: &Insn) -> bool`), plus the one-line module
declaration `pub mod lower_alu;` in `crates/compiler/src/llvm_backend/mod.rs`.

---

## 1. Coverage Summary (21 / 21 mnemonics)

| # | Mnemonic | Widths handled | Operand forms | EFLAGS after | `#DE`/trap path |
|---|---|---|---|---|---|
| 1 | `MOVSX` | dst 16/32 ← src 8/16 | `r←r`, `r←m` | untouched | – |
| 2 | `MOVZX` | dst 16/32 ← src 8/16 | `r←r`, `r←m` | untouched | – |
| 3 | `XCHG` | 8/16/32 | `r,r` / `r,m` / `m,r` | untouched | – |
| 4 | `BSWAP` | 32 (16-bit decoded form writes `0`) | `r` | untouched | – |
| 5 | `ADC` | 8/16/32 | `r/m ← r/m/imm` | **all** (CF,OF,SF,ZF,AF,PF) | – |
| 6 | `SBB` | 8/16/32 | `r/m ← r/m/imm` | **all** | – |
| 7 | `NEG` | 8/16/32 | `r/m` | **all** (CF=`orig!=0`, OF at INT_MIN) | – |
| 8 | `NOT` | 8/16/32 | `r/m` | **none** | – |
| 9 | `MUL` (1-op) | 8/16/32 | `r/m` | CF, OF only | – |
| 10 | `IMUL` (1-op) | 8/16/32 | `r/m` | CF, OF only | – |
| 11 | `IMUL` (2-op / 3-op) | 16/32 | `r←r/m`, `r←r/m,imm` | CF, OF (+ ZF/SF/PF when 32-bit) | – |
| 12 | `DIV` | 8/16/32 | `r/m` | untouched (architecturally undefined) | `TRAP_DIV_ERROR` (4) |
| 13 | `IDIV` | 8/16/32 | `r/m` | untouched | `TRAP_DIV_ERROR` (4) |
| 14 | `CWDE` | implicit | – | untouched | – |
| 15 | `CDQ` | implicit | – | untouched | – |
| 16 | `XADD` | 8/16/32 | `r/m, r` | **all** (identical to `ADD`) | – |
| 17 | `CMPXCHG` | 8/16/32 | `r/m, r` | **all** (identical to `CMP`) | – |
| 18 | `XLAT` | 32-bit + 16-bit address size, `fs:` | implicit `AL ← [BX+AL]` | untouched | – |
| 19 | `PUSHAD` | implicit (8 × 32-bit) | – | untouched | – |
| 20 | `POPAD` | implicit (8 × 32-bit) | – | untouched | – |
| 21 | `PUSHF` / `POPF` | 32-bit (`pushfd`) + 16-bit (`pushfw`/`popfw`) | – | PUSHF: read-only; POPF: restores all | – |

Everything else (`Mov`, `Lea`, `Push`, `Pop`, `Leave`, `Add`, `Sub`, `Cmp`, `Inc`, `Dec`, `And`,
`Or`, `Xor`, `Test`, `Sahf`, `Lahf`, `Clc`, `Stc`, `Cmc`, `Cld`, `Std`, and all Batches 2–5
mnemonics) falls through to `_ => return false`.

---

## 2. Design Decisions

1. **`ADC` / `SBB`: two-step overflow intrinsics, branch-free exact flags.**
   - `ADC`: `(t1,c1)=uadd.with.overflow(lhs,rhs)` → `(res,c2)=uadd.with.overflow(t1,cin_ty)`,
     `CF = c1|c2`. `SBB`: same with `usub`/`b1|b2`. This is the *only* formulation that keeps
     `CF` correct when `rhs == -1` and `cin == 1` (the naive `lhs + (rhs+cin)` loses the carry-out).
   - `OF` uses the sign formulas `msb((lhs^res)&(rhs^res))` (ADC) and
     `msb((lhs^rhs)&(lhs^res))` (SBB) — exact for both `cin` values, and cheaper than a third
     widening (`i64`) datapath. `AF` reuses `flags::store_af` (`bit4(lhs^rhs^res)`), which is
     provably `cin`-independent.
   - `cin` is loaded from `%fl.cf` **before** any flag store.
2. **`NEG` = `flags::emit_sub(size, "0", orig)`** — the single formulation that yields
   `CF=(orig!=0)`, `OF=(orig==INT_MIN)`, `AF=(orig&0xF)!=0`, plus `ZF/SF/PF` for free.
3. **`NOT` emits a bare `xor … , -1`** and touches no flag slot (not even lazily).
4. **`DIV`/`IDIV`: staged trap CFG with two dominator-safe blocks.**
   `div_open()` emits `br i1 <divisor==0>, %trap, %chk`; the quotient/range check lives in `%chk`
   and emits `br i1 <oob>, %trap, %ok`; `div_close()` emits the shared `%trap` (`emit_trap`),
   then `%ok` — so `b.terminated` is `false` on return and the caller keeps appending to `%ok`.
   `EAX`/`EDX` are only written inside `%ok`, so a trapped instruction leaves the accumulator and
   `%reg.*` untouched (required by `div8_ovf`/`idiv16_ovf`/`div32_ovf_trap` oracles). The divisor
   is read once, before the branch.
   - 8-bit: i32 (`udiv/sdiv`), quotient range `>255` / `[-128,127]`, remainder recombined as
     `AX = (r<<8)|q` via `write_reg(EAX,2)` → `EDX` and `EAX[31:16]` preserved.
   - 16-bit: dividend assembled as `(DX<<16)|AX`, **always widened to i64** (zero-extended for
     `DIV`, sign-extended after the i32 assembly for `IDIV`) so `INT32_MIN/-1` is never UB.
   - 32-bit: dividend `(EDX<<32)|EAX` in i64; `IDIV` additionally pre-checks
     `num == i64::MIN && dv == -1` **before** `sdiv`/`srem` (LLVM UB → SIGFPE otherwise), then
     range-checks the quotient against i32.
5. **Single-EA caching for `XCHG`/`XADD`/`CMPXCHG`** (`ea_of` + `read_cached`/`write_cached`):
   the effective address (including `fs:` bias) is computed **once** into an SSA value and reused
   for the load and the store, so `xchg [ebx], ebx`, `xadd [ebx], ebx`, `cmpxchg [ebx], ebx`
   cannot consume a clobbered address. Both operand values are read *before* either write.
6. **`XADD` write order** is `src ← old dst`, then `dst ← sum`, which makes `xadd eax, eax`
   end with `eax == sum` and `xadd dl, dh` end with both bytes correct.
7. **`CMPXCHG` uses an explicit 3-block diamond** (`eq` / `ne` / `done`) rather than a `select`:
   the two outcomes write different destinations. Full `CMP` flags are emitted *before* the branch.
8. **`PUSHF`/`POPF`:** `flags::pack_eflags` → `push16(trunc …)` or `push32`. `POPFW` reads 16 bits,
   `zext`s to i32 and merges with `pack_eflags() & 0xFFFF0000`, so EFLAGS[31:16] (e.g. the
   `0x0024_0000` bit used by the existing `pushf_popf` oracle) survive a `popfw`.
9. **`PUSHAD` captures `ESP` first**; `POPAD` pops `EDI,ESI,EBP`, *discards* the saved-ESP slot
   (still advancing `ESP`), then `EBX,EDX,ECX,EAX`.
10. **`XLAT`:** `AL` zero-extended to i32; 32-bit form `EBX+AL`, 16-bit form
    `((EBX&0xFFFF)+AL)&0xFFFF` (equivalent to `(EBX+AL)&0xFFFF`); `fs:` adds `cpu->regs[TEB_BASE]`
    *after* the address-size wrap, then a single byte load into `AL` (upper 24 bits preserved).
11. **`BSWAP r16`** writes a deterministic `0` (Intel: undefined) instead of `bswap.i32` on a
    partially-updated register.
12. **`i64` type name:** `ir::int_ty` only knows `1|2|4`, so widened products/dividends use the
    literal `"i64"` in the format strings (documented, no new API invented).

---

## 3. Findings & Edge Cases

- **`ADC` `rhs == 0xFF/0xFFFF/0xFFFFFFFF`, `cin == 1`** — the exact trap the brief warns about;
  handled by the two-step `uadd` chain (the intermediate `t1` is allowed to wrap, the second
  overflow flag captures the lost carry).
- **`ADC`/`SBB` `AF` is `cin`-independent**: `bit4(lhs^rhs^res)` equals the carry out of bit 3 for
  every incoming carry, so `store_af` needs no special case.
- **`SBB` OF is *not* `msb((lhs^rhs)&(rhs^res))`** (the `ADD` formula rotated); it is
  `msb((lhs^rhs)&(lhs^res))`. Verified exhaustively (§4.3).
- **LLVM UB hazards eliminated:** only two places can produce divisor-minimum UB
  (`IDIV16` `INT32_MIN/-1`, `IDIV32` `INT64_MIN/-1`). Both are computed/checked in a wider type
  *before* the division, and the 32-bit case is an explicit pre-`sdiv` guard, so no
  `sdiv`/`srem` instruction can ever see `MIN / -1`.
- **`IDIV32` with a positive 64-bit dividend and `EDX=0x8000_0000`, `ECX=-1`** must **not** trap
  (quotient `-0x8000_0000` fits i32). The `i64::MIN` guard only fires on the true `EDX:EAX = i64::MIN`
  bit pattern, so this case falls through to the normal path.
- **8-bit `MUL`/`IMUL`/`DIV`/`IDIV` must not touch `EDX`, `EAX[31:16]`, or the destination's
  upper bytes** — all sub-register writes go through `write_reg(EAX, 2)` (AX) which explicitly
  preserves `0xFFFF0000`; `EDX` is never loaded/stored in the 8-bit paths.
- **8-bit register aliases:** `dl/dh`-style `XADD` relies on `read_reg`/`write_reg`'s
  `AH..BH` handling (`r = 4..7` ⇒ base `r-4`, shift 8); the `DH` write is masked with
  `0xFFFF00FF` and the following `DL` write with `0xFFFFFF00`, so the two halves do not clobber
  each other.
- **`%fl.df` availability:** `POPF`/`PUSHF` are already in `lower::function_uses_df`, so
  `%fl.df` is valid at entry for these two mnemonics (no new guard needed).
- **`Xlat` decoder contract** (`ops = [Mem{base:3,…}, Imm(16|32)]`) matches the shared decoder;
  the 16-bit variant is selected by `Imm(16)` only, so `xlatb` with the default 32-bit address
  size is unaffected.
- **CFG/SSA invariants:** every trap/branch helper (`div_open`, `div_close`, `cmpxchg` diamond)
  emits a terminator and immediately `label()`s the continuation block so `b.terminated` is
  restored to `false`; no value defined in `%chk`/`%eq`/`%ne` is used outside its dominated region.
- **`POPAD` + `%reg.4`:** the discarded slot is intentionally loaded (two loads: one for the
  value, one inside `pop32` for the address) so `ESP` advances exactly 4 bytes even when the slot
  was overwritten (matches the existing `pushad_popad_esp_skip` oracle).
- **16-bit 2/3-operand `IMUL`**: architecturally `SF/ZF/PF` are undefined, and per the brief only
  the 32-bit form additionally calls `flags::store_zsp`. A differential oracle for
  `imul ax, cx` / `imul dx, cx, 7` must therefore mask to `0x801`, not `0x8C5` (see §4.2).

---

## 4. Assumptions & Verification Checklist

### 4.1 Integration (Lead Agent)

`mod.rs` already declares the module (`pub mod lower_alu;`, added alongside the Batch 2/3 module
declarations). Only the `lower.rs` catch-all still has to dispatch **before** the unreachable trap
(batches 2–5 have disjoint mnemonic sets, so order is irrelevant among them):

```rust
_ => {
    if !lower_alu::lower_alu_data_insn(b, insn) {
        emit_trap(b, abi::TRAP_UNREACHABLE, va);
    }
}
```

`lower.rs` / `mod.rs` dispatch for the other batches was intentionally not touched, to avoid
cross-batch merge noise in the two files every batch has to edit.

### 4.2 Open items to double-check in review

1. `imul` 2/3-op 16-bit: flags are `CF|OF` only (brief). Confirm Batch 4's oracle mask is `0x801`
   for the 16-bit sub-cases of `imul_2_3_op` (`0x8C5` only for the 32-bit sub-cases).
2. `bswap r16` → `0` (Intel-undefined). Confirm no oracle expects a byte-swapped 16-bit value.
3. `DIV`/`IDIV` trap leaves `%fl.*` untouched in the trap block; `emit_trap` spills GPRs and
   returns `%GuestState`, consistent with the existing `TRAP_UD2`/`TRAP_MEM_OOB` paths.
4. `POPFW` upper-bit merge assumes `flags::pack_eflags` is called after the `pop16` (so the
   popped word can never influence `%fl.upper`); that ordering is implemented deliberately.
5. `POPAD` reads the stack through `pop32` (which honours `checked_memory`); with
   `checked_memory = true` a short stack now traps `TRAP_MEM_OOB` instead of reading OOB.

### 4.3 Verification performed in the authoring environment

Environment limitation, stated honestly: **this Windows host has no Rust toolchain and no LLVM 16
tools** (`cargo`, `rustc`, `llvm-as-16`, `opt-16`, `clang-16` are all absent), so
`cargo clippy --workspace --all-targets -- -D warnings`, `llvm-as-16` and
`opt-16 -passes=verify` **could not be run here** and must be run by the Lead on `sims-arm64`.

What *was* run: an exhaustive bit-exact Python model of the flag/arithmetic formulas emitted by
this module (independent reference model, x86-32 semantics):

| Model checked | Cases | Mismatches |
|---|---|---|
| `ADC` CF/OF/AF/SF/ZF/PF + result, 8-bit, all `lhs × rhs × cin` | 131 072 | **0** |
| `SBB` CF/OF/AF/SF/ZF/PF + result, 8-bit, all `lhs × rhs × cin` | 131 072 | **0** |
| `NEG` via `emit_sub(0, orig)`, 8-bit | 256 | **0** |
| `MUL`/`IMUL` 1-op 8-bit (CF/OF + AX), exhaustive | 65 536 × 2 | **0** |
| `MUL`/`IMUL` 1-op 16-bit (CF/OF + DX:AX), sampled | ~50 944 × 2 | **0** |
| `DIV`/`IDIV` 8-bit (result + `#DE` conditions), exhaustive × 9 divisors | 1 179 648 | **0** |
| `DIV`/`IDIV` 16-bit (i64-widened path), sampled | 3 640 × 2 | **0** |
| `IDIV` 32-bit guard set (`dv==0`, `i64::MIN/-1`, `q` out of i32, `EDX:EAX=i64::MIN` positive-quotient case) | 9 hand cases | **0** |

Spot checks against the legacy C-backend oracles (`diff_tests_core_alu.rs`) were re-derived by
hand: `mul8_noovf/mul8_ovf/imul8_neg/imul8_ovf/mul16/imul16/mul32_mem/imul32_ovf/imul32_fit`,
`div8_ok` (`EAX=0xabcd_030a`, `EDX` untouched), `div16_ok`, `idiv16_ok`, `div32_zero_trap`,
`div32_ovf_trap`, `idiv32_int64min_neg1`, `pushad_popad_esp_skip`, `pushf_popf_lahf_sahf`
(`popfw` with `0x0024_04xx`), `xlat_modes` (16-bit wrap + `fs:`), `xadd_16_8`,
`cmpxchg{8,16,32,mem}` — all reproduce the expected register/memory/flag values.

**Review gates still to run (Lead, `sims-arm64`):**
1. `cargo clippy --workspace --all-targets -- -D warnings` (after the `mod.rs`/`lower.rs` wiring).
2. `llvm-as-16` + `opt-16 -passes=verify` on an emitted shard exercising all 21 mnemonics
   (in particular the `%chk`/`%trap`/`%ok` and `%eq`/`%ne`/`%done` diamonds).
3. `diff_tests_core` (Batch 4) for: `adc`/`sbb` with `rhs = -1, CF = 1`; `neg 0` and `neg INT_MIN`;
   `not` flag preservation; 8-bit `mul`/`div` `EDX` preservation; `idiv` bound traps;
   `pushad`/`popad` ESP skip; `popfw` upper-bit preservation; `xlat` 16-bit/`fs:` forms.
