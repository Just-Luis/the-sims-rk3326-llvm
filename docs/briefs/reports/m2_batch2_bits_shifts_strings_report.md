# M2 Batch 2 Report — Shifts, Rotates, Bit Ops, Strings & Misc (`lower_bits_strings.rs`)

## 1. Coverage Summary

`lower_bits_strings_insn(b, insn, block_index) -> bool` handles **23 mnemonics** and returns
`false` for everything else. The 24th mnemonic listed in the brief, `Shl`, is intentionally
delegated (`lower.rs` / `flags::emit_shl`) and returns `false`.

| Group | Mnemonics | Widths | `REP` modes | Flags written | Flags preserved |
|---|---|---|---|---|---|
| Shifts | `Shr`, `Sar` (+ `Shl` delegated) | 1, 2, 4 | — | `CF`, `OF`, `ZF`, `SF`, `PF` | `AF`, `DF`¹ |
| Rotates | `Rol`, `Ror`, `Rcl`, `Rcr` | 1, 2, 4 | — | `CF` (and `OF` when `count == 1`) | `ZF`, `SF`, `PF`, `AF`, `DF` |
| Double shifts | `Shld`, `Shrd` | 2, 4 | — | `CF`, `OF`, `ZF`, `SF`, `PF`, `AF` | `DF` |
| Bit test/modify | `Bt`, `Bts`, `Btr`, `Btc` | 2, 4 | — | `CF` only | everything else |
| Bit scan | `Bsf`, `Bsr` | 2, 4 | — | `ZF` only | everything else |
| Conditional byte | `Setcc` | 1 | — | — | all flags |
| Loop | `Jcxz` | — (ECX) | — | — | all flags |
| Strings | `Movs`, `Stos`, `Lods` | 1, 2, 4 | `None`, `REP` | — | all flags |
| Strings + compare | `Scas`, `Cmps` | 1, 2, 4 | `None`, `REP`, `REPE`, `REPNE` | `CF`, `OF`, `ZF`, `SF`, `PF`, `AF` | `DF` |
| CPU info / timestamp | `Cpuid`, `Rdtsc` | — | — | (runtime helper decides) | — |

¹ shifts leave `AF` untouched (undefined on x86, matching the existing `flags::emit_shl`).

## 2. Design Decisions

1. **Poison-free narrow shifts.** `Shr`/`Sar` widen the operand to `i32` (`zext`/`sext`) before
   shifting. The masked count is `0..=31`, so the `i32` shift is always in range for operands of
   width 1, 2 and 4; the result is truncated back to the operand type. `CF` is extracted with a
   second `i32` shift by `count - 1` (`0..=30`), which also reproduces x86's `count > width`
   behaviour (zero-extension → `CF = 0` for `SHR`, sign-extension → `CF = sign` for `SAR`).
2. **Zero-count is a real no-op.** Every shift/rotate/double-shift computes `is_zero =
   (count & 31) == 0` and branches around *all* flag stores and the operand write. The operand is
   read before the branch (the same trade-off the already-shipped `flags::emit_shl` makes), but a
   zero count produces no store and no flag change.
3. **Rotates use `fshl`/`fshr`.** `@llvm.fshl.{i8,i16,i32}` / `@llvm.fshr.*` reduce the count
   modulo the bit width internally, so passing the truncated `count` is always well-defined.
4. **`Rcl`/`Rcr` are a closed-form `i64` ring.** `(CF:val)` is packed into
   `wide = (zext CF << bits) | zext val`, rotated by `c = count % (bits + 1)` with
   `shl`/`lshr` by `c` and `(bits + 1) - c` and a `select` for `c == 0`, then masked to the
   `bits + 1` ring. Both shift amounts are in `1..=33 < 64`, so no loop and no poison. `CF` is
   bit `bits` of the rotated ring.
5. **`Shld`/`Shrd` use a 64-bit concatenation.** `(high << bits) | low` keeps every shift amount
   at `1..=31` (with a single `lshr` by `bits`), which makes the 16-bit forms safe for counts up
   to 31 even though x86 leaves counts `> 16` undefined. `CF` is computed *inside* the
   `count != 0` block so `count - 1` (SHRD) or `2*bits - count` (SHLD) is never evaluated at
   zero/negative.
