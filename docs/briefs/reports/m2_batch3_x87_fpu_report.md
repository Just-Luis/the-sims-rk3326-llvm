# M2 Batch 3 Report — Complete x87 FPU LLVM 16 Lowerer (`lower_fpu.rs`)

**Deliverable:** `crates/compiler/src/llvm_backend/lower_fpu.rs`
(`pub fn lower_fpu_insn(b: &mut FnBuilder, insn: &Insn)`)
**Wiring:** `llvm_backend/mod.rs` (`pub mod lower_fpu;`) and `lower.rs`
(`Mnem::Fpu => crate::llvm_backend::lower_fpu::lower_fpu_insn(b, insn)`; the partial M1
`lower_fpu_ref` + its four helpers were removed).
**Scope:** every `0xD8..=0xDF` memory and register encoding decodable from the
`(esc << 8) | modrm` contract, i.e. a strict superset of the 463 distinct forms observed in `Sims.exe`.

---

## 1. Opcode Coverage Matrix

### 1.1 Memory forms (`modrm < 0xC0`, `Operand::Mem`) — width chosen from `(esc, reg_field)`

| `esc` row | `/0` | `/1` | `/2` | `/3` | `/4` | `/5` | `/6` | `/7` |
|---|---|---|---|---|---|---|---|---|
| `0xD8` | `fadd m32` | `fmul m32` | `fcom m32` | `fcomp m32` | `fsub m32` | `fsubr m32` | `fdiv m32` | `fdivr m32` |
| `0xD9` | `fld m32` | trap | `fst m32` | `fstp m32` | `fldenv m14/m28` | `fldcw m16` | `fnstenv m14/m28` | `fnstcw m16` |
| `0xDA` | `fiadd m32i` | `fimul m32i` | `ficom m32i` | `ficomp m32i` | `fisub m32i` | `fisubr m32i` | `fidiv m32i` | `fidivr m32i` |
| `0xDB` | `fild m32i` | `fisttp m32i` | `fist m32i` | `fistp m32i` | trap | `fld m80` | trap | `fstp m80` |
| `0xDC` | `fadd m64` | `fmul m64` | `fcom m64` | `fcomp m64` | `fsub m64` | `fsubr m64` | `fdiv m64` | `fdivr m64` |
| `0xDD` | `fld m64` | `fisttp m64i` | `fst m64` | `fstp m64` | `frstor m94/m108` | trap | `fnsave m94/m108` | `fnstsw m16` |
| `0xDE` | `fiadd m16i` | `fimul m16i` | `ficom m16i` | `ficomp m16i` | `fisub m16i` | `fisubr m16i` | `fidiv m16i` | `fidivr m16i` |
| `0xDF` | `fild m16i` | `fisttp m16i` | `fist m16i` | `fistp m16i` | trap (`fbld`) | `fild m64i` | trap (`fbstp`) | `fistp m64i` |

All `ea = b.emit_ea(m)` (FS/TEB-aware), and every C-runtime call is followed by
`b.emit_abort_check()`.

### 1.2 Register forms (`modrm >= 0xC0`, `Operand::St(i)`)

| Group (`raw & 0xFFF8`) | Instructions |
|---|---|
| `0xD9C0` / `0xD9C8` | `fld st(i)`, `fxch st(i)` |
| `0xD9D0` | `fnop` (`D9D1..D9D7` are decoder-rejected; treated as no-op) |
| `0xDDC0` | `ffree st(i)` (tag word not modelled → no-op) |
| `0xDDD0` | `fst st(i)` |
| `0xD9D8`, `0xDDD8` | `fstp st(i)` (both encodings) |
| `0xD8D0`, `0xDCD0`, `0xDDE0` | `fcom st(i)`, `fucom st(i)` |
| `0xD8D8`, `0xDCD8`, `0xDDE8` | `fcomp st(i)`, `fucomp st(i)` |
| `0xD8C0..=0xD8F8` | `fadd/fmul/fsub/fsubr/fdiv/fdivr st(0), st(i)` |
| `0xDCC0..=0xDCF8` | `fadd/fmul/fsubr/fsub/fdivr/fdiv st(i), st(0)` (**reversed `/4../7`**) |
| `0xDEC0..=0xDEF8` | `faddp/fmulp/fsubrp/fsubp/fdivrp/fdivp st(i), st(0)`; `/2` `fcom`, `/3` `fcomp` |
| `0xDAC0/C8/D0/D8` | `fcmovb/fcmove/fcmovbe/fcmovu` (bonus, Pentium Pro) |
| `0xDBC0/C8/D0/D8` | `fcmovnb/fcmovne/fcmovnbe/fcmovnu` (bonus, Pentium Pro) |
| `0xDBE8`, `0xDBF0` | `fucomi st(0), st(i)`, `fcomi st(0), st(i)` (bonus, Pentium Pro) |
| `0xDFE8`, `0xDFF0` | `fucomip`, `fcomip` (bonus, Pentium Pro, pops) |
| `0xDFC0` | `ffreep st(i)` (undocumented 287 form: pop) |

