//! M2 Batch 2 — x86-32 shifts, rotates, double-precision shifts, bit test/modify,
//! bit scan, `SETcc`/`JCXZ`, string instructions (`REP`/`REPE`/`REPNE`), `CPUID`, `RDTSC`.
//!
//! Every path here is poison-free in LLVM 16:
//! - narrow (`i8`/`i16`) shifts are widened to `i32` (or `i64`) before shifting, so the shift
//!   amount is always strictly smaller than the value bit width;
//! - `@llvm.cttz`/`@llvm.ctlz` are only evaluated after an explicit `src != 0` branch;
//! - rotates use `@llvm.fshl`/`@llvm.fshr` (which take the count modulo the bit width) or an
//!   `i64` `(bits + 1)`-bit ring with bounded shift amounts.
//!
//! Flag-slot contract (entry-block allocas created by [`FnBuilder::begin_function`]):
//! `%fl.cf`, `%fl.zf`, `%fl.sf`, `%fl.of`, `%fl.af`, `%fl.df` (`i1`) and `%fl.pf_byte` (`i8`).

use crate::llvm_backend::abi;
use crate::llvm_backend::flags;
use crate::llvm_backend::ir::{int_ty, op_width, FnBuilder};
use crate::x86::types::{Insn, Mnem, Operand, Rep};
use std::collections::HashMap;

/// Lower a Batch 2 instruction. Returns `true` when `insn.mnem` is handled here.
pub fn lower_bits_strings_insn(
    b: &mut FnBuilder,
    insn: &Insn,
    block_index: &HashMap<u32, usize>,
) -> bool {
    match insn.mnem {
        Mnem::Shr => {
            lower_shift(b, insn, false);
            true
        }
        Mnem::Sar => {
            lower_shift(b, insn, true);
            true
        }
        Mnem::Rol | Mnem::Ror | Mnem::Rcl | Mnem::Rcr => {
            lower_rotate(b, insn, insn.mnem);
            true
        }
        Mnem::Shld => {
            lower_double_shift(b, insn, true);
            true
        }
        Mnem::Shrd => {
            lower_double_shift(b, insn, false);
            true
        }
        Mnem::Bt => {
            lower_bit_test(b, insn, BitOp::Test);
            true
        }
        Mnem::Bts => {
            lower_bit_test(b, insn, BitOp::Set);
            true
        }
        Mnem::Btr => {
            lower_bit_test(b, insn, BitOp::Reset);
            true
        }
        Mnem::Btc => {
            lower_bit_test(b, insn, BitOp::Complement);
            true
        }
        Mnem::Bsf => {
            lower_bit_scan(b, insn, true);
            true
        }
        Mnem::Bsr => {
            lower_bit_scan(b, insn, false);
            true
        }
        Mnem::Setcc => {
            let cc = insn.cc.expect("Setcc missing cc");
            let cond = flags::emit_cc(b, cc);
            let byte = b.tmp();
            b.line(&format!("{byte} = zext i1 {cond} to i8"));
            b.write_operand(&insn.ops[0], 1, &byte, insn.va);
            true
        }
        Mnem::Jcxz => {
            lower_jcxz(b, insn, block_index);
            true
        }
        Mnem::Movs | Mnem::Stos | Mnem::Lods | Mnem::Scas | Mnem::Cmps => {
            lower_string(b, insn);
            true
        }
        Mnem::Cpuid => {
            b.spill_gprs_to_cpu();
            b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 10)");
            b.reload_gprs_from_cpu();
            true
        }
        Mnem::Rdtsc => {
            b.spill_gprs_to_cpu();
            b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 9)");
            b.reload_gprs_from_cpu();
            true
        }
        // `Shl` lives in `lower.rs`/`flags::emit_shl`; everything else belongs to other batches.
        _ => false,
    }
}

// --- small shared helpers ---------------------------------------------------

fn load_flag(b: &mut FnBuilder, slot: &str) -> String {
    let t = b.tmp();
    b.line(&format!("{t} = load i1, ptr {slot}, align 1"));
    t
}

fn store_flag(b: &mut FnBuilder, slot: &str, val: &str) {
    b.line(&format!("store i1 {val}, ptr {slot}, align 1"));
}

