# DeepSeek Task Brief — M2 Batch 2: x86-32 Shifts, Rotates, Bit Ops, Strings & Misc LLVM 16 Lowerer (`lower_bits_strings.rs`)

> **Parallel Execution Ready:** This brief is 100% self-contained and has zero dependencies on Batches 1, 3–5.
> **Target Drop-In File:** `crates/compiler/src/llvm_backend/lower_bits_strings.rs`

---

## 1. Your Deliverables (2 Outputs Required)

Produce **two clearly separated outputs**:

1. **Drop-in Rust File (`crates/compiler/src/llvm_backend/lower_bits_strings.rs`):**
   Complete, drop-in Rust source implementing:
   ```rust
   pub fn lower_bits_strings_insn(
       b: &mut FnBuilder,
       insn: &Insn,
       block_index: &HashMap<u32, usize>,
   ) -> bool
   ```
   Return `true` for every mnemonic listed in §2 (and `false` for all other `Mnem` variants), inside a single ` ```rust ... ``` ` code block.

2. **Brief Report Markdown (`docs/briefs/reports/m2_batch2_bits_shifts_strings_report.md`):**
   A concise, structured Markdown report inside a single ` ```markdown ... ``` ` code block (see §7 for required sections: decisions, findings, edge cases, assumptions, and verification data).

---

## 2. Exact Mnemonics You Must Implement (24 Mnemonics)

| Group | Mnemonics |
|---|---|
| Shifts | `Mnem::Shr`, `Mnem::Sar` *(note: `Shl` is already in `lower.rs` — return `false` for `Shl`)* |
| Rotates | `Mnem::Rol`, `Mnem::Ror`, `Mnem::Rcl`, `Mnem::Rcr` |
| Double-Precision Shifts | `Mnem::Shld`, `Mnem::Shrd` |
| Bit Test / Modify | `Mnem::Bt`, `Mnem::Bts`, `Mnem::Btr`, `Mnem::Btc` |
| Bit Scan | `Mnem::Bsf`, `Mnem::Bsr` |
| Conditional Byte / Loop | `Mnem::Setcc`, `Mnem::Jcxz` |
| String Instructions (incl. `REP`/`REPE`/`REPNE`) | `Mnem::Movs`, `Mnem::Stos`, `Mnem::Lods`, `Mnem::Scas`, `Mnem::Cmps` |
| CPU Info / Timestamp | `Mnem::Cpuid`, `Mnem::Rdtsc` |

---

## 3. Exact Available Types & APIs (Do NOT Invent New Methods)

### 3.1 `crate::x86::types`
```rust
pub type Reg = u8; // 0=EAX,1=ECX,2=EDX,3=EBX,4=ESP,5=EBP,6=ESI,7=EDI
pub type MemSize = u8; // 1 | 2 | 4
pub struct MemOp { pub base: i8, pub index: i8, pub scale: u8, pub disp: i32, pub size: MemSize, pub fs: bool }
pub enum Operand { Reg { r: Reg, size: MemSize }, Mem(MemOp), Imm(i32), St(i32) }
pub enum Rep { None = 0, WhileEqual = 1, WhileNotEqual = 2 }
pub struct Insn { pub va: u32, pub size: u32, pub mnem: Mnem, pub ops: Vec<Operand>, pub cc: Option<u8>, pub rel: Option<u32>, pub rep: Rep, pub flags: FlagFx, pub switch_targets: Vec<u32> }
```

### 3.2 `crate::llvm_backend::abi`
```rust
pub const TRAP_CALL_FALLTHROUGH: u32 = 5;
pub const EAX: u8 = 0; pub const ECX: u8 = 1; pub const EDX: u8 = 2; pub const EBX: u8 = 3;
pub const ESP: u8 = 4; pub const EBP: u8 = 5; pub const ESI: u8 = 6; pub const EDI: u8 = 7;
```

