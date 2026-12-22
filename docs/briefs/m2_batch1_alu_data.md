# DeepSeek Task Brief — M2 Batch 1: x86-32 ALU & Data Movement LLVM 16 Lowerer (`lower_alu.rs`)

> **Parallel Execution Ready:** This brief is 100% self-contained and has zero dependencies on Batches 2–5.
> **Target Drop-In File:** `crates/compiler/src/llvm_backend/lower_alu.rs`

---

## 1. Your Deliverables (2 Outputs Required)

Produce **two clearly separated outputs**:

1. **Drop-in Rust File (`crates/compiler/src/llvm_backend/lower_alu.rs`):**
   Complete, drop-in Rust source implementing:
   ```rust
   pub fn lower_alu_data_insn(b: &mut FnBuilder, insn: &Insn) -> bool
   ```
   Return `true` for every mnemonic listed in §2 (and `false` for all other `Mnem` variants), inside a single ` ```rust ... ``` ` code block.

2. **Brief Report Markdown (`docs/briefs/reports/m2_batch1_alu_data_report.md`):**
   A concise, structured Markdown report inside a single ` ```markdown ... ``` ` code block (see §7 for required sections: decisions, findings, edge cases, assumptions, and verification data).

---

## 2. Exact Mnemonics You Must Implement (21 Mnemonics)

| Group | Mnemonics |
|---|---|
| Sign/Zero Extend & Swap | `Mnem::Movsx`, `Mnem::Movzx`, `Mnem::Xchg`, `Mnem::Bswap` |
| Arithmetic & Negate/Not | `Mnem::Adc`, `Mnem::Sbb`, `Mnem::Neg`, `Mnem::Not` |
| Multiply | `Mnem::Mul` (1-op: 8/16/32-bit), `Mnem::Imul` (1-op: 8/16/32-bit; 2-op & 3-op: 16/32-bit) |
| Divide (with `#DE` traps) | `Mnem::Div` (8/16/32-bit), `Mnem::Idiv` (8/16/32-bit) |
| Sign Extensions | `Mnem::Cwde`, `Mnem::Cdq` |
| Atomic/Exchange ALU | `Mnem::Xadd` (8/16/32-bit), `Mnem::Cmpxchg` (8/16/32-bit) |
| Table Lookup | `Mnem::Xlat` (16-bit & 32-bit address size + `fs:` TEB prefix) |
| Stack & Flags Bulk | `Mnem::Pushad`, `Mnem::Popad`, `Mnem::Pushf`, `Mnem::Popf` (32-bit & 16-bit) |

*(Note: `Mov`, `Lea`, `Push`, `Pop`, `Leave`, `Add`, `Sub`, `Cmp`, `Inc`, `Dec`, `And`, `Or`, `Xor`, `Test`, `Sahf`, `Lahf`, `Clc`, `Stc`, `Cmc`, `Cld`, `Std` are ALREADY implemented in `lower.rs` — return `false` for them.)*

---

## 3. Exact Available Types & APIs (Do NOT Invent New Methods)

### 3.1 `crate::x86::types`
```rust
pub type Reg = u8; // 0=EAX,1=ECX,2=EDX,3=EBX,4=ESP,5=EBP,6=ESI,7=EDI; for size=1: 0..3=AL..BL, 4..7=AH..BH
pub type MemSize = u8; // 1 | 2 | 4
pub struct MemOp { pub base: i8, pub index: i8, pub scale: u8, pub disp: i32, pub size: MemSize, pub fs: bool }
pub enum Operand { Reg { r: Reg, size: MemSize }, Mem(MemOp), Imm(i32), St(i32) }
pub struct Insn { pub va: u32, pub size: u32, pub mnem: Mnem, pub ops: Vec<Operand>, pub cc: Option<u8>, pub rel: Option<u32>, pub rep: Rep, pub flags: FlagFx, pub switch_targets: Vec<u32> }
```

