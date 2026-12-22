# DeepSeek Task Brief — M2 Batch 3: Complete x87 FPU LLVM 16 Lowerer (`lower_fpu.rs`)

> **Parallel Execution Ready:** This brief is 100% self-contained and has zero dependencies on Batches 1, 2, 4, 5.
> **Target Drop-In File:** `crates/compiler/src/llvm_backend/lower_fpu.rs`

---

## 1. Your Deliverables (2 Outputs Required)

Produce **two clearly separated outputs**:

1. **Drop-in Rust File (`crates/compiler/src/llvm_backend/lower_fpu.rs`):**
   Complete, drop-in Rust source implementing:
   ```rust
   pub fn lower_fpu_insn(b: &mut FnBuilder, insn: &Insn)
   ```
   This replaces the partial `M1` `lower_fpu_ref` in `lower.rs` and must cover **100% of all 463 distinct x87 FPU forms found in `Sims.exe` + full x87 architectural instructions** (`0xD8..=0xDF` memory & register forms), inside a single ` ```rust ... ``` ` code block.

2. **Brief Report Markdown (`docs/briefs/reports/m2_batch3_x87_fpu_report.md`):**
   A concise, structured Markdown report inside a single ` ```markdown ... ``` ` code block (see §7 for required sections: decisions, findings, edge cases, assumptions, and verification data).

---

## 2. How the x86 Decoder Encodes `Mnem::Fpu`

From `crates/compiler/src/x86/decode.rs`:
```rust
let raw = (i32::from(opcode[0]) << 8) | i32::from(opcode[1]);
let operand = if opcode[1] & 0xc0 == 0xc0 {
    Operand::St(i32::from(opcode[1] & 7))
} else {
    Operand::Mem(memory(decoded, 4, va)?)
};
// insn.ops = vec![Operand::Imm(raw), operand]
```
So:
- `raw = insn.ops[0]` as `u32` (16-bit `(esc << 8) | modrm`)
- `esc = ((raw >> 8) & 0xff) as u8` (`0xD8..=0xDF`)
- `modrm = (raw & 0xff) as u8`
- `reg_field = (modrm >> 3) & 7`
- If `modrm >= 0xC0`: `insn.ops[1]` is `Operand::St(i)` with `i = (modrm & 7) as i32`.
- Else: `insn.ops[1]` is `Operand::Mem(m)` (note `m.size` is always `4` from the decoder — **you MUST choose the actual memory width from `(esc, reg_field)`!**).

---

## 3. Exact Available Types, APIs & Declared Helpers (Do NOT Invent New Methods)

### 3.1 `crate::llvm_backend::abi`
```rust
pub const CONTROL_WORD_INIT: u32 = 0x027F;
pub const TRAP_UNREACHABLE: u32 = 1;
pub const EAX: u8 = 0;
pub const FP_TOP: u8 = 9;
pub const FP_STATUS: u8 = 10;
```

### 3.2 `crate::llvm_backend::ir::FnBuilder`
```rust
impl FnBuilder {
    pub fn tmp(&mut self) -> String;
    pub fn lbl(&mut self, prefix: &str) -> String;
    pub fn line(&mut self, s: &str);
    pub fn label(&mut self, name: &str);
    pub fn write_reg(&mut self, r: u8, size: u8, val: &str);
    pub fn load_cpu_reg(&mut self, idx: u8) -> String;        // i32 from cpu->regs[idx]
    pub fn store_cpu_reg(&mut self, idx: u8, val: &str);
    pub fn load_fp_reg(&mut self, slot_i32: &str) -> String;  // double from cpu->fp_regs[slot]
    pub fn store_fp_reg(&mut self, slot_i32: &str, val: &str);// stores double & marks fpu_dirty=1!
    pub fn load_fp_control(&mut self) -> String;              // i32 from cpu->fp_control
    pub fn store_fp_control(&mut self, val: &str);
    pub fn mark_fpu_dirty(&mut self);
    pub fn emit_ea(&mut self, m: &MemOp) -> String;           // i32 guest VA
    pub fn load_mem(&mut self, va: &str, size: u8, insn_va: u32) -> String;    // i8|i16|i32
    pub fn store_mem(&mut self, va: &str, size: u8, val: &str, insn_va: u32);  // i8|i16|i32
    pub fn load_mem_i64(&mut self, va: &str, insn_va: u32) -> String;          // i64
    pub fn store_mem_i64(&mut self, va: &str, val: &str, insn_va: u32);
    pub fn load_mem_f32(&mut self, va: &str, insn_va: u32) -> String;          // loads float, fpext to double!
    pub fn load_mem_f64(&mut self, va: &str, insn_va: u32) -> String;          // double
    pub fn store_mem_f32(&mut self, va: &str, val_f64: &str, insn_va: u32);    // fptrunc double->float, store
    pub fn store_mem_f64(&mut self, va: &str, val_f64: &str, insn_va: u32);    // double
    pub fn emit_trap(&mut self, code: u32, va: u32);
    pub fn emit_abort_check(&mut self); // after C memory helpers (when checked_memory is true)
}
```