### 3.3 `crate::llvm_backend::ir`
```rust
pub fn int_ty(size: u8) -> &'static str; // 1->"i8", 2->"i16", 4->"i32"
pub fn op_width(op: &Operand) -> u8;

impl FnBuilder {
    pub terminated: bool;
    pub fn tmp(&mut self) -> String;
    pub fn lbl(&mut self, prefix: &str) -> String;
    pub fn line(&mut self, s: &str);
    pub fn label(&mut self, name: &str); // sets terminated = false
    pub fn load_reg32(&mut self, r: u8) -> String;
    pub fn store_reg32(&mut self, r: u8, val: &str);
    pub fn read_reg(&mut self, r: u8, size: u8) -> String;
    pub fn write_reg(&mut self, r: u8, size: u8, val: &str);
    pub fn emit_ea(&mut self, m: &MemOp) -> String;
    pub fn load_mem(&mut self, va: &str, size: u8, insn_va: u32) -> String;
    pub fn store_mem(&mut self, va: &str, size: u8, val: &str, insn_va: u32);
    pub fn read_operand(&mut self, op: &Operand, size: u8, insn_va: u32) -> String;
    pub fn write_operand(&mut self, op: &Operand, size: u8, val: &str, insn_va: u32);
    pub fn spill_gprs_to_cpu(&mut self);
    pub fn reload_gprs_from_cpu(&mut self);
    pub fn emit_trap(&mut self, code: u32, va: u32);
}
```
Entry-block flag `alloca`s: `%fl.cf`, `%fl.zf`, `%fl.sf`, `%fl.of`, `%fl.af`, `%fl.df` (`i1`, `align 1`), `%fl.pf_byte` (`i8`, `align 1`).

Declared LLVM intrinsics available in every shard:
- `@llvm.fshl.i8(i8, i8, i8)`, `@llvm.fshl.i16(i16, i16, i16)`, `@llvm.fshl.i32(i32, i32, i32)`
- `@llvm.fshr.i8(i8, i8, i8)`, `@llvm.fshr.i16(i16, i16, i16)`, `@llvm.fshr.i32(i32, i32, i32)`
- `@llvm.cttz.i16(i16, i1 immarg)`, `@llvm.cttz.i32(i32, i1 immarg)`
- `@llvm.ctlz.i16(i16, i1 immarg)`, `@llvm.ctlz.i32(i32, i1 immarg)`

Declared C runtime helper:
- `declare hidden void @rt_cpu_helper(ptr, ptr, i32)` (`id=9` = `RDTSC`, `id=10` = `CPUID`)

### 3.4 `crate::llvm_backend::flags`
```rust
pub fn store_zsp(b: &mut FnBuilder, size: u8, res: &str);
pub fn emit_sub(b: &mut FnBuilder, size: u8, lhs: &str, rhs: &str) -> String;
pub fn emit_cc(b: &mut FnBuilder, cc: u8) -> String; // i1
```

---

## 4. Working Reference Example (Exact `SHL` Pattern from `flags.rs`)

```rust
// Exact x86 SHL with (count & 31) masking, zero-count flag preservation, and zero LLVM shift poison:
// Notice we widen to i32 (or guard shift amounts) so cnt >= 8 or cnt >= 16 NEVER produces LLVM poison!
let cnt32 = b.tmp();
let cnt = b.tmp();
let is_zero = b.tmp();
b.line(&format!("{cnt32} = zext i8 {raw_count_i8} to i32"));
b.line(&format!("{cnt} = and i32 {cnt32}, 31"));
b.line(&format!("{is_zero} = icmp eq i32 {cnt}, 0"));
// Branch on is_zero: when zero, skip ALL flag updates AND preserve operand!
```

---

## 5. Exact Architectural Semantics & Edge Cases (MUST Match 100%)