Exact `raw` opcodes:

| `raw` | Instruction | `raw` | Instruction |
|---|---|---|---|
| `0xDED9` | `fcompp` | `0xDAE9` | `fucompp` |
| `0xD9E0` | `fchs` | `0xD9E1` | `fabs` |
| `0xD9E4` | `ftst` | `0xD9E5` | `fxam` |
| `0xD9E8` | `fld1` | `0xD9E9` | `fldl2t` |
| `0xD9EA` | `fldl2e` | `0xD9EB` | `fldpi` |
| `0xD9EC` | `fldlg2` | `0xD9ED` | `fldln2` |
| `0xD9EE` | `fldz` | `0xD9F6` | `fdecstp` |
| `0xD9F7` | `fincstp` | `0xD9F8` | `fprem` |
| `0xD9F5` | `fprem1` | `0xD9FA` | `fsqrt` |
| `0xD9FB` | `fsincos` | `0xD9FC` | `frndint` |
| `0xD9FD` | `fscale` | `0xD9FE` | `fsin` |
| `0xD9FF` | `fcos` | `0xD9F0` | `f2xm1` (helper 4) |
| `0xD9F1` | `fyl2x` (helper 3) | `0xD9F2` | `fptan` (helper 2) |
| `0xD9F3` | `fpatan` (helper 1) | `0xD9F9` | `fyl2xp1` (helper 5) |
| `0xDFE0` | `fnstsw ax` | `0xDBE2` | `fnclex` |
| `0xDBE3` | `fninit` | | |

**Optional `fcomi`/`fucomi*` were implemented** (plus `fcmov*`, `fisttp`, `ffreep`).
Only genuinely unsupported/obscure encodings lower to `TRAP_UNREACHABLE`:
`fbld m80` (`DF /4`), `fbstp m80` (`DF /6`), `fxtract` (`D9 F4`), `feni/fdisi/fsetpm`
(`DB E0/E1/E4`), and reserved ModRM holes.

---

## 2. Design Decisions

1. **One dispatch on raw encoding, not on masked/decoded semantics.** `esc` drives the
   memory access width (`0xD8`→f32, `0xDC`→f64, `0xDA`→i32, `0xDE`→i16, `0xD9/0xDB/0xDD/0xDF`→table),
   because the decoder always reports `MemOp::size == 4`.
2. **Registers stay `double` in `cpu->fp_regs[8]`, `ST(k) = fp_regs[(regs[FP_TOP]+k)&7]`.**
   Stack rotation is pure integer `and`/`add`/`sub` on `regs[FP_TOP]`; no host x87/SSE state is
   ever touched, so the emitted code is identical on `aarch64` and `x86_64` hosts.
3. **Inline LLVM IR for cheap operations, `@rt_*` helpers for wide/stateful ones.**
   Arithmetic, compares, stack ops, constants, `fchs/fabs/fsqrt`, `fld/st` memory forms are
   inlined (`fadd`/`fsub`/`fdiv`, `fcmp`, `select`, `fneg`, `llvm.fabs.f64`, `llvm.sqrt.f64`).
   `m80` conversion, integer-store rounding/saturation, env and save/restore, `fxam`,
   `fprem(1)`, `fscale`, `frndint`, and the libm transcendentals route through the
   already-declared hidden C helpers (and every such call is followed by `emit_abort_check()`
   so `checked_memory` OOB traps return before further FPU state mutation).