### 3.3 Declared LLVM Intrinsics & C Runtime Helpers (Already Declared in Every Shard!)
```llvm
; LLVM intrinsics:
declare double @llvm.fabs.f64(double)
declare double @llvm.sqrt.f64(double)

; C runtime helpers in guest_rt.c (ALL already implemented and declared!):
declare hidden void @rt_cpu_helper(ptr, ptr, i32)
declare hidden double @rt_round_ctrl(double, i32)
declare hidden void @rt_fist_store16(ptr, ptr, i32)
declare hidden void @rt_fist_store32(ptr, ptr, i32)
declare hidden void @rt_fist_store64(ptr, ptr, i32)
declare hidden double @rt_m80_load(ptr, ptr, i32)
declare hidden void @rt_m80_store(ptr, ptr, i32, double)
declare hidden void @rt_fnsave(ptr, ptr, i32)
declare hidden void @rt_frstor(ptr, ptr, i32)
declare hidden void @rt_fnstenv(ptr, ptr, i32)
declare hidden void @rt_fldenv(ptr, ptr, i32)
declare hidden void @rt_fxam(ptr)
declare hidden void @rt_fprem(ptr, i32)
declare hidden void @rt_fscale(ptr)
```

---

## 4. Working Reference Helpers (From Verified `M1` `lower.rs`)

```rust
fn fpu_slot(b: &mut FnBuilder, i: i32) -> String {
    let top = b.load_cpu_reg(abi::FP_TOP);
    if i == 0 {
        let masked = b.tmp();
        b.line(&format!("{masked} = and i32 {top}, 7"));
        masked
    } else {
        let sum = b.tmp();
        let masked = b.tmp();
        b.line(&format!("{sum} = add i32 {top}, {i}"));
        b.line(&format!("{masked} = and i32 {sum}, 7"));
        masked
    }
}

fn fpu_push(b: &mut FnBuilder, val_f64: &str) {
    let top = b.load_cpu_reg(abi::FP_TOP);
    let dec = b.tmp();
    let next = b.tmp();
    b.line(&format!("{dec} = sub i32 {top}, 1"));
    b.line(&format!("{next} = and i32 {dec}, 7"));
    b.store_cpu_reg(abi::FP_TOP, &next);
    b.store_fp_reg(&next, val_f64);
}

fn fpu_pop(b: &mut FnBuilder) {
    let top = b.load_cpu_reg(abi::FP_TOP);
    let inc = b.tmp();
    let next = b.tmp();
    b.line(&format!("{inc} = add i32 {top}, 1"));
    b.line(&format!("{next} = and i32 {inc}, 7"));
    b.store_cpu_reg(abi::FP_TOP, &next);
}

fn fpu_sw_word(b: &mut FnBuilder) -> String {
    // (FP_STATUS & 0xC7FF) | ((FP_TOP & 7) << 11)
    let st = b.load_cpu_reg(abi::FP_STATUS);
    let top = b.load_cpu_reg(abi::FP_TOP);
    let cleared = b.tmp();
    let top_m = b.tmp();
    let top_sh = b.tmp();
    let word32 = b.tmp();
    b.line(&format!("{cleared} = and i32 {st}, -14337")); // ~0x3800 = 0xFFFFC7FF
    b.line(&format!("{top_m} = and i32 {top}, 7"));
    b.line(&format!("{top_sh} = shl i32 {top_m}, 11"));
    b.line(&format!("{word32} = or i32 {cleared}, {top_sh}"));
    word32
}

fn fpu_compare(b: &mut FnBuilder, a: &str, rhs: &str) {
    // Clears C3/C2/C1/C0 (~0x4700 = -18177), sets:
    //   unordered -> 0x4500 (17664)
    //   a < rhs   -> 0x0100 (256)
    //   a == rhs  -> 0x4000 (16384)
    //   a > rhs   -> 0x0000
    let is_unord = b.tmp();
    let is_lt = b.tmp();
    let is_eq = b.tmp();
    let c_eq = b.tmp();
    let c_lt = b.tmp();
    let cc_bits = b.tmp();
    b.line(&format!("{is_unord} = fcmp uno double {a}, {rhs}"));
    b.line(&format!("{is_lt} = fcmp olt double {a}, {rhs}"));
    b.line(&format!("{is_eq} = fcmp oeq double {a}, {rhs}"));
    b.line(&format!("{c_eq} = select i1 {is_eq}, i32 16384, i32 0"));
    b.line(&format!("{c_lt} = select i1 {is_lt}, i32 256, i32 {c_eq}"));
    b.line(&format!("{cc_bits} = select i1 {is_unord}, i32 17664, i32 {c_lt}"));
    let old_st = b.load_cpu_reg(abi::FP_STATUS);
    let cleared = b.tmp();
    let new_st = b.tmp();
    b.line(&format!("{cleared} = and i32 {old_st}, -18177")); // ~0x4700
    b.line(&format!("{new_st} = or i32 {cleared}, {cc_bits}"));
    b.store_cpu_reg(abi::FP_STATUS, &new_st);
}
```
*(Notice `~0x4700 = -18177` clears C1 too, matching `rt_fcom` in the reference implementation!)*