/// `cnt = (zext i8 raw) & 31` plus the zero-count predicate used by every shift/rotate form.
fn masked_count(b: &mut FnBuilder, raw: &str) -> (String, String) {
    let cnt32 = b.tmp();
    let cnt = b.tmp();
    let is_zero = b.tmp();
    b.line(&format!("{cnt32} = zext i8 {raw} to i32"));
    b.line(&format!("{cnt} = and i32 {cnt32}, 31"));
    b.line(&format!("{is_zero} = icmp eq i32 {cnt}, 0"));
    (cnt, is_zero)
}

/// `msb = icmp slt {ty} v, 0`
fn sign_bit(b: &mut FnBuilder, ty: &str, v: &str) -> String {
    let t = b.tmp();
    b.line(&format!("{t} = icmp slt {ty} {v}, 0"));
    t
}

// --- SHR / SAR --------------------------------------------------------------

fn lower_shift(b: &mut FnBuilder, insn: &Insn, arithmetic: bool) {
    let size = op_width(&insn.ops[0]);
    let ty = int_ty(size);
    let va = insn.va;
    let val = b.read_operand(&insn.ops[0], size, va);
    let raw = b.read_operand(&insn.ops[1], 1, va);
    let (cnt, is_zero) = masked_count(b, &raw);

    // Widen to i32 so `cnt` (`0..=31`) can never exceed the shifted value width (no poison).
    let val32 = if size == 4 {
        val.clone()
    } else if arithmetic {
        let t = b.tmp();
        b.line(&format!("{t} = sext {ty} {val} to i32"));
        t
    } else {
        let t = b.tmp();
        b.line(&format!("{t} = zext {ty} {val} to i32"));
        t
    };
    let res32 = b.tmp();
    let op = if arithmetic { "ashr" } else { "lshr" };
    b.line(&format!("{res32} = {op} i32 {val32}, {cnt}"));
    let res = if size == 4 {
        res32
    } else {
        let t = b.tmp();
        b.line(&format!("{t} = trunc i32 {res32} to {ty}"));
        t
    };

    let upd = b.lbl("shift_fl");
    let done = b.lbl("shift_done");
    b.line(&format!("br i1 {is_zero}, label %{done}, label %{upd}"));

    b.label(&upd);
    // CF = bit (cnt - 1) of the widened value. `cnt - 1` is `0..=30`, so the i32 shift is safe;
    // zero-extension (SHR) / sign-extension (SAR) reproduces the x86 `cnt > size` behaviour.
    let c1 = b.tmp();
    let shifted = b.tmp();
    let low = b.tmp();
    let cf = b.tmp();
    b.line(&format!("{c1} = sub i32 {cnt}, 1"));
    b.line(&format!("{shifted} = {op} i32 {val32}, {c1}"));
    b.line(&format!("{low} = and i32 {shifted}, 1"));
    b.line(&format!("{cf} = icmp ne i32 {low}, 0"));
    store_flag(b, "%fl.cf", &cf);

    // OF: SHR sets OF = MSB(operand) only for a 1-bit count; SAR clears it. Otherwise preserve.
    let old_of = load_flag(b, "%fl.of");
    let is_one = b.tmp();
    b.line(&format!("{is_one} = icmp eq i32 {cnt}, 1"));
    let of = b.tmp();
    if arithmetic {
        b.line(&format!("{of} = select i1 {is_one}, i1 false, i1 {old_of}"));
    } else {
        let msb = sign_bit(b, ty, &val);
        b.line(&format!("{of} = select i1 {is_one}, i1 {msb}, i1 {old_of}"));
    }
    store_flag(b, "%fl.of", &of);

    flags::store_zsp(b, size, &res);
    b.write_operand(&insn.ops[0], size, &res, va);
    b.line(&format!("br label %{done}"));

    b.label(&done);
}

// --- ROL / ROR / RCL / RCR --------------------------------------------------