### 5.1 `Shr` & `Sar` (`size` in `1 | 2 | 4`)
- Read `val` (`ops[0]` at `size`) and `raw_cnt` (`ops[1]` at width `1`, i.e., `i8`).
- `cnt = (zext i8 raw_cnt to i32) & 31`.
- **CRITICAL ZERO-COUNT RULE:** If `cnt == 0`, preserve operand AND preserve ALL flags (`CF`, `OF`, `ZF`, `SF`, `PF`, `AF`) untouched! (Do NOT write memory if `cnt == 0`.)
- **CRITICAL POISON PREVENTION:** Never emit `lshr i8 %x, 8` or `ashr i16 %x, 20` (LLVM shifts with amount `>= bitwidth` produce `poison`!). Always widen to `i32` (zero-extend for `Shr`, sign-extend for `Sar`) — since `cnt` is `0..=31`, `lshr i32` and `ashr i32` are ALWAYS well-defined for every `size ∈ {1, 2, 4}`!
  - `Shr`:
    - `val32 = zext {ty} val to i32` (or `val` if `size == 4`)
    - `res32 = lshr i32 val32, cnt`, `res = trunc i32 res32 to {ty}`
    - Inside `cnt != 0` block:
      - `cf`: `((val32 >> (cnt - 1)) & 1) != 0` (always well-defined in `i32` since `cnt - 1` is `0..=30`, and gives `0` automatically when `cnt > bits` because `val32` was zero-extended!)
      - `of`: for `cnt == 1`, `OF = MSB(val)` (`icmp slt {ty} val, 0`). (When `cnt > 1`, `OF` is undefined on x86; storing `MSB(val)` or `false` is fine — to match exact Intel/legacy behavior: if `cnt == 1` set `OF = MSB(val)` else preserve `OF` or set `0` — wait: specifically for `cnt == 1`, `OF = MSB(val)`, and if `cnt > 1` preserve old `%fl.of`!)
      - `store_zsp(b, size, &res)`
      - Write `res` to `ops[0]`.
  - `Sar`:
    - `val32 = sext {ty} val to i32` (or `val` if `size == 4`)
    - `res32 = ashr i32 val32, cnt`, `res = trunc i32 res32 to {ty}`
    - Inside `cnt != 0` block:
      - `cf`: `((val32 >> (cnt - 1)) & 1) != 0` (using `ashr i32 val32, (cnt - 1)` — when `cnt > bits`, `ashr` of sign-extended `val32` naturally yields the sign bit, matching real x86 `SAR`!)
      - `of`: when `cnt == 1`, `OF = false` (always cleared for 1-bit `SAR`!).
      - `store_zsp(b, size, &res)`
      - Write `res` to `ops[0]`.