---

## 5. Complete x87 Opcode Table (MUST Cover Every Single Form!)

### 5.1 Memory Forms (`modrm < 0xC0`, `Operand::Mem(m)`)
Compute `ea = b.emit_ea(m)`.

#### Arithmetic/Compare Rows: `0xD8` (f32), `0xDC` (f64), `0xDA` (i32), `0xDE` (i16)
Load `rhs: double`:
- `0xD8`: `b.load_mem_f32(&ea, va)`
- `0xDC`: `b.load_mem_f64(&ea, va)`
- `0xDA`: `raw = b.load_mem(&ea, 4, va)`, `sitofp i32 {raw} to double`
- `0xDE`: `raw = b.load_mem(&ea, 2, va)`, `sitofp i16 {raw} to double`

Then dispatch on `reg_field`:
- `0`: `ST(0) = fadd ST(0), rhs`
- `1`: `ST(0) = fmul ST(0), rhs`
- `2`: `fpu_compare(ST(0), rhs)`
- `3`: `fpu_compare(ST(0), rhs); fpu_pop()`
- `4`: `ST(0) = fsub ST(0), rhs`
- `5`: `ST(0) = fsub rhs, ST(0)` (`fsubr`)
- `6`: `ST(0) = fdiv ST(0), rhs`
- `7`: `ST(0) = fdiv rhs, ST(0)` (`fdivr`)

#### Row `0xD9` (m32 float / env / cw)
- `/0`: `fld m32` -> `v = load_mem_f32(&ea, va); fpu_push(&v)`
- `/2`: `fst m32` -> `store_mem_f32(&ea, ST(0), va)`
- `/3`: `fstp m32` -> `store_mem_f32(&ea, ST(0), va); fpu_pop()`
- `/4`: `fldenv` -> `call void @rt_fldenv(ptr %cpu, ptr %mem, i32 {ea}); b.emit_abort_check()`
- `/5`: `fldcw` -> `w16 = load_mem(&ea, 2, va); w32 = zext i16 w16 to i32; b.store_fp_control(&w32)`
- `/6`: `fnstenv` -> `call void @rt_fnstenv(ptr %cpu, ptr %mem, i32 {ea}); b.emit_abort_check()`
- `/7`: `fnstcw` -> `cw = b.load_fp_control(); w16 = trunc i32 cw to i16; b.store_mem(&ea, 2, &w16, va)`