fn lower_rotate(b: &mut FnBuilder, insn: &Insn, mnem: Mnem) {
    let size = op_width(&insn.ops[0]);
    let ty = int_ty(size);
    let bits: u32 = u32::from(size) * 8;
    let va = insn.va;
    let val = b.read_operand(&insn.ops[0], size, va);
    let raw = b.read_operand(&insn.ops[1], 1, va);
    let (cnt, is_zero) = masked_count(b, &raw);

    let mut new_cf: Option<String> = None;
    let res = match mnem {
        Mnem::Rol | Mnem::Ror => {
            // `fshl`/`fshr` reduce the count modulo the bit width internally => poison-free.
            let eff = if size == 4 {
                cnt.clone()
            } else {
                let t = b.tmp();
                b.line(&format!("{t} = trunc i32 {cnt} to {ty}"));
                t
            };
            let r = b.tmp();
            let intr = if mnem == Mnem::Rol { "fshl" } else { "fshr" };
            b.line(&format!(
                "{r} = call {ty} @llvm.{intr}.{ty}({ty} {val}, {ty} {val}, {ty} {eff})"
            ));
            r
        }
        Mnem::Rcl | Mnem::Rcr => {
            // Closed-form rotate of the `(bits + 1)`-bit `(CF:val)` ring in i64.
            let period: u32 = bits + 1;
            let old_cf = load_flag(b, "%fl.cf");
            let cf64 = b.tmp();
            b.line(&format!("{cf64} = zext i1 {old_cf} to i64"));
            let v64 = b.tmp();
            b.line(&format!("{v64} = zext {ty} {val} to i64"));
            let cf_pos = b.tmp();
            b.line(&format!("{cf_pos} = shl i64 {cf64}, {bits}"));
            let wide = b.tmp();
            b.line(&format!("{wide} = or i64 {cf_pos}, {v64}"));

            let c = b.tmp();
            b.line(&format!("{c} = urem i32 {cnt}, {period}"));
            let c64 = b.tmp();
            b.line(&format!("{c64} = zext i32 {c} to i64"));
            let rest = b.tmp();
            b.line(&format!("{rest} = sub i64 {period}, {c64}"));
            let is_c0 = b.tmp();
            b.line(&format!("{is_c0} = icmp eq i32 {c}, 0"));

            let left_part = b.tmp();
            let right_part = b.tmp();
            let merged = b.tmp();
            if mnem == Mnem::Rcl {
                b.line(&format!("{left_part} = shl i64 {wide}, {c64}"));
                b.line(&format!("{right_part} = lshr i64 {wide}, {rest}"));
            } else {
                b.line(&format!("{left_part} = lshr i64 {wide}, {c64}"));
                b.line(&format!("{right_part} = shl i64 {wide}, {rest}"));
            }
            b.line(&format!("{merged} = or i64 {left_part}, {right_part}"));
            let rot_sel = b.tmp();
            b.line(&format!(
                "{rot_sel} = select i1 {is_c0}, i64 {wide}, i64 {merged}"
            ));
            // Keep only the ring bits: `rot` is the rotated `(bits + 1)`-bit state.
            let mask: u64 = (1u64 << period) - 1;
            let rot = b.tmp();
            b.line(&format!("{rot} = and i64 {rot_sel}, {mask}"));
            let r = b.tmp();
            b.line(&format!("{r} = trunc i64 {rot} to {ty}"));

            let cf_sh = b.tmp();
            let cf_bit = b.tmp();
            let cf = b.tmp();
            b.line(&format!("{cf_sh} = lshr i64 {rot}, {bits}"));
            b.line(&format!("{cf_bit} = and i64 {cf_sh}, 1"));
            b.line(&format!("{cf} = icmp ne i64 {cf_bit}, 0"));
            new_cf = Some(cf);
            r
        }
        _ => unreachable!(),
    };

    let upd = b.lbl("rot_fl");
    let done = b.lbl("rot_done");
    b.line(&format!("br i1 {is_zero}, label %{done}, label %{upd}"));

    b.label(&upd);
    let old_of = load_flag(b, "%fl.of");
    let is_one = b.tmp();
    b.line(&format!("{is_one} = icmp eq i32 {cnt}, 1"));
    let (cf, of) = match mnem {
        Mnem::Rol => {
            let low = b.tmp();
            let cf = b.tmp();
            let msb = sign_bit(b, ty, &res);
            let x = b.tmp();
            let of = b.tmp();
            b.line(&format!("{low} = and {ty} {res}, 1"));
            b.line(&format!("{cf} = icmp ne {ty} {low}, 0"));
            b.line(&format!("{x} = xor i1 {msb}, {cf}"));
            b.line(&format!("{of} = select i1 {is_one}, i1 {x}, i1 {old_of}"));
            (cf, of)
        }
        Mnem::Ror => {
            let cf = sign_bit(b, ty, &res);
            let sh = b.tmp();
            let bit = b.tmp();
            let b2 = b.tmp();
            let x = b.tmp();
            let of = b.tmp();
            b.line(&format!("{sh} = lshr {ty} {res}, {}", bits - 2));
            b.line(&format!("{bit} = and {ty} {sh}, 1"));
            b.line(&format!("{b2} = icmp ne {ty} {bit}, 0"));
            b.line(&format!("{x} = xor i1 {cf}, {b2}"));
            b.line(&format!("{of} = select i1 {is_one}, i1 {x}, i1 {old_of}"));
            (cf, of)
        }
        Mnem::Rcl => {
            let cf = new_cf.expect("Rcl missing CF");
            let msb = sign_bit(b, ty, &res);
            let x = b.tmp();
            let of = b.tmp();
            b.line(&format!("{x} = xor i1 {msb}, {cf}"));
            b.line(&format!("{of} = select i1 {is_one}, i1 {x}, i1 {old_of}"));
            (cf, of)
        }
        Mnem::Rcr => {
            let cf = new_cf.expect("Rcr missing CF");
            let msb = sign_bit(b, ty, &res);
            let sh = b.tmp();
            let bit = b.tmp();
            let b2 = b.tmp();
            let x = b.tmp();
            let of = b.tmp();
            b.line(&format!("{sh} = lshr {ty} {res}, {}", bits - 2));
            b.line(&format!("{bit} = and {ty} {sh}, 1"));
            b.line(&format!("{b2} = icmp ne {ty} {bit}, 0"));
            b.line(&format!("{x} = xor i1 {msb}, {b2}"));
            b.line(&format!("{of} = select i1 {is_one}, i1 {x}, i1 {old_of}"));
            (cf, of)
        }
        _ => unreachable!(),
    };
    // Rotates never touch ZF/SF/PF/AF/DF, only CF (and OF for a 1-bit count).
    store_flag(b, "%fl.cf", &cf);
    store_flag(b, "%fl.of", &of);
    b.write_operand(&insn.ops[0], size, &res, va);
    b.line(&format!("br label %{done}"));

    b.label(&done);
}