6. **`Bt*` memory+register bit-string walk.** A signed bit index is turned into
   `elem_off = (idx >> 5 or 4) << 2 or 1` with the EA added to it, and the in-word bit is
   `idx & 31` / `idx & 15`. `Bt [mem], imm` and all register destinations skip the walk and use a
   masked immediate/register bit index. `EA` is materialised once per instruction.
7. **`Bsf`/`Bsr` branch before the scan.** `ZF` is stored, then `src == 0` branches straight to the
   merge block; only the non-zero block calls `@llvm.cttz`/`@llvm.ctlz` with
   `is_zero_poison = true` and writes the destination. The destination is therefore untouched for
   a zero source.
8. **Native IR string loops.** `REP` forms emit `%str_hdr → %str_body → %str_hdr/%str_done`.
   The header reloads `ECX` and exits immediately when it is zero, so `ECX == 0` performs no
   memory access, no index update and no flag change. `Scas`/`Cmps` branch on `%fl.zf` after
   `flags::emit_sub` (`REPE` → loop while `ZF=1`, `REPNE` → loop while `ZF=0`).
9. **Mid-`REP` fault ordering.** Each iteration performs its load(s)/store *before* advancing
   `ESI`/`EDI` and decrementing `ECX`, so an OOB trap in iteration *k* commits iterations
   `0..k-1` and leaves iteration *k* un-advanced (the `%reg.*` allocas already hold the committed
   values that `spill_gprs_to_cpu` writes on the trap path).
10. **`Cpuid`/`Rdtsc`** are the specified `spill_gprs_to_cpu` → `call @rt_cpu_helper(..., 10|9)`
    → `reload_gprs_from_cpu` sequences.
11. **`Jcxz`** branches to `bb_<target>` / `bb_<fallthrough>` when both blocks exist; otherwise the
    missing edge goes to an internal `TRAP_CALL_FALLTHROUGH` block. Always terminates the block.

## 3. Findings & Edge Cases

- **Zero-count flag preservation:** `Shr`/`Sar`/`Rol`/`Ror`/`Rcl`/`Rcr`/`Shld`/`Shrd` leave
  operand, memory and all flags completely untouched when `(count & 31) == 0`. The masked-i32
  result is still computed speculatively, but it is never stored and cannot trap.
- **Poison avoidance:** all narrow-width shifts happen in `i32`/`i64`; `cttz`/`ctlz` execute only
  behind a `src != 0` branch; `fshl`/`fshr` absorb arbitrary counts. A scan of the generated IR
  found zero constant shifts with an amount `>=` the value width.
- **`Bsf`/`Bsr` zero source:** destination register/memory is not written when `src == 0`; only
  `ZF` is updated (x86 leaves the other flags undefined, so they are preserved).
- **`Shld`/`Shrd` 16-bit bounds:** counts 17..31 cannot occur with the i64 formulation producing an
  invalid shift; the results are deterministic (x86-defined as undefined there).
- **`Rcl`/`Rcr` counts that are multiples of `bits + 1`** (e.g. `rcl al, 9`, `rcl ax, 17`,
  `rcl eax, 33`/`0`) write the operand back unchanged and preserve `CF` — architecturally exact.
- **Rotate `OF` for `count > 1`:** `OF` is architecturally undefined; this implementation
  *preserves* the previous `%fl.of` (cheapest and deterministic), except `Shld`/`Shrd`, which
  follow the brief and store `false`. `OF` for `count == 1` is exact:
  `ROL: MSB(res) ^ CF`, `ROR: MSB(res) ^ bit(bits-2, res)`, `RCL/RCR` analogous with the new `CF`.
- **`Bt` with negative register bit offset:** arithmetic-right-shift element offset (`ashr 5` /
  `ashr 4`) and a 32-bit wrapping `add` implement the documented x86 bit-string walk; the
  in-word index is `idx & (bits - 1)`.
- **`Bt*` flags:** only `CF` is written; `OF`/`SF`/`ZF`/`AF`/`PF` are left untouched.
- **`AF` after `Shld`/`Shrd`:** explicitly cleared (undefined on x86) per the brief.
- **`REP` with compare ops:** `ECX` is decremented after the memory operation, then `ZF` is
  re-read and used for the back-edge, so the final equality result is retained after the loop.
- **`Jcxz` to an out-of-function target** emits a trap block (phase-1 semantics); no external tail
  jump.