#### Row `0xDB` (i32 int / m80 extended)
- `/0`: `fild m32` -> `raw = load_mem(&ea, 4, va); v = sitofp i32 raw to double; fpu_push(&v)`
- `/2`: `fist m32` -> `call void @rt_fist_store32(ptr %cpu, ptr %mem, i32 {ea}); b.emit_abort_check()`
- `/3`: `fistp m32` -> `call void @rt_fist_store32(ptr %cpu, ptr %mem, i32 {ea}); b.emit_abort_check(); fpu_pop()`
- `/5`: `fld m80` -> `v = call double @rt_m80_load(ptr %cpu, ptr %mem, i32 {ea}); b.emit_abort_check(); fpu_push(&v)`
- `/7`: `fstp m80` -> `v = load ST(0); call void @rt_m80_store(ptr %cpu, ptr %mem, i32 {ea}, double {v}); b.emit_abort_check(); fpu_pop()`

#### Row `0xDD` (m64 float / fnsave / frstor / fnstsw m16)
- `/0`: `fld m64` -> `v = load_mem_f64(&ea, va); fpu_push(&v)`
- `/2`: `fst m64` -> `store_mem_f64(&ea, ST(0), va)`
- `/3`: `fstp m64` -> `store_mem_f64(&ea, ST(0), va); fpu_pop()`
- `/4`: `frstor` -> `call void @rt_frstor(ptr %cpu, ptr %mem, i32 {ea}); b.emit_abort_check()`
- `/6`: `fnsave` -> `call void @rt_fnsave(ptr %cpu, ptr %mem, i32 {ea}); b.emit_abort_check()`
- `/7`: `fnstsw m16` -> `w32 = fpu_sw_word(b); w16 = trunc i32 w32 to i16; b.store_mem(&ea, 2, &w16, va)`

#### Row `0xDF` (i16 / i64 int)
- `/0`: `fild m16` -> `raw = load_mem(&ea, 2, va); v = sitofp i16 raw to double; fpu_push(&v)`
- `/2`: `fist m16` -> `call void @rt_fist_store16(ptr %cpu, ptr %mem, i32 {ea}); b.emit_abort_check()`
- `/3`: `fistp m16` -> `call void @rt_fist_store16(ptr %cpu, ptr %mem, i32 {ea}); b.emit_abort_check(); fpu_pop()`
- `/5`: `fild m64` -> `raw = load_mem_i64(&ea, va); v = sitofp i64 raw to double; fpu_push(&v)`
- `/7`: `fistp m64` -> `call void @rt_fist_store64(ptr %cpu, ptr %mem, i32 {ea}); b.emit_abort_check(); fpu_pop()`

### 5.2 Register Forms (`modrm >= 0xC0`, `Operand::St(i)`)

**CRITICAL INTEL ENCODING TRAP — DOUBLE CHECK `DC`/`DE` SUB/DIV ORDER!**
On x86, for `0xDC` (`st(i), st(0)`) and `0xDE` (`...p st(i), st(0)`):
- `reg_field == 4` (`DC E0..E7`, `DE E0..E7`) is **`FSUBR` / `FSUBRP`**: `ST(i) = ST(0) - ST(i)`!
- `reg_field == 5` (`DC E8..EF`, `DE E8..EF`) is **`FSUB` / `FSUBP`**: `ST(i) = ST(i) - ST(0)`!
- `reg_field == 6` (`DC F0..F7`, `DE F0..F7`) is **`FDIVR` / `FDIVRP`**: `ST(i) = ST(0) / ST(i)`!
- `reg_field == 7` (`DC F8..FF`, `DE F8..FF`) is **`FDIV` / `FDIVP`**: `ST(i) = ST(i) / ST(0)`!
*(Compare with `0xD8`: `/4` is `ST(0) - ST(i)`, `/5` is `ST(i) - ST(0)`, `/6` is `ST(0) / ST(i)`, `/7` is `ST(i) / ST(0)`!)*