// --- SHLD / SHRD ------------------------------------------------------------

fn lower_double_shift(b: &mut FnBuilder, insn: &Insn, left: bool) {
    let size = op_width(&insn.ops[0]);
    let ty = int_ty(size);
    let bits: u32 = u32::from(size) * 8;
    let va = insn.va;
    let dst = b.read_operand(&insn.ops[0], size, va);
    let src = b.read_operand(&insn.ops[1], size, va);
    let raw = b.read_operand(&insn.ops[2], 1, va);
    let (cnt, is_zero) = masked_count(b, &raw);

    // 64-bit concatenation keeps every shift amount inside `1..=31` (or `33..=63`), so the
    // 16-bit forms never hit an out-of-range i16 shift even when `cnt > 16`.
    let dst64 = b.tmp();
    b.line(&format!("{dst64} = zext {ty} {dst} to i64"));
    let src64 = b.tmp();
    b.line(&format!("{src64} = zext {ty} {src} to i64"));
    let (high, low) = if left { (dst64, src64) } else { (src64, dst64) };
    let high_sh = b.tmp();
    b.line(&format!("{high_sh} = shl i64 {high}, {bits}"));
    let wide = b.tmp();
    b.line(&format!("{wide} = or i64 {high_sh}, {low}"));

    let cnt64 = b.tmp();
    b.line(&format!("{cnt64} = zext i32 {cnt} to i64"));
    let shifted = b.tmp();
    let opname = if left { "shl" } else { "lshr" };
    b.line(&format!("{shifted} = {opname} i64 {wide}, {cnt64}"));

    let res = if left {
        let hi_part = b.tmp();
        let t = b.tmp();
        b.line(&format!("{hi_part} = lshr i64 {shifted}, {bits}"));
        b.line(&format!("{t} = trunc i64 {hi_part} to {ty}"));
        t
    } else {
        let t = b.tmp();
        b.line(&format!("{t} = trunc i64 {shifted} to {ty}"));
        t
    };

    let upd = b.lbl("dshift_fl");
    let done = b.lbl("dshift_done");
    b.line(&format!("br i1 {is_zero}, label %{done}, label %{upd}"));

    b.label(&upd);
    // CF is evaluated only here, where `cnt >= 1`, so both shift amounts are always in range.
    let cf_pos = b.tmp();
    let cf_pos64 = b.tmp();
    let cf_sh = b.tmp();
    let cf_bit = b.tmp();
    let cf = b.tmp();
    if left {
        // Last bit shifted out of the destination: `2 * bits - cnt` (`1..=31` or `33..=63`).
        b.line(&format!("{cf_pos} = sub i32 {}, {cnt}", 2 * bits));
    } else {
        // Last bit shifted out of the destination: `cnt - 1` (`0..=30`).
        b.line(&format!("{cf_pos} = sub i32 {cnt}, 1"));
    }
    b.line(&format!("{cf_pos64} = zext i32 {cf_pos} to i64"));
    b.line(&format!("{cf_sh} = lshr i64 {wide}, {cf_pos64}"));
    b.line(&format!("{cf_bit} = and i64 {cf_sh}, 1"));
    b.line(&format!("{cf} = icmp ne i64 {cf_bit}, 0"));
    store_flag(b, "%fl.cf", &cf);

    flags::store_zsp(b, size, &res);
    b.line("store i1 false, ptr %fl.af, align 1");

    let is_one = b.tmp();
    let res_msb = sign_bit(b, ty, &res);
    let dst_msb = sign_bit(b, ty, &dst);
    let of_x = b.tmp();
    let of = b.tmp();
    b.line(&format!("{is_one} = icmp eq i32 {cnt}, 1"));
    b.line(&format!("{of_x} = xor i1 {res_msb}, {dst_msb}"));
    b.line(&format!("{of} = select i1 {is_one}, i1 {of_x}, i1 false"));
    store_flag(b, "%fl.of", &of);

    b.write_operand(&insn.ops[0], size, &res, va);
    b.line(&format!("br label %{done}"));

    b.label(&done);
}