- **CFG:** every helper either writes a terminator itself or is invoked inside a block that the
  caller terminates. The temporary `%str_body` and internal `mem_ok`/trap blocks are all properly
  labelled; no block is left unterminated.

## 4. Assumptions & Verification Checklist (for the Lead)

**Wiring (one line, in `lower.rs` before the `emit_trap` fallback):**

```rust
if crate::llvm_backend::lower_bits_strings::lower_bits_strings_insn(b, insn, block_index) {
    return;
}
```

`mod.rs` already declares `pub mod lower_bits_strings;`.

**Assumptions:**
1. The decoder passes the exact operand list; in particular `Movs`/`Stos`/`Lods`/`Scas`/`Cmps`
   carry `ops == [Imm(width)]` with `width ∈ {1,2,4}` and `rep ∈ {None, WhileEqual,
   WhileNotEqual}` (true for `x86/decode.rs` today).
2. Shift/rotate counts are either an immediate or `CL` (`Operand::Reg { size: 1 }`), and
   `Shld`/`Shrd` count is `ops[2]`. All operand widths of a single instruction agree.
3. `Bt`/`Bts`/`Btr`/`Btc` memory+register forms use a same-width register index (x86 requires it).
4. `Setcc` always carries `cc`; `Jcxz` always carries `rel` (the `.expect()` calls would panic
   otherwise, matching `lower.rs`'s existing `Jcc`/`Setcc` style).
5. `%fl.df` is initialised by `begin_function`; `function_uses_df` already lists all five string
   mnemonics, so `DF` is sourced from the CPU when needed.

**Checklist:**
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` (see §5 for the exact result obtained
      for `sims-compiler`; `sims-host` is Linux-only and does not build on Windows).
- [ ] Wire the dispatcher and run `cargo test -p sims-compiler`.
- [ ] On `sims-arm64`, run the core differential suite for: `shr`/`sar` counts `0,1,7,8,9,15,16,
  17,31` × widths 1/2/4; `rol`/`ror`/`rcl`/`rcr` the same counts with `CF` both ways (skip `OF`
      assertions for count > 1, it is undefined); `shld`/`shrd` counts `1,15,16,17,31`;
      `bt*` with negative and large register bit offsets; `bsf`/`bsr` with `src = 0` (destination
      must be unchanged); `repe`/`repne cmps`/`scas` with `ECX = 0` and with an early mismatch;
      `rep movs` across a page boundary and with `DF = 1`.
- [ ] Confirm `%fl.af`, `%fl.zf`, `%fl.sf`, `%fl.pf_byte` are unchanged after `rol`/`ror`/`rcl`/
      `rcr` and after `bt`/`bts`/`btr`/`btc` (byte-for-byte EFLAGS comparison, `sync_flags_at_boundary`).

## 5. Verification Data (performed)

- **Rust type/bind check:** compiled the module against the real crate twice —
  (a) an isolated harness with the exact `FnBuilder`/`flags` signatures, and (b) the real
  `sims-compiler` crate via `cargo check -p sims-compiler --all-targets` with
  `RUSTC_WORKSPACE_WRAPPER=clippy-driver` and `RUSTFLAGS="-D warnings"` → **clean**.
  (`clippy::all` is enabled by the workspace lints; zero warnings.)
- **Formatting:** `rustfmt --check` → clean.
- **Syntax:** `tree-sitter-rust` parse → 0 errors.
- **IR validity (strongest check):** a temporary example (since removed) emitted **339 functions**
  covering every handled mnemonic, widths 1/2/4, immediate/CL counts, register/memory destinations,
  `REP`/`REPE`/`REPNE`, and both `checked_memory` settings. The 40,560-line module was parsed and
  passed `ModuleRef.verify()` under LLVM 22.1 (llvmlite 0.47) — opaque pointers, SSA dominance,
  CFG terminators and instruction types all valid.
- **Constant-shift audit:** 0 occurrences of `shl`/`lshr`/`ashr` with a constant amount `>=` the
  value width in the generated IR.
- **Arithmetic cross-check (Python reference models):** 60k random cases per family matched
  bit-for-bit reference implementations for `RCL`/`RCR` (8/16/32-bit, counts 1..31), `SHLD`/`SHRD`
  (16/32-bit, counts 1..bits, result + `CF`), `SHR`/`SAR` results and `CF`, `ROL`/`ROR`, and the
  `BT` memory bit-offset walk for signed/extreme indices.