Full register dispatch (`raw = ((esc as u32) << 8) | (modrm as u32)`):
- **`0xDED9`** (`fcompp`) and **`0xDAE9`** (`fucompp`): `fpu_compare(ST(0), ST(1)); fpu_pop(); fpu_pop();`
- **Group `raw & 0xFFF8`:**
  - `0xD9C0`: `fld st(i)` -> load `ST(i)` BEFORE pushing, then `fpu_push(v)`!
  - `0xD9C8`: `fxch st(i)` -> load `ST(0)` and `ST(i)`, store swapped!
  - `0xD9D0` (`fnop`) | `0xDDC0` (`ffree st(i)`): no-op!
  - `0xDDD0`: `fst st(i)` -> `ST(i) = ST(0)`
  - `0xD9D8` | `0xDDD8`: `fstp st(i)` -> `ST(i) = ST(0); fpu_pop()`
  - `0xD8D0` | `0xDCD0` | `0xDDE0`: `fcom`/`fucom st(i)` -> `fpu_compare(ST(0), ST(i))`
  - `0xD8D8` | `0xDCD8` | `0xDDE8`: `fcomp`/`fucomp st(i)` -> `fpu_compare(ST(0), ST(i)); fpu_pop()`
  - `0xD8C0..=0xD8F8`: `reg_field` `0` (`ST(0)+ST(i)`), `1` (`ST(0)*ST(i)`), `4` (`ST(0)-ST(i)`), `5` (`ST(i)-ST(0)`), `6` (`ST(0)/ST(i)`), `7` (`ST(i)/ST(0)`) -> store into `ST(0)`!
  - `0xDCC0..=0xDCF8`: `reg_field` `0` (`ST(i)+ST(0)`), `1` (`ST(i)*ST(0)`), `4` (`ST(0)-ST(i)`), `5` (`ST(i)-ST(0)`), `6` (`ST(0)/ST(i)`), `7` (`ST(i)/ST(0)`) -> store into `ST(i)`!
  - `0xDEC0..=0xDEF8`:
    - `0`: `ST(i) = ST(i) + ST(0); fpu_pop()`
    - `1`: `ST(i) = ST(i) * ST(0); fpu_pop()`
    - `2`: `fpu_compare(ST(0), ST(i))`
    - `3`: `fpu_compare(ST(0), ST(i)); fpu_pop()`
    - `4`: `ST(i) = ST(0) - ST(i); fpu_pop()`
    - `5`: `ST(i) = ST(i) - ST(0); fpu_pop()`
    - `6`: `ST(i) = ST(0) / ST(i); fpu_pop()`
    - `7`: `ST(i) = ST(i) / ST(0); fpu_pop()`