// --- BT / BTS / BTR / BTC ---------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum BitOp {
    Test,
    Set,
    Reset,
    Complement,
}

fn lower_bit_test(b: &mut FnBuilder, insn: &Insn, op: BitOp) {
    let size = op_width(&insn.ops[0]);
    let ty = int_ty(size);
    let bits: u32 = u32::from(size) * 8;
    let mask_lit = bits - 1;
    let va = insn.va;

    // `bt [mem], reg` walks the bit string: signed bit index -> element offset + in-word bit.
    let mem_reg =
        matches!(insn.ops[0], Operand::Mem(_)) && matches!(insn.ops[1], Operand::Reg { .. });

    let (word, bit, mem_addr) = if mem_reg {
        let Operand::Mem(m) = &insn.ops[0] else {
            unreachable!()
        };
        let idx = b.read_operand(&insn.ops[1], size, va);
        let idx32 = if size == 4 {
            idx
        } else {
            let t = b.tmp();
            b.line(&format!("{t} = sext {ty} {idx} to i32"));
            t
        };
        let elem_shift = if size == 4 { 5u32 } else { 4u32 };
        let scale_shift = if size == 4 { 2u32 } else { 1u32 };
        let units = b.tmp();
        let off = b.tmp();
        b.line(&format!("{units} = ashr i32 {idx32}, {elem_shift}"));
        b.line(&format!("{off} = shl i32 {units}, {scale_shift}"));
        let base = b.emit_ea(m);
        let addr = b.tmp();
        b.line(&format!("{addr} = add i32 {base}, {off}"));
        let word = b.load_mem(&addr, size, va);
        let bit32 = b.tmp();
        b.line(&format!("{bit32} = and i32 {idx32}, {mask_lit}"));
        let bit = if size == 4 {
            bit32
        } else {
            let t = b.tmp();
            b.line(&format!("{t} = trunc i32 {bit32} to {ty}"));
            t
        };
        (word, bit, Some(addr))
    } else {
        let ea = match &insn.ops[0] {
            Operand::Mem(m) => Some(b.emit_ea(m)),
            _ => None,
        };
        let word = match &ea {
            Some(addr) => b.load_mem(addr, size, va),
            None => b.read_operand(&insn.ops[0], size, va),
        };
        let idx = b.read_operand(&insn.ops[1], size, va);
        let t = b.tmp();
        b.line(&format!("{t} = and {ty} {idx}, {mask_lit}"));
        (word, t, ea)
    };

    // Only CF is affected by BT/BTS/BTR/BTC.
    let shifted = b.tmp();
    let low = b.tmp();
    let cf = b.tmp();
    b.line(&format!("{shifted} = lshr {ty} {word}, {bit}"));
    b.line(&format!("{low} = and {ty} {shifted}, 1"));
    b.line(&format!("{cf} = icmp ne {ty} {low}, 0"));
    store_flag(b, "%fl.cf", &cf);

    if op != BitOp::Test {
        let one_bit = b.tmp();
        b.line(&format!("{one_bit} = shl {ty} 1, {bit}"));
        let new_word = match op {
            BitOp::Set => {
                let t = b.tmp();
                b.line(&format!("{t} = or {ty} {word}, {one_bit}"));
                t
            }
            BitOp::Reset => {
                let nmask = b.tmp();
                let t = b.tmp();
                b.line(&format!("{nmask} = xor {ty} {one_bit}, -1"));
                b.line(&format!("{t} = and {ty} {word}, {nmask}"));
                t
            }
            BitOp::Complement => {
                let t = b.tmp();
                b.line(&format!("{t} = xor {ty} {word}, {one_bit}"));
                t
            }
            BitOp::Test => unreachable!(),
        };
        match &mem_addr {
            Some(addr) => b.store_mem(addr, size, &new_word, va),
            None => b.write_operand(&insn.ops[0], size, &new_word, va),
        }
    }
}