4. **Exact IEEE-754 constants.** `fldl2t/fldl2e/fldpi/fldlg2/fldln2` are emitted as LLVM
   hexadecimal double literals (`0x%016X` of `f64::to_bits()`), so `llvm-as-16` cannot
   round them through decimal text. `fld1`/`fldz` use `1.0`/`0.0` (never bare `0`/`1`).
5. **Compiler-constant slot math.** `ST(i)` indices are compile-time `i32`s, so slot
   expressions are emitted as constant `add`/`and` (usually folded into one `and` + GEP).
6. **`fpu_dirty`.** Only `store_fp_reg` (i.e. any write to `cpu->fp_regs`) sets
   `cpu->fpu_dirty = 1`, exactly like `rt_fpu_set` in the C backend; `FP_TOP`/`FP_STATUS`/
   control-word changes do not, matching the reference runtime.
7. **`fstp` ordering.** Store (or helper call) first, then `FP_TOP` increment; on
   `checked_memory` OOB the early return happens before the pop, matching `emit_abort_return_if`
   in the C backend.
8. **`fld st(i)` ordering.** Source slot is computed and loaded **before** the push so
   `fld st(1)` can never read the freshly allocated (garbage) slot.
9. **Codegen hygiene.** Opaque `ptr` only, no typed pointers, no new intrinsic declarations
   (only `llvm.fabs.f64`/`llvm.sqrt.f64`, already in every shard header), and no new
   `FnBuilder` methods.

---

## 3. Findings & Edge Cases (explicit confirmations)

- **`0xDC`/`0xDE` `/4../7` operand reversal is implemented as briefed:**
  - `/4` = `FSUBR` → `ST(i) = ST(0) - ST(i)`
  - `/5` = `FSUB`  → `ST(i) = ST(i) - ST(0)`
  - `/6` = `FDIVR` → `ST(i) = ST(0) / ST(i)`
  - `/7` = `FDIV`  → `ST(i) = ST(i) / ST(0)`
  while `0xD8 /4..7` keeps the `ST(0)`-destination directions (`ST(0)-ST(i)`, `ST(i)-ST(0)`,
  `ST(0)/ST(i)`, `ST(i)/ST(0)`). `DE C0..D8` are the same directions **plus a pop after the
  store** (`faddp/fmulp/fsubrp/fsubp/fdivrp/fdivp`).
- **`fcom`/`fcomp`/`fucom`/`fucomp` status updates:** C3/C2/C1/C0 are cleared with
  `and i32 st, -18177` (`~0x4700`, which includes C1) and then set to
  `gt=0x0000`, `lt=0x0100`, `eq=0x4000`, `unordered=0x4500`. This matches `rt_fcom`.
- **`fnclex` mask:** `and i32 st, -33024` = `~0x80FF`, clearing the six exception flags,
  the stack-fault flag and the busy bit while preserving C0..C3 (verified bit-exact).
- **`fnstsw`/`fnstsw ax`/`fnstsw m16`:** status word is
  `(FP_STATUS & 0xC7FF) | ((FP_TOP & 7) << 11)`; the 16-bit form uses `write_reg(EAX, 2, …)`
  so the upper 16 bits of EAX are preserved.
- **`fld st(i)` load-before-push** and **`fld st(0)`/`fxch st(0)` self-aliasing** are
  sequence-safe (both temporaries are SSA values captured before any store).
- **`ftst`** uses the same compare path with `0.0`, so `+0`/`-0` compare equal (C3).
- **`fstp st(i)`** stores `ST(0)` into `ST(i)` **before** rotating `FP_TOP`, so
  `fstp st(1)` leaves the value in what becomes `ST(0)`.
- **`fcmov*`** read native SSA EFLAGS via `flags::emit_cc` (no `cpu->regs[FLAGS]` staleness);
  `fcomi*` writes `ZF/CF/PF` and clears `OF/SF/AF` in the SSA slots, leaving the x87 status
  word untouched (correct architectural behaviour).
- **`fdecstp`** is `(top-1)&7` with **no** value store; **`fincstp`** is `(top+1)&7`.
- **`fisttp`** temporarily forces `fp_control.RC = 11b` (`(cw & ~0xC00) | 0xC00`), calls the
  shared `rt_fist_store*` helper, restores the saved control word **before** the abort check,
  then pops.