- **Exact `raw` opcodes:**
  - `0xD9E0` (`fchs`): `ST(0) = fneg double ST(0)`
  - `0xD9E1` (`fabs`): `ST(0) = call double @llvm.fabs.f64(double ST(0))`
  - `0xD9E4` (`ftst`): `fpu_compare(ST(0), "0.0")`
  - `0xD9E5` (`fxam`): `call void @rt_fxam(ptr %cpu)`
  - `0xD9E8` (`fld1`): `fpu_push("1.0")`
  - `0xD9E9` (`fldl2t`): `fpu_push(hex_f64(3.32192809488736234787031942948939018_f64))`
  - `0xD9EA` (`fldl2e`): `fpu_push(hex_f64(1.44269504088896340735992468100189214_f64))`
  - `0xD9EB` (`fldpi`): `fpu_push(hex_f64(std::f64::consts::PI))`
  - `0xD9EC` (`fldlg2`): `fpu_push(hex_f64(0.301029995663981195213738894724493027_f64))`
  - `0xD9ED` (`fldln2`): `fpu_push(hex_f64(std::f64::consts::LN_2))`
  - `0xD9EE` (`fldz`): `fpu_push("0.0")`
    *(Note: Emit IEEE-754 double hex literals `format!("0x{:016X}", v.to_bits())` in LLVM IR — LLVM requires hex floats for exact non-decimal constants so `llvm-as-16` preserves every single ULP!)*
  - `0xD9F6` (`fdecstp`): decrement `FP_TOP` mod 8 (`(top - 1) & 7`), no value store!
  - `0xD9F7` (`fincstp`): `fpu_pop()` (`(top + 1) & 7`)!
  - `0xD9FA` (`fsqrt`): `ST(0) = call double @llvm.sqrt.f64(double ST(0))`
  - `0xD9FC` (`frndint`): `cw = b.load_fp_control(); r = call double @rt_round_ctrl(double ST(0), i32 cw); store ST(0) = r`
  - `0xD9FD` (`fscale`): `call void @rt_fscale(ptr %cpu)`
  - `0xD9F8` (`fprem`): `call void @rt_fprem(ptr %cpu, i32 0)`
  - `0xD9F5` (`fprem1`): `call void @rt_fprem(ptr %cpu, i32 1)`
  - Transcendentals via `call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 ID)`:
    - `0xD9F3` (`fpatan`): `1`
    - `0xD9F2` (`fptan`): `2`
    - `0xD9F1` (`fyl2x`): `3`
    - `0xD9F0` (`f2xm1`): `4`
    - `0xD9F9` (`fyl2xp1`): `5`
    - `0xD9FE` (`fsin`): `6`
    - `0xD9FF` (`fcos`): `7`
    - `0xD9FB` (`fsincos`): `8`
  - `0xDFE0` (`fnstsw ax`): `w32 = fpu_sw_word(b); ax = trunc i32 w32 to i16; b.write_reg(abi::EAX, 2, &ax)`
  - `0xDBE2` (`fnclex`): `st = load_cpu_reg(FP_STATUS); cleared = and i32 st, -33024` (`~0x80FF` = `0xFFFF7F00` = `-33024`? Check: `0x80FF = 33023`, `!(33023) = -33024`! Exact!) -> `store_cpu_reg(FP_STATUS, &cleared)`
  - `0xDBE3` (`fninit`): `store_cpu_reg(FP_TOP, "0"); store_cpu_reg(FP_STATUS, "0"); store_fp_control(&format!("{}", abi::CONTROL_WORD_INIT))`
  - **Bonus Pentium-Pro forms (optional/nice-to-have):** `0xDBE8..=0xDBEF` (`fucomi`), `0xDBF0..=0xDBF7` (`fcomi`), `0xDFE8..=0xDFEF` (`fucomip`), `0xDFF0..=0xDFF7` (`fcomip`) — compare `ST(0)` vs `ST(i)` directly into `%fl.zf`, `%fl.cf`, `%fl.pf_byte` (`0` for PF=1 on unordered, `1` for PF=0 on ordered) and clear `%fl.of`/`%fl.sf`/`%fl.af` (pop if `0xDF`).
  - Any unknown form: `b.emit_trap(abi::TRAP_UNREACHABLE, insn.va)`.

---

## 6. Hard Quality Gates (Zero Tolerance)

- **LLVM 16 Opaque Pointers Only:** Use `ptr`, NEVER `i8*`/`double*`.
- **Hex Float Literals:** For non-integer constants (`fldl2t`, `fldl2e`, `fldpi`, `fldlg2`, `fldln2`), use `format!("0x{:016X}", val.to_bits())` so `llvm-as-16` parses exact bit-identical IEEE 754 doubles!
- **Never Emit Invalid Float Constants:** Use `"0.0"`, `"1.0"`, or `"0x..."` — NEVER `"0"` or `"1"` for `double`.
- **Zero Clippy Warnings:** Must compile cleanly under `cargo clippy --workspace --all-targets -- -D warnings`.

---

## 7. Required Report Format (`docs/briefs/reports/m2_batch3_x87_fpu_report.md`)

After the Rust code block, output a ` ```markdown ... ``` ` block formatted for `docs/briefs/reports/m2_batch3_x87_fpu_report.md` containing:
1. **Opcode Coverage Matrix:** Every `(esc, reg_field)` memory form and every `0xD8..=0xDF` register form implemented (including whether optional `fcomi*`/`fucomi*` forms were included).
2. **Design Decisions:** Key lowering choices (e.g., inline LLVM IR vs `@rt_*` helper routing, `fpu_dirty` tracking, `emit_abort_check` placement, exact IEEE hex float constant encoding).
3. **Findings & Edge Cases:** Explicit confirmation of reversed `0xDC`/`0xDE` `fsub`/`fsubr`/`fdiv`/`fdivr` operand directions, `~0x4700` C0–C3 clearing, `~0x80FF` `fnclex` mask, `fld st(i)` load-before-push ordering, and `fstp` pop ordering.
4. **Assumptions & Verification Checklist:** Any unimplemented obscure x87 opcodes (if any trap via `TRAP_UNREACHABLE`) and exact verification focus points for `sims-arm64`.