// --- BSF / BSR --------------------------------------------------------------

fn lower_bit_scan(b: &mut FnBuilder, insn: &Insn, forward: bool) {
    let size = op_width(&insn.ops[0]);
    let ty = int_ty(size);
    let bits: u32 = u32::from(size) * 8;
    let va = insn.va;
    let src = b.read_operand(&insn.ops[1], size, va);

    let is_zero = b.tmp();
    b.line(&format!("{is_zero} = icmp eq {ty} {src}, 0"));
    store_flag(b, "%fl.zf", &is_zero);

    let nz = b.lbl("bs_nz");
    let done = b.lbl("bs_done");
    b.line(&format!("br i1 {is_zero}, label %{done}, label %{nz}"));

    b.label(&nz);
    // The zero source is excluded by the branch above, so `is_zero_poison = true` is safe.
    let idx = if forward {
        let t = b.tmp();
        b.line(&format!(
            "{t} = call {ty} @llvm.cttz.{ty}({ty} {src}, i1 true)"
        ));
        t
    } else {
        let lz = b.tmp();
        let t = b.tmp();
        b.line(&format!(
            "{lz} = call {ty} @llvm.ctlz.{ty}({ty} {src}, i1 true)"
        ));
        b.line(&format!("{t} = sub {ty} {}, {lz}", bits - 1));
        t
    };
    b.write_operand(&insn.ops[0], size, &idx, va);
    b.line(&format!("br label %{done}"));

    b.label(&done);
}

// --- JCXZ -------------------------------------------------------------------

fn lower_jcxz(b: &mut FnBuilder, insn: &Insn, block_index: &HashMap<u32, usize>) {
    let target = insn.rel.expect("Jcxz missing rel");
    let fallthrough = insn.va.wrapping_add(insn.size);

    let ecx = b.load_reg32(abi::ECX);
    let is_zero = b.tmp();
    b.line(&format!("{is_zero} = icmp eq i32 {ecx}, 0"));

    let have_taken = block_index.contains_key(&target);
    let have_fall = block_index.contains_key(&fallthrough);
    if have_taken && have_fall {
        b.line(&format!(
            "br i1 {is_zero}, label %bb_{target:08x}, label %bb_{fallthrough:08x}"
        ));
    } else {
        let taken_lbl = if have_taken {
            format!("bb_{target:08x}")
        } else {
            b.lbl("jcxz_trap_taken")
        };
        let next_lbl = if have_fall {
            format!("bb_{fallthrough:08x}")
        } else {
            b.lbl("jcxz_trap_next")
        };
        b.line(&format!(
            "br i1 {is_zero}, label %{taken_lbl}, label %{next_lbl}"
        ));
        if !have_taken {
            b.label(&taken_lbl);
            b.emit_trap(abi::TRAP_CALL_FALLTHROUGH, insn.va);
        }
        if !have_fall {
            b.label(&next_lbl);
            b.emit_trap(abi::TRAP_CALL_FALLTHROUGH, insn.va);
        }
    }
    b.terminated = true;
}

// --- String instructions ----------------------------------------------------