---

## 4. Assumptions & Verification Checklist

### 4.1 Deliberately trapped / not modelled

| Encoding | Reason | Behaviour |
|---|---|---|
| `DF /4` `fbld m80` | packed-BCD 80-bit load | `TRAP_UNREACHABLE` (absent from `Sims.exe`) |
| `DF /6` `fbstp m80` | packed-BCD 80-bit store | `TRAP_UNREACHABLE` |
| `D9 F4` `fxtract` | exponent/significand split | `TRAP_UNREACHABLE` |
| `DB E0/E1/E4` `feni/fdisi/fsetpm` | 287-only no-ops | `TRAP_UNREACHABLE` |
| `D9 /1`, `DD /5`, `DB /4,/6`, `DF /8..` | reserved ModRM holes | `TRAP_UNREACHABLE` |

Also by design (identical to the reference C backend): the x87 **tag word is not modelled**
(`ffree` is a no-op, `ffreep` just pops), precision/denormal exception flags are not raised,
and x87 transcendentals are computed with host `libm` in double precision by
`rt_cpu_helper`/`fprem`/`fscale` (already validated by the shared runtime).

### 4.2 Verification performed on the batch (offline dev host, no `llvm-as-16`/`clang-16`)

1. **Clippy:** the real `abi.rs`, `flags.rs`, `ir.rs`, `x86/types.rs`, `lower.rs` and
   `lower_fpu.rs` were compiled in an isolated crate with the workspace lint settings →
   `cargo clippy --all-targets -- -D warnings` **clean**.
2. **IR validity:** a wasm32-wasip1 harness instantiated `FnBuilder` for
   **576 forms** (8 escapes × [8 memory `reg_field`s + 64 register ModRM values]) and
   emitted real shard functions. `llvmlite` (LLVM 22.1, opaque pointers) `parse_assembly` +
   `ModuleRef.verify()` accepted the whole module (**623 functions**, 0 errors). A second
   run emitted **96** `fcomi/fucomi(p)/fcmov` variants with
   `sync_flags_at_boundary = true`; also verified.
3. **Differential execution (JIT, x86-64 host):** the verified IR was JIT-compiled behind a
   C-ABI wrapper and executed against `ctypes` `GuestCpu`/guest-RAM mirrors:
   - **51/51** semantic checks passed: `0xD8/0xDC/0xDA/0xDE` memory arithmetic incl.
     `fsub` vs `fsubr`, `fdiv` vs `fdivr` and signed `i16`/`i32`; reversed `DC`/`DE`
     `fsub(r)`/`fdiv(r)` directions; `faddp/fsubrp/fdivp` pop order; `fld st(1)`,
     `fxch st(2)`, `fst/fstp st(i)`; `fld1/fldz/fldpi/fldl2t/fldl2e/fldlg2/fldln2`;
     `fchs/fabs/fsqrt`; `ftst`/`fcom`/`fcomp`/`fcompp`/`fucompp` status words
     (`0x0000`/`0x0100`/`0x4000`/`0x4500`); `fnstsw ax` (with EAX upper-half preservation);
     `fldcw`/`fnstcw`; `fdecstp`/`fincstp`; `fnclex` (`0x40FF → 0x4000`) and `fninit`.
   - **17/17** EFLAGS checks passed: `fcomi/fucomi/fcomip/fucomip`
     (`gt=0x000`, `lt=CF`, `eq=ZF`, `unordered=ZF|PF|CF`, `OF/SF/AF=0`, `FCOMIP/FUCOMIP`
     pop) and all eight `fcmovcc` variants with CF/ZF/PF taken from `cpu->regs[FLAGS]`.
4. **CI focus for `sims-arm64`:** differential suites should confirm (a) `DC/DE` `/4../7`
   direction, (b) `fcom` status masks `~0x4700`, (c) `fld st(i)` ordering across
   `FP_TOP` wrap 0↔7, (d) `fisttp` control-word restore, and (e) that the decimal-text-free
   hex constants survive `llvm-as-16` bit-exactly (`fldpi` == `0x400921FB54442D18`).