### 5.2 `Rol`, `Ror`, `Rcl`, `Rcr` (`size` in `1 | 2 | 4`)
- Read `val` (`ops[0]` at `size`) and `raw_cnt` (`ops[1]` at width `1`).
- `cnt = (zext i8 raw_cnt to i32) & 31`.
- **CRITICAL ZERO-COUNT RULE:** If `cnt == 0`, touch NOTHING (no operand write, no flag changes!).
- **CRITICAL FLAG PRESERVATION:** Rotates NEVER modify `ZF`, `SF`, `PF`, `AF`, or `DF`! Only `CF` (and `OF` when `cnt == 1`) change!
- **`Rol` / `Ror`**:
  - Use `@llvm.fshl.{ty}(val, val, eff)` / `@llvm.fshr.{ty}(val, val, eff)` where `eff = trunc (cnt & (bits - 1)) to {ty}`! (LLVM's `fshl`/`fshr` automatically reduces shift count mod `bitwidth`, so `eff = trunc cnt to {ty}` is ALWAYS poison-free!)
  - Inside `cnt != 0` block:
    - **`Rol`**: `res = fshl(val, val, cnt_ty)`. `CF = (res & 1) != 0` (LSB of result!). If `cnt == 1`, `OF = (MSB(res) ^ CF)` (else for `size == 4` set `OF = false`, or keep `OF` for narrow `size < 4`).
    - **`Ror`**: `res = fshr(val, val, cnt_ty)`. `CF = MSB(res)` (`icmp slt {ty} res, 0`). If `cnt == 1`, `OF = (MSB(res) ^ bit_{bits-2}(res))` (else for `size == 4` set `OF = false`).
- **`Rcl` / `Rcr`** (rotate through `CF`, period = `bits + 1` = `9`, `17`, or `33`!):
  - Inside `cnt != 0` block:
    - Simple exact bounded LLVM IR loop (or `i64` arithmetic with `urem` by `bits + 1` — wait: a tight loop running `c = cnt % (bits + 1)` iterations or direct `i64` bit-packing of `(cf << bits) | val` is super clean!).
    - **Verify exact `i64` closed-form (ZERO loop needed, compiles to 4 ARM64 instructions!):**
      - Let `period = bits + 1` (`9`, `17`, or `33`).
      - `c = urem i32 cnt, period` (so `c ∈ 0..=bits`).
      - Notice: if `cnt != 0` and `c == 0` (e.g. `rcl al, 9` or `rcl al, 18` or `rcl ax, 17`), the `(bits+1)`-bit ring returns to its exact original `(val, cf)`!
      - Pack the `(bits + 1)`-bit state in `i64`:
        - `cur_cf64 = zext i1 (load %fl.cf) to i64`
        - `v64 = zext {ty} val to i64`
        - **`Rcl`:** bit `bits` is `CF`, bits `bits-1..0` are `val`: `wide = (cur_cf64 << bits) | v64`. Rotating left by `c` in `period` bits:
          `hi = shl i64 wide, c64`
          `lo = lshr i64 wide, (period - c64)` (guard `c == 0` via `select` so `lshr` never shifts by `period` when `c == 0` -> just use `c == 0 ? wide : (hi | lo)`!)
          `rot = select (c == 0), wide, (hi | lo)`
          `new_res = trunc i64 rot to {ty}`
          `new_cf = ((rot >> bits) & 1) != 0`
        - **`Rcr`:** bit `bits` is `CF`, bits `bits-1..0` are `val`: `wide = (cur_cf64 << bits) | v64`. Rotating right by `c` in `period` bits:
          `lo = lshr i64 wide, c64`
          `hi = shl i64 wide, (period - c64)` (when `c == 0`, result is `wide`!)
          `rot = select (c == 0), wide, (lo | hi)`
          `new_res = trunc i64 rot to {ty}`
          `new_cf = ((rot >> bits) & 1) != 0`
      - Check `Rcl 8` with `val=0x95 (1001_0101), cf=1, cnt=1`:
        `wide = 1_1001_0101`. `hi = 11_0010_1010`, `lo = 1_1001_0101 >> 8 = 1`, `rot & 0x1FF = 1_0010_1011`: `new_res = 0x2B (0010_1011)`, `new_cf = 1`!
      - Check `Rcr 8` with `val=0x95 (1001_0101), cf=1, cnt=1`:
        `wide = 1_1001_0101`. `lo = 0_1100_1010`, `hi = (1_1001_0101 << 8)` -> bit 8 is old bit 0 = `1` -> `rot & 0x1FF = 1_1100_1010`: `new_res = 0xCA (1100_1010)`, `new_cf = 1`!
      - Check `Rcl 32` with `val=0x80000005, cf=0, cnt=1`:
        `wide = 0_80000005`. `hi = 1_0000000A`, `lo = 0`, `new_res = 0x0000000A`, `new_cf = 1`!
      - **OF when `cnt == 1`**:
        - `Rcl`: `OF = MSB(new_res) ^ new_cf`
        - `Rcr`: `OF = MSB(new_res) ^ bit_{bits-2}(new_res)`
        (When `cnt > 1`, preserve old `%fl.of`.)
      - Store `new_cf` to `%fl.cf`, write `new_res` to `ops[0]`.

### 5.3 `Shld` & `Shrd` (`ops[0]=dst`, `ops[1]=src`, `ops[2]=count`)
- `size = op_width(&insn.ops[0])` (`2 | 4`).
- Read `dst` (`ops[0]` at `size`), `src` (`ops[1]` at `size`), `raw_cnt` (`ops[2]` at `1`).
- `cnt = (zext i8 raw_cnt to i32) & 31`.
- If `cnt == 0`, touch NOTHING (no write, no flags)!
- Inside `cnt != 0` block:
  - For `size == 4`:
    - `rem = sub i32 32, cnt` (always `1..=31`, zero UB!)
    - `Shld`: `res = or (shl i32 dst, cnt), (lshr i32 src, rem)`; `cf = ((dst >> rem) & 1) != 0`
    - `Shrd`: `res = or (lshr i32 dst, cnt), (shl i32 src, rem)`; `cf = ((dst >> (cnt - 1)) & 1) != 0`
  - For `size == 2`:
    - Widen `dst` and `src` to `i32` (zero-extend). Note if `cnt <= 16`:
      - `Shld`: `wide = (zext dst << 16) | zext src`, `shifted = shl i32 wide, cnt`, `res16 = trunc (lshr shifted, 16) to i16`, `cf = ((wide >> (32 - cnt)) & 1) != 0`.
      - `Shrd`: `wide = (zext src << 16) | zext dst`, `shifted = lshr i32 wide, cnt`, `res16 = trunc shifted to i16`, `cf = ((wide >> (cnt - 1)) & 1) != 0`.
      (For `cnt > 16` on 16-bit, mask `cnt & 15` or shift in `i64`; using `i64` avoids any UB for all `cnt ∈ 1..=31`.)
  - Flags: store `cf` to `%fl.cf`; `store_zsp(b, size, &res)`; `store i1 false, ptr %fl.af, align 1`; `of = select (cnt == 1), (MSB(res) ^ MSB(dst)), false`; store `of` to `%fl.of`. Write `res` to `ops[0]`.

### 5.4 `Bt`, `Bts`, `Btr`, `Btc` (`ops[0]=dst`, `ops[1]=bit_index`)
- **ONLY `CF` is modified!** All other flags untouched!
- `size = op_width(&insn.ops[0])` (`2 | 4`). `bits = u32::from(size) * 8`.
- **CRITICAL x86 MEMORY+REG BIT-OFFSET WALK:**
  - If `ops[0]` is `Operand::Mem(m)` AND `ops[1]` is `Operand::Reg { .. }`:
    - Read `idx_raw = b.read_operand(&insn.ops[1], size, va)`, sign-extend to `i32` (`idx32`).
    - Compute arithmetic right shift for element offset:
      - `size == 4`: `elem_off = shl i32 (ashr i32 idx32, 5), 2`; `bit = and i32 idx32, 31`.
      - `size == 2`: `elem_off = shl i32 (ashr i32 idx32, 4), 1`; `bit = and i32 idx32, 15`.
    - `base_ea = b.emit_ea(m)`, `addr = add i32 base_ea, elem_off`.
    - `word = b.load_mem(&addr, size, va)`.
    - Extract bit: `bit_ty = trunc i32 bit to {ty}`, `cf = ((word >> bit_ty) & 1) != 0`, store `cf` to `%fl.cf`.
    - If `Bts`: `new_w = or word, (shl {ty} 1, bit_ty)` -> `store_mem(&addr, size, &new_w, va)`.
    - If `Btr`: `new_w = and word, (xor (shl {ty} 1, bit_ty), -1)` -> `store_mem`.
    - If `Btc`: `new_w = xor word, (shl {ty} 1, bit_ty)` -> `store_mem`.
  - Otherwise (`Reg` dst OR `Imm` bit index — NO memory offset walk!):
    - If `ops[0]` is `Mem(m)`, compute `ea = b.emit_ea(m)` once!
    - Read `word` at `size`, read `idx` at `size` (for `Imm`, `read_operand(&ops[1], size, va)`), mask `bit = and {ty} idx, (bits - 1)`.
    - Extract `cf = ((word >> bit) & 1) != 0`, store to `%fl.cf`.
    - Apply `Bts`/`Btr`/`Btc` and write back to `ops[0]` (using cached `ea` if `Mem`).

### 5.5 `Bsf` & `Bsr` (`ops[0]=dst`, `ops[1]=src`, `size` in `2 | 4`)
- Read `src = b.read_operand(&insn.ops[1], size, va)`.
- `is_zero = icmp eq {ty} src, 0`.
- `store i1 is_zero, ptr %fl.zf, align 1`.
- **CRITICAL RULE:** Branch on `is_zero`! When `src == 0`, do **NOT** modify `ops[0]`!
- In the non-zero branch:
  - `Bsf`: `idx = call {ty} @llvm.cttz.{ty}({ty} {src}, i1 true)`
  - `Bsr`: `lz = call {ty} @llvm.ctlz.{ty}({ty} {src}, i1 true)`, `idx = sub {ty} {bits - 1}, {lz}`
  - `b.write_operand(&insn.ops[0], size, &idx, va)`.

### 5.6 `Setcc` & `Jcxz`
- **`Setcc`**: `cc = insn.cc.expect("Setcc missing cc")`, `cond = flags::emit_cc(b, cc)`, `byte = zext i1 cond to i8`, `b.write_operand(&insn.ops[0], 1, &byte, va)`.
- **`Jcxz`**: `target = insn.rel.expect("Jcxz missing rel")`, `fallthrough = insn.va + insn.size`.
  - `ecx = b.load_reg32(abi::ECX)`, `is_zero = icmp eq i32 ecx, 0`.
  - Branch to `bb_{target:08x}` if `block_index.contains_key(&target)` (else trap block with `TRAP_CALL_FALLTHROUGH`), and to `bb_{fallthrough:08x}` if `block_index.contains_key(&fallthrough)` (else trap block). Set `b.terminated = true`.

### 5.7 String Instructions: `Movs`, `Stos`, `Lods`, `Scas`, `Cmps`
- Decoder sets `insn.ops = [Operand::Imm(width)]` where `width ∈ {1, 2, 4}`, and `insn.rep ∈ {Rep::None, Rep::WhileEqual, Rep::WhileNotEqual}`.
- Step delta from `%fl.df`:
  `df = load i1, ptr %fl.df, align 1`, `step = select i1 df, i32 -{width}, i32 {width}`.
- **When `insn.rep != Rep::None`:**
  - Emit a native LLVM IR loop:
    - `loop_hdr`: `ecx = load_reg32(ECX)`, `done = icmp eq i32 ecx, 0`, `br i1 done, label %str_done, label %str_body`.
    - **CRITICAL:** If initial `ECX == 0`, jump immediately to `%str_done` — ZERO memory accesses, ZERO register modifications, ZERO flag changes!
    - `str_body`: perform one iteration (load/store/compare, update `ESI`/`EDI` by `step`, decrement `ECX` and store back to `%reg.1`).
      - **CRITICAL FOR MID-REP OOB FAULTS:** Perform the memory load/store BEFORE updating `ESI`/`EDI`/`ECX` for the current iteration, so if iteration `k` faults on OOB (when `checked_memory == true`), iterations `0..k-1` have their `ESI`/`EDI`/`ECX` updates committed while iteration `k` does NOT advance them!
      - For `Movs`/`Stos`/`Lods`: branch unconditionally back to `%loop_hdr`.
      - For `Scas`/`Cmps`: after calling `flags::emit_sub(b, width, &lhs, &rhs)` and updating `ESI`/`EDI`/`ECX`, load `zf = load i1, ptr %fl.zf, align 1`:
        - `Rep::WhileEqual` (`REPE`): `br i1 zf, label %loop_hdr, label %str_done`
        - `Rep::WhileNotEqual` (`REPNE`): `br i1 zf, label %str_done, label %loop_hdr`
    - `str_done`: continues to next instruction (`b.terminated` is `false`!).
- **Single-iteration semantics (`Rep::None` or loop body):**
  - `Movs`: `v = load_mem(esi, width, va)`, `store_mem(edi, width, &v, va)`, `esi += step`, `edi += step`.
  - `Stos`: `v = read_reg(EAX, width)`, `store_mem(edi, width, &v, va)`, `edi += step`.
  - `Lods`: `v = load_mem(esi, width, va)`, `write_reg(EAX, width, &v)`, `esi += step`.
  - `Scas`: `acc = read_reg(EAX, width)`, `mval = load_mem(edi, width, va)`, `let _ = flags::emit_sub(b, width, &acc, &mval)`, `edi += step`.
  - `Cmps`: `lhs = load_mem(esi, width, va)`, `rhs = load_mem(edi, width, va)`, `let _ = flags::emit_sub(b, width, &lhs, &rhs)`, `esi += step`, `edi += step`.

### 5.8 `Cpuid` & `Rdtsc`
- `Cpuid`: `b.spill_gprs_to_cpu(); b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 10)"); b.reload_gprs_from_cpu();`
- `Rdtsc`: `b.spill_gprs_to_cpu(); b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 9)"); b.reload_gprs_from_cpu();`

---

## 6. Hard Quality Gates (Zero Tolerance)

- **LLVM 16 Opaque Pointers Only:** Use `ptr`, NEVER `i8*`/`i32*`.
- **Zero Poison/UB:** Never shift `iN` by `>= N`. Never pass `0` to `cttz`/`ctlz` with `is_zero_poison = true` without branching on `src != 0`.
- **Valid SSA & CFG:** Every block ends with a terminator; after any internal branch/loop, finish at a merge `b.label(&done_lbl)` (except `Jcxz` which sets `b.terminated = true`).
- **Zero Clippy Warnings:** Must compile cleanly under `cargo clippy --workspace --all-targets -- -D warnings`.

---

## 7. Required Report Format (`docs/briefs/reports/m2_batch2_bits_shifts_strings_report.md`)

After the Rust code block, output a ` ```markdown ... ``` ` block formatted for `docs/briefs/reports/m2_batch2_bits_shifts_strings_report.md` containing:
1. **Coverage Summary Table:** Every mnemonic handled (24/24), supported widths, `REP`/`REPE`/`REPNE` modes, and flags updated/preserved.
2. **Design Decisions:** Key IR lowering choices (e.g., poison-free shift widening, `Rcl`/`Rcr` `i64` closed-form vs loop, `Bt*` mem+reg signed bit-offset walk, native IR string loop structure & mid-REP OOB fault ordering).
3. **Findings & Edge Cases:** Zero-count flag preservation, `Bsf`/`Bsr` zero-source destination preservation, `Shld`/`Shrd` 16-bit vs 32-bit shift bounds, and LLVM CFG/terminator notes.
4. **Assumptions & Verification Checklist:** Exact items the Lead Agent should double-check during review and on `sims-arm64`.