### 3.2 `crate::llvm_backend::abi`
```rust
pub const TRAP_DIV_ERROR: u32 = 4;
pub const EAX: u8 = 0; pub const ECX: u8 = 1; pub const EDX: u8 = 2; pub const EBX: u8 = 3;
pub const ESP: u8 = 4; pub const EBP: u8 = 5; pub const ESI: u8 = 6; pub const EDI: u8 = 7;
pub const FLAGS: u8 = 8; pub const TEB_BASE: u8 = 15;
pub const EFLAG_CF: u32 = 1 << 0; pub const EFLAG_RESERVED1: u32 = 1 << 1;
pub const EFLAG_PF: u32 = 1 << 2; pub const EFLAG_AF: u32 = 1 << 4;
pub const EFLAG_ZF: u32 = 1 << 6; pub const EFLAG_SF: u32 = 1 << 7;
pub const EFLAG_DF: u32 = 1 << 10; pub const EFLAG_OF: u32 = 1 << 11;
```

### 3.3 `crate::llvm_backend::ir`
```rust
pub fn int_ty(size: u8) -> &'static str; // 1->"i8", 2->"i16", 4->"i32"
pub fn op_width(op: &Operand) -> u8;     // Reg->size, Mem->m.size, Imm|St->4

impl FnBuilder {
    pub fn tmp(&mut self) -> String;                       // returns "%tN"
    pub fn lbl(&mut self, prefix: &str) -> String;         // returns "{prefix}_N"
    pub fn line(&mut self, s: &str);                       // appends "  {s}\n"
    pub fn label(&mut self, name: &str);                   // appends "{name}:\n", sets terminated=false
    pub fn load_reg32(&mut self, r: u8) -> String;         // i32
    pub fn store_reg32(&mut self, r: u8, val: &str);       // i32
    pub fn read_reg(&mut self, r: u8, size: u8) -> String; // i8|i16|i32 (handles AH..BH when size=1, r=4..7)
    pub fn write_reg(&mut self, r: u8, size: u8, val: &str);
    pub fn load_cpu_reg(&mut self, idx: u8) -> String;     // i32 from cpu->regs[idx]
    pub fn store_cpu_reg(&mut self, idx: u8, val: &str);
    pub fn emit_ea(&mut self, m: &MemOp) -> String;        // i32 guest VA (adds TEB_BASE if m.fs)
    pub fn load_mem(&mut self, va: &str, size: u8, insn_va: u32) -> String;
    pub fn store_mem(&mut self, va: &str, size: u8, val: &str, insn_va: u32);
    pub fn read_operand(&mut self, op: &Operand, size: u8, insn_va: u32) -> String;
    pub fn write_operand(&mut self, op: &Operand, size: u8, val: &str, insn_va: u32);
    pub fn push32(&mut self, val: &str, insn_va: u32);
    pub fn pop32(&mut self, insn_va: u32) -> String;
    pub fn push16(&mut self, val: &str, insn_va: u32);
    pub fn pop16(&mut self, insn_va: u32) -> String;
    pub fn emit_trap(&mut self, code: u32, va: u32);       // spills GPRs, calls @rt_trap, emits `ret %GuestState`!
}
```
Entry-block flag `alloca`s available directly in LLVM IR (opaque `ptr`, LLVM 16):
- `%fl.cf`, `%fl.zf`, `%fl.sf`, `%fl.of`, `%fl.af`, `%fl.df` (`i1`, `align 1`)
- `%fl.pf_byte` (`i8`, `align 1`)
- `%fl.upper` (`i32`, `align 4` — preserves EFLAGS bits outside `0x0CD5`)

Declared LLVM intrinsics available in every shard:
- `@llvm.{uadd,sadd,usub,ssub}.with.overflow.i{8,16,32}(iN, iN) -> { iN, i1 }`
- `@llvm.bswap.i32(i32) -> i32`

### 3.4 `crate::llvm_backend::flags`
```rust
pub fn store_zsp(b: &mut FnBuilder, size: u8, res: &str);
pub fn store_af(b: &mut FnBuilder, size: u8, lhs: &str, rhs: &str, res: &str);
pub fn emit_add(b: &mut FnBuilder, size: u8, lhs: &str, rhs: &str) -> String;
pub fn emit_sub(b: &mut FnBuilder, size: u8, lhs: &str, rhs: &str) -> String;
pub fn pack_eflags(b: &mut FnBuilder) -> String;          // i32 (includes %fl.upper | 2)
pub fn unpack_eflags(b: &mut FnBuilder, eflags: &str);    // updates %fl.* and %fl.upper
```