fn advance_index(b: &mut FnBuilder, r: u8, cur: &str, step: &str) {
    let next = b.tmp();
    b.line(&format!("{next} = add i32 {cur}, {step}"));
    b.store_reg32(r, &next);
}

fn lower_string(b: &mut FnBuilder, insn: &Insn) {
    let width = match insn.ops.first() {
        Some(Operand::Imm(w)) => *w as u8,
        _ => 4,
    };
    let va = insn.va;

    let df = b.tmp();
    b.line(&format!("{df} = load i1, ptr %fl.df, align 1"));
    let step = b.tmp();
    b.line(&format!(
        "{step} = select i1 {df}, i32 -{width}, i32 {width}"
    ));

    match insn.rep {
        Rep::None => string_iteration(b, insn, width, &step, va, None),
        rep => {
            let hdr = b.lbl("str_hdr");
            let body = b.lbl("str_body");
            let done = b.lbl("str_done");
            b.line(&format!("br label %{hdr}"));
            b.label(&hdr);
            // `ECX == 0` on entry => jump straight to `%str_done` (no memory/register/flag change).
            let ecx = b.load_reg32(abi::ECX);
            let is_zero = b.tmp();
            b.line(&format!("{is_zero} = icmp eq i32 {ecx}, 0"));
            b.line(&format!("br i1 {is_zero}, label %{done}, label %{body}"));
            b.label(&body);
            string_iteration(
                b,
                insn,
                width,
                &step,
                va,
                Some((hdr.as_str(), done.as_str(), rep)),
            );
            b.label(&done);
        }
    }
}

/// Emit exactly one string iteration. Memory accesses happen before `ESI`/`EDI`/`ECX` advance so
/// that an OOB fault in iteration `k` commits the state of iterations `0..k-1` only.
fn string_iteration(
    b: &mut FnBuilder,
    insn: &Insn,
    width: u8,
    step: &str,
    va: u32,
    loop_ctx: Option<(&str, &str, Rep)>,
) {
    match insn.mnem {
        Mnem::Movs => {
            let esi = b.load_reg32(abi::ESI);
            let edi = b.load_reg32(abi::EDI);
            let v = b.load_mem(&esi, width, va);
            b.store_mem(&edi, width, &v, va);
            advance_index(b, abi::ESI, &esi, step);
            advance_index(b, abi::EDI, &edi, step);
        }
        Mnem::Stos => {
            let edi = b.load_reg32(abi::EDI);
            let v = b.read_reg(abi::EAX, width);
            b.store_mem(&edi, width, &v, va);
            advance_index(b, abi::EDI, &edi, step);
        }
        Mnem::Lods => {
            let esi = b.load_reg32(abi::ESI);
            let v = b.load_mem(&esi, width, va);
            b.write_reg(abi::EAX, width, &v);
            advance_index(b, abi::ESI, &esi, step);
        }
        Mnem::Scas => {
            let edi = b.load_reg32(abi::EDI);
            let acc = b.read_reg(abi::EAX, width);
            let mval = b.load_mem(&edi, width, va);
            let _ = flags::emit_sub(b, width, &acc, &mval);
            advance_index(b, abi::EDI, &edi, step);
        }
        Mnem::Cmps => {
            let esi = b.load_reg32(abi::ESI);
            let edi = b.load_reg32(abi::EDI);
            let lhs = b.load_mem(&esi, width, va);
            let rhs = b.load_mem(&edi, width, va);
            let _ = flags::emit_sub(b, width, &lhs, &rhs);
            advance_index(b, abi::ESI, &esi, step);
            advance_index(b, abi::EDI, &edi, step);
        }
        _ => unreachable!(),
    }

    let Some((hdr, done, rep)) = loop_ctx else {
        return;
    };

    // `ECX` is decremented after the memory accesses and index updates of this iteration.
    let ecx = b.load_reg32(abi::ECX);
    let dec = b.tmp();
    b.line(&format!("{dec} = sub i32 {ecx}, 1"));
    b.store_reg32(abi::ECX, &dec);

    match insn.mnem {
        Mnem::Scas | Mnem::Cmps => {
            let zf = load_flag(b, "%fl.zf");
            if rep == Rep::WhileEqual {
                b.line(&format!("br i1 {zf}, label %{hdr}, label %{done}"));
            } else {
                b.line(&format!("br i1 {zf}, label %{done}, label %{hdr}"));
            }
        }
        _ => b.line(&format!("br label %{hdr}")),
    }
}