---

## 4. Working Reference Example (From `lower.rs`)

```rust
Mnem::Add => {
    let size = op_width(&insn.ops[0]);
    let lhs = b.read_operand(&insn.ops[0], size, va);
    let rhs = b.read_operand(&insn.ops[1], size, va);
    let res = flags::emit_add(b, size, &lhs, &rhs);
    b.write_operand(&insn.ops[0], size, &res, va);
}
```

---

## 5. Exact Architectural Semantics & Edge Cases (MUST Match 100%)

1. **`Movsx` / `Movzx`**:
   - `dst_size = op_width(&insn.ops[0])` (`2 | 4`), `src_size = op_width(&insn.ops[1])` (`1 | 2`).
   - Read `src` at `src_size`, emit `sext` (`Movsx`) or `zext` (`Movzx`) from `int_ty(src_size)` to `int_ty(dst_size)`, write to `ops[0]` at `dst_size`. (If `src_size == dst_size`, pass through without invalid `sext i16 to i16`!) Flags untouched.
2. **`Xchg`**:
   - `size = op_width(&insn.ops[0])`.
   - **Important:** If either operand is `Mem`, compute its EA once (so e.g. `xchg [ebx], ebx` doesn't corrupt the address), load both `a` and `b`, then write `b` to `ops[0]` and `a` to `ops[1]`. Flags untouched.
3. **`Bswap`**:
   - `size = op_width(&insn.ops[0])` (always 4 on x86-32; if 2, write `0` per Intel undefined-16-bit). Emit `call i32 @llvm.bswap.i32(i32 {v})`. Flags untouched.
4. **`Not`**:
   - `res = xor {ty} {lhs}, -1`, write back. **Flags completely untouched!**
5. **`Neg`**:
   - `res = flags::emit_sub(b, size, "0", &orig)`, write back.
   - Verify: `0 - 0` gives `CF=0, OF=0, ZF=1, SF=0, PF=1, AF=0`; `0 - 0x80000000` gives `res=0x80000000, CF=1, OF=1, ZF=0, SF=1`. `emit_sub("0", &orig)` satisfies EVERY x86 `NEG` flag rule (including `CF = (orig != 0)` and `AF`) automatically!
6. **`Adc` / `Sbb`**:
   - Compute in width `size` (`1 | 2 | 4`) with input `cin = load i1, ptr %fl.cf, align 1`!
   - **CRITICAL EDGE CASE:** When `rhs == -1` (all-ones, e.g. `0xFFFFFFFF` for 32-bit) and `cin == 1`, `rhs + cin` wraps to `0`! You MUST use two-step overflow intrinsics or wider `i64` arithmetic so `CF`, `OF`, AND `AF` are 100% exact even when `rhs == 0xFF/0xFFFF/0xFFFFFFFF` and `cin == 1`!
     - Exact two-step formula for **`Adc`**:
       1. `(t1, c1) = uadd.with.overflow(lhs, rhs)` and `(_, o1) = sadd.with.overflow(lhs, rhs)`
       2. `cin_ty = zext i1 cin to {ty}`
       3. `(res, c2) = uadd.with.overflow(t1, cin_ty)` and `(_, o2) = sadd.with.overflow(t1, cin_ty)`
       4. `cf = or i1 c1, c2`, `of = xor i1 o1, o2` *(check: for `0x7fffffff + 0x7fffffff + 1`: `o1=1, t1=0xfffffffe, o2=0 -> of=1`; for `0x80000000 + 0x7fffffff + 1`: `o1=0, t1=0xffffffff, o2=0 -> of=0`; for `0x7fffffff + 0 + 1`: `o1=0, t1=0x7fffffff, o2=1 -> of=1`; for `0x80000000 + 0x80000000 + 1`: `o1=1, t1=0, o2=0 -> of=1`; for `0x7fffffff + 0xffffffff + 1`: `o1=0, t1=0x7ffffffe, o2=0 -> of=0`! Even safer: verify `(lhs ^ res) & (rhs ^ res) < 0` on signed `iN`: for `Adc`, `of = icmp slt {ty} (and (xor lhs, res), (xor rhs, res)), 0` — that single formula works for ALL `cin ∈ {0, 1}` with zero edge cases!)*
       5. **`AF`**: `store_af(b, size, lhs, rhs, &res)` — note `(lhs ^ rhs ^ res) & 0x10` works identically for `Adc` and `Sbb`! (Verify: bit 4 of `res` = `lhs[4] ^ rhs[4] ^ carry_from_bit3`, so `lhs[4] ^ rhs[4] ^ res[4] == carry_from_bit3` regardless of `cin`!)
     - Exact formula for **`Sbb`**:
       1. `(t1, b1) = usub.with.overflow(lhs, rhs)`
       2. `(res, b2) = usub.with.overflow(t1, cin_ty)`
       3. `cf = or i1 b1, b2`
       4. `of = icmp slt {ty} (and (xor lhs, rhs), (xor lhs, res)), 0` (exact for ALL `cin ∈ {0, 1}`!)
       5. `store_zsp(b, size, &res)` and `store_af(b, size, lhs, rhs, &res)`.
7. **`Mul` / `Imul`**:
   - **1-operand `Mul` / `Imul`** (`insn.ops.len() == 1`):
     - `size = op_width(&insn.ops[0])`. Only `CF` and `OF` are updated (`ZF`/`SF`/`PF`/`AF` untouched).
     - `size == 1`: `AL * rm8 -> AX` (`write_reg(EAX, 2, &ax)`). **MUST NOT touch `EDX` or upper 16 bits of `EAX`!**
       - Unsigned `Mul`: `p16 = zext(al) * zext(rm8)`, `ovf = (p16 >> 8) != 0` (`icmp ugt i16 p16, 255`).
       - Signed `Imul`: `p16 = sext(al) * sext(rm8)`, `ovf = p16 != sext(trunc p16 to i8)`.
     - `size == 2`: `AX * rm16 -> DX:AX` (`write_reg(EAX, 2, lo)`, `write_reg(EDX, 2, hi)`).
       - Unsigned: `p32 = zext(ax) * zext(rm16)`, `ovf = hi != 0`.
       - Signed: `p32 = sext(ax) * sext(rm16)`, `ovf = p32 != sext(lo)`.
     - `size == 4`: `EAX * rm32 -> EDX:EAX` (`store_reg32(EAX, lo)`, `store_reg32(EDX, hi)`).
       - Unsigned: `p64 = zext(eax) * zext(rm32)`, `ovf = hi != 0`.
       - Signed: `p64 = sext(eax) * sext(rm32)`, `ovf = p64 != sext(lo)`.
     - Store `ovf` to both `%fl.cf` and `%fl.of`.
   - **2-operand & 3-operand `Imul`** (`insn.ops.len() >= 2`):
     - If `ops.len() == 3`: `left = ops[1]`, `right = ops[2]`, `dst = ops[0]`.
     - If `ops.len() == 2`: `left = ops[0]`, `right = ops[1]`, `dst = ops[0]`.
     - `size = op_width(dst)` (`2 | 4`).
     - Compute widened signed product (`i32` for `size=2`, `i64` for `size=4`), truncate to `res` (`i16` or `i32`), `ovf = wide != sext(res)`.
     - Store `ovf` to `%fl.cf` and `%fl.of`. For `size == 4`, also call `flags::store_zsp(b, 4, &res)` (matches our differential test suite). Write `res` to `dst`.
8. **`Div` / `Idiv`** (8/16/32-bit, lowered directly in LLVM IR — zero `cpu->regs[]` spill on fast path!):
   - `size = op_width(&insn.ops[0])`. Read divisor `d` at `size`.
   - **CRITICAL:** If `d == 0` OR signed `INT_MIN / -1` OR quotient does not fit in destination width, branch to a trap block calling `b.emit_trap(abi::TRAP_DIV_ERROR, va)` **WITHOUT modifying `EAX` or `EDX`**!
   - Remember: after `b.emit_trap(...)` in the trap block, `b.label(&ok_lbl)` continues the normal block! Do NOT leave `b.terminated = true` at the end of `lower_div`!
   - Exact widths:
     - `Div 8`: `num = zext(read_reg(EAX, 2)) to i32`, `d32 = zext(d) to i32`, trap if `d32 == 0`, `q = udiv i32 num, d32`, trap if `q > 255`, `r = urem i32 num, d32`, write `AL = trunc q to i8` and `AH = trunc r to i8` (or `AX = (r<<8)|q`). **Do NOT touch `EDX` or upper 16 bits of `EAX`!**
     - `Idiv 8`: `num = sext(read_reg(EAX, 2)) to i32`, `d32 = sext(d) to i32`, trap if `d32 == 0`, `q = sdiv i32 num, d32`, trap if `q < -128 || q > 127`, `r = srem i32 num, d32`, write `AL = q as i8`, `AH = r as i8`. (Note: in `i32`, `num` is `-32768..=32767`, so `num / -1` never overflows `i32`, and `32768 > 127` is caught cleanly by the range check!)
     - `Div 16`: `num = ((zext DX) << 16) | (zext AX)` in `i64` (or `i32`), `d64 = zext(d) to i64`, trap if `d64 == 0`, `q = udiv`, trap if `q > 65535`, `r = urem`, `write_reg(EAX, 2, q)`, `write_reg(EDX, 2, r)`.
     - `Idiv 16`: `num32 = ((zext DX) << 16) | (zext AX)` in `i32`, `num64 = sext i32 num32 to i64`, `d64 = sext i16 d to i64`, trap if `d64 == 0`, `q = sdiv i64 num64, d64`, trap if `q < -32768 || q > 32767`, `r = srem i64 num64, d64`, `write_reg(EAX, 2, trunc q)`, `write_reg(EDX, 2, trunc r)`. (Widening to `i64` avoids `INT32_MIN / -1` LLVM UB completely!)
     - `Div 32`: `num64 = ((zext EDX) << 32) | (zext EAX)` in `i64`, `d64 = zext d to i64`, trap if `d64 == 0`, `q = udiv i64 num64, d64`, trap if `q > 0xFFFFFFFF`, `r = urem i64 num64, d64`, `store_reg32(EAX, trunc q)`, `store_reg32(EDX, trunc r)`.
     - `Idiv 32`: `num64 = ((zext EDX) << 32) | (zext EAX)` in `i64`, `d64 = sext d to i64`, trap if `d64 == 0 || (num64 == i64::MIN && d64 == -1)` (check BEFORE `sdiv` to prevent LLVM UB/SIGFPE!), `q = sdiv i64 num64, d64`, trap if `q < -2147483648 || q > 2147483647`, `r = srem i64 num64, d64`, `store_reg32(EAX, trunc q)`, `store_reg32(EDX, trunc r)`.
9. **`Cwde` / `Cdq`**:
   - `Cwde`: `ax = read_reg(EAX, 2)`, `eax = sext i16 ax to i32`, `store_reg32(EAX, &eax)`.
   - `Cdq`: `eax = load_reg32(EAX)`, `edx = ashr i32 eax, 31`, `store_reg32(EDX, &edx)`.
10. **`Xadd`**:
    - `size = op_width(&insn.ops[0])`. If `ops[0]` is `Mem`, compute its EA once!
    - Read `dst_val` from `ops[0]` and `src_val` from `ops[1]`.
    - `sum = flags::emit_add(b, size, &dst_val, &src_val)`.
    - Write `dst_val` to `ops[1]` and `sum` to `ops[0]`. (Note order: if `ops[0]` and `ops[1]` are the same reg, e.g. `xadd eax, eax`, write `src` first then `dst` so `dst` ends up holding `sum`!)
11. **`Cmpxchg`**:
    - `size = op_width(&insn.ops[0])`. If `ops[0]` is `Mem`, compute its EA once!
    - `acc = b.read_reg(abi::EAX, size)`, `dst_val = read(ops[0])`, `src_val = b.read_operand(&insn.ops[1], size, va)`.
    - Compute full CMP flags: `let _ = flags::emit_sub(b, size, &acc, &dst_val);` (sets `ZF = (acc == dst_val)` plus `CF`/`OF`/`SF`/`PF`/`AF`!).
    - Branch on `eq = icmp eq {ty} {acc}, {dst_val}`:
      - If equal: write `src_val` to `ops[0]` (leaving accumulator unchanged).
      - If not equal: `b.write_reg(abi::EAX, size, &dst_val)` (leaving `ops[0]` unchanged).
12. **`Xlat`**:
    - Decoder puts `ops = [Operand::Mem(MemOp { base: 3, fs, .. }), Operand::Imm(16 | 32)]`.
    - `al_z = zext i8 (b.read_reg(abi::EAX, 1)) to i32`.
    - `ebx = b.load_reg32(abi::EBX)`.
    - If `matches!(insn.ops.get(1), Some(Operand::Imm(16)))`:
      `addr = and i32 (add i32 (and i32 ebx, 65535), al_z), 65535` (16-bit `BX + AL` wrap!).
    - Else:
      `addr = add i32 ebx, al_z`.
    - If `matches!(insn.ops.first(), Some(Operand::Mem(m)) if m.fs)`:
      `teb = b.load_cpu_reg(abi::TEB_BASE)`, `addr = add i32 teb, addr`.
    - `val = b.load_mem(&addr, 1, va)`, `b.write_reg(abi::EAX, 1, &val)`. Flags untouched.
13. **`Pushad` / `Popad`**:
    - `Pushad`: capture `orig_esp = b.load_reg32(abi::ESP)` BEFORE pushing! Push in exact order: `EAX, ECX, EDX, EBX, orig_esp, EBP, ESI, EDI`.
    - `Popad`: pop in exact reverse order: `EDI, ESI, EBP`, pop & **discard** saved ESP (`let _ = b.pop32(va)`), `EBX, EDX, ECX, EAX`.
14. **`Pushf` / `Popf`**:
    - 16-bit form when `matches!(insn.ops.first(), Some(Operand::Imm(2)))`.
    - `Pushf`: `ef = flags::pack_eflags(b)`. If 16-bit: `ef16 = trunc i32 ef to i16`, `b.push16(&ef16, va)`. Else: `b.push32(&ef, va)`.
    - `Popf`:
      - If 16-bit (`popfw`): `lo16 = b.pop16(va)`, `lo32 = zext i16 lo16 to i32`, `cur = flags::pack_eflags(b)`, `hi = and i32 cur, -65536` (`0xFFFF0000`), `merged = or i32 hi, lo32`, `flags::unpack_eflags(b, &merged)`.
      - Else (`popfd`): `ef = b.pop32(va)`, `flags::unpack_eflags(b, &ef)`.

---

## 6. Hard Quality Gates (Zero Tolerance)

- **LLVM 16 Opaque Pointers Only:** Use `ptr`, NEVER `i8*`/`i32*`.
- **Valid SSA & CFG:** Every basic block ends with a terminator; no instruction after a terminator; no `i64::MIN / -1` UB; every `tmp()` defined before use and dominates all uses.
- **Zero Clippy Warnings:** Must compile cleanly under `cargo clippy --workspace --all-targets -- -D warnings`.
- **No `unsafe`, no external crates, no `unwrap()` panics on valid decoded x86.**

---

## 7. Required Report Format (`docs/briefs/reports/m2_batch1_alu_data_report.md`)

After the Rust code block, output a ` ```markdown ... ``` ` block formatted for `docs/briefs/reports/m2_batch1_alu_data_report.md` containing:
1. **Coverage Summary Table:** Every mnemonic handled (21/21), supported widths (`8/16/32`), operand forms, and flags updated/preserved.
2. **Design Decisions:** Key IR lowering choices (e.g., `Adc`/`Sbb` overflow/AF formulation, `Div`/`Idiv` `#DE` trap ordering, `Xchg`/`Xadd`/`Cmpxchg` single-EA caching, `Popfw` upper-bit preservation).
3. **Findings & Edge Cases:** Any subtle x86-32 semantics, LLVM 16 SSA/dominance/CFG invariants, or decoder quirks encountered.
4. **Assumptions & Verification Checklist:** Exact items the Lead Agent should double-check during review and on `sims-arm64` (`llvm-as-16` / `opt-16 -passes=verify` / `diff_tests_core`).
