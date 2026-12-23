//! Complete x87 FPU lowering for every `0xD8..=0xDF` memory and register encoding.
//!
//! `crate::x86::decode` packs an x87 instruction as
//! `ops = [Imm(((esc as i32) << 8) | modrm), Mem(m) | St(i)]`, where `esc` is the
//! escape opcode byte (`0xD8..=0xDF`) and `modrm` is the ModRM byte. Because the
//! decoder always reports `MemOp::size == 4` for x87 memory operands, the real
//! access width is selected here from `(esc, reg_field)`.
//!
//! The eight x87 stack registers live in `cpu->fp_regs[8]` as `double`s and
//! `cpu->regs[FP_TOP]` is the rotating physical top-of-stack index:
//! `ST(k) <=> fp_regs[(regs[FP_TOP] + k) & 7]`.

use crate::frontend::blocks::Block;
use crate::llvm_backend::abi;
use crate::llvm_backend::flags;
use crate::llvm_backend::ir::FnBuilder;
use crate::x86::types::{Insn, MemOp, Mnem, Operand};
use std::collections::{HashMap, VecDeque};

/// Analyze whether a function's x87 FPU stack can be promoted to pure LLVM SSA `double` allocas
/// (`%fp.0..%fp.7`, promoted by `mem2reg` into ARM64 `d0..d7` registers with 0 `GuestCpu` traffic).
///
/// Returns `Some(block_va -> entry_depth)` iff:
/// - The function contains at least one `Mnem::Fpu` instruction,
/// - Has no `Call`, no external tail jumps, and no unsupported/env/helper x87 opcodes,
/// - Never underflows below entry depth `0` (never reads caller's `ST(k)`),
/// - Never exceeds depth `8`, every reachable block has a unique consistent incoming depth,
/// - AND every block in `blocks` is covered (never silently mixes `%fp.*` and `cpu->fp_regs[]`).
pub fn analyze_fpu_ssa(
    entry_va: u32,
    blocks: &[Block],
    block_index: &HashMap<u32, usize>,
) -> Option<HashMap<u32, i8>> {
    let mut has_fpu = false;
    for blk in blocks {
        for insn in &blk.insns {
            match insn.mnem {
                Mnem::Call => return None,
                Mnem::Fpu => has_fpu = true,
                Mnem::Jmp => {
                    if let Some(target) = insn.rel {
                        if !block_index.contains_key(&target) {
                            return None;
                        }
                    } else if insn.switch_targets.is_empty()
                        || insn
                            .switch_targets
                            .iter()
                            .any(|t| !block_index.contains_key(t))
                    {
                        return None;
                    }
                }
                _ => {}
            }
        }
    }
    if !has_fpu {
        return None;
    }

    let mut entry_depths: HashMap<u32, i8> = HashMap::new();
    let mut worklist: VecDeque<u32> = VecDeque::new();
    entry_depths.insert(entry_va, 0);
    worklist.push_back(entry_va);

    while let Some(bva) = worklist.pop_front() {
        let idx = *block_index.get(&bva)?;
        let blk = &blocks[idx];
        let mut depth = entry_depths[&bva];
        for insn in &blk.insns {
            if insn.mnem == Mnem::Fpu {
                let (min_read, delta) = fpu_insn_ssa_effect(insn)?;
                if depth < min_read {
                    return None;
                }
                let next = depth + delta;
                if !(0..=8).contains(&next) {
                    return None;
                }
                depth = next;
            }
        }
        // Collect ALL outgoing CFG edges: `blk.succs` plus direct `Jmp`/`Jcc`/`Jcxz`/`Loop`
        // targets (blocks.rs omits direct `Jmp` targets from `blk.succs`!).
        let mut all_succs: Vec<u32> = blk.succs.clone();
        if let Some(last) = blk.insns.last() {
            if let Some(t) = last.rel {
                if !all_succs.contains(&t) {
                    all_succs.push(t);
                }
            }
            for &t in &last.switch_targets {
                if !all_succs.contains(&t) {
                    all_succs.push(t);
                }
            }
        }
        for succ in all_succs {
            if !block_index.contains_key(&succ) {
                return None;
            }
            if let Some(&prev) = entry_depths.get(&succ) {
                if prev != depth {
                    return None;
                }
            } else {
                entry_depths.insert(succ, depth);
                worklist.push_back(succ);
            }
        }
    }
    // Hard safety invariant: NEVER allow any block in an SSA-promoted function to fall back
    // to `cpu->fp_regs[]` mid-function.
    if entry_depths.len() != blocks.len() {
        return None;
    }
    Some(entry_depths)
}

/// Returns `Some((min_live_depth_before, net_depth_delta))` if an x87 instruction is eligible
/// for static-depth SSA promotion, or `None` if it requires `cpu->fp_regs[]` directly.
fn fpu_insn_ssa_effect(insn: &Insn) -> Option<(i8, i8)> {
    let Operand::Imm(raw) = insn.ops.first()? else {
        return None;
    };
    let raw = *raw as u32;
    let modrm = (raw & 0xff) as u8;
    let esc = ((raw >> 8) & 0xff) as u8;
    let reg_field = (modrm >> 3) & 7;

    if modrm & 0xc0 != 0xc0 {
        // Memory forms
        match esc {
            0xD8 | 0xDC | 0xDA | 0xDE => match reg_field {
                0 | 1 | 2 | 4 | 5 | 6 | 7 => Some((1, 0)),
                3 => Some((1, -1)), // FCOMP / FICOMP
                _ => None,
            },
            0xD9 => match reg_field {
                0 => Some((0, 1)),  // FLD m32
                2 => Some((1, 0)),  // FST m32
                3 => Some((1, -1)), // FSTP m32
                5 | 7 => Some((0, 0)), // FLDCW / FNSTCW
                _ => None, // FLDENV / FNSTENV
            },
            0xDB => match reg_field {
                0 => Some((0, 1)), // FILD m32
                5 => Some((0, 1)), // FLD m80
                7 => Some((1, -1)), // FSTP m80
                _ => None, // FIST* / FISTTP*
            },
            0xDD => match reg_field {
                0 => Some((0, 1)),  // FLD m64
                2 => Some((1, 0)),  // FST m64
                3 => Some((1, -1)), // FSTP m64
                7 => Some((0, 0)),  // FNSTSW m16
                _ => None, // FISTTP / FRSTOR / FNSAVE
            },
            0xDF => match reg_field {
                0 | 5 => Some((0, 1)), // FILD m16 / FILD m64
                _ => None, // FIST* / FISTTP*
            },
            _ => None,
        }
    } else {
        let Operand::St(i) = insn.ops.get(1)? else {
            return None;
        };
        let need_i = (*i as i8) + 1;
        match raw {
            0xDED9 | 0xDAE9 => Some((2, -2)), // FCOMPP / FUCOMPP
            0xD9E0 | 0xD9E1 | 0xD9E4 | 0xD9FA | 0xD9FC => Some((1, 0)), // FCHS/FABS/FTST/FSQRT/FRNDINT
            0xD9E8..=0xD9EE => Some((0, 1)), // FLD1..FLDZ
            0xDFE0 | 0xDBE2 => Some((0, 0)), // FNSTSW AX / FNCLEX
            _ => match raw & 0xfff8 {
                0xD9C0 => Some((need_i, 1)),              // FLD ST(i)
                0xD9C8 => Some((need_i.max(1), 0)),       // FXCH ST(i)
                0xD9D0 | 0xDDC0 => Some((0, 0)),          // FNOP / FFREE
                0xDDD0 => Some((need_i.max(1), 0)),       // FST ST(i)
                0xD9D8 | 0xDDD8 => Some((need_i.max(1), -1)), // FSTP ST(i)
                0xD8D0 | 0xDCD0 | 0xDDE0 | 0xDED0 => Some((need_i.max(1), 0)), // FCOM/FUCOM ST(i)
                0xD8D8 | 0xDCD8 | 0xDDE8 | 0xDED8 => Some((need_i.max(1), -1)), // FCOMP/FUCOMP ST(i)
                0xDAC0 | 0xDAC8 | 0xDAD0 | 0xDAD8 | 0xDBC0 | 0xDBC8 | 0xDBD0 | 0xDBD8 => {
                    Some((need_i.max(1), 0)) // FCMOVcc
                }
                0xD8C0..=0xD8F8 | 0xDCC0..=0xDCF8 => Some((need_i.max(1), 0)),
                0xDEC0..=0xDEF8 => Some((need_i.max(1), -1)),
                0xDBE8 | 0xDBF0 => Some((need_i.max(1), 0)),  // FCOMI/FUCOMI
                0xDFE8 | 0xDFF0 => Some((need_i.max(1), -1)), // FCOMIP/FUCOMIP
                0xDFC0 => Some((1, -1)),                      // FFREEP
                _ => None,
            },
        }
    }
}

/// Flush live SSA x87 values back to `cpu->fp_regs[]` and `FP_TOP` before `ret` (no-op when depth == 0).
pub fn flush_fpu_ssa(b: &mut FnBuilder) {
    let Some(depth) = b.fpu_ssa_depth else {
        return;
    };
    if depth <= 0 {
        return;
    }
    let old_top = b.load_cpu_reg(abi::FP_TOP);
    for k in 0..depth {
        let shift = k + 1;
        let sub = b.tmp();
        let slot = b.tmp();
        let v = b.tmp();
        b.line(&format!("{sub} = sub i32 {old_top}, {shift}"));
        b.line(&format!("{slot} = and i32 {sub}, 7"));
        b.line(&format!("{v} = load double, ptr %fp.{k}, align 8"));
        b.store_fp_reg(&slot, &v);
    }
    let final_sub = b.tmp();
    let final_top = b.tmp();
    b.line(&format!("{final_sub} = sub i32 {old_top}, {depth}"));
    b.line(&format!("{final_top} = and i32 {final_sub}, 7"));
    b.store_cpu_reg(abi::FP_TOP, &final_top);
}

/// Lower a single `Mnem::Fpu` instruction (`esc = 0xD8..=0xDF`, memory or register form).
pub fn lower_fpu_insn(b: &mut FnBuilder, insn: &Insn) {
    let Some(Operand::Imm(raw)) = insn.ops.first() else {
        b.emit_trap(abi::TRAP_UNREACHABLE, insn.va);
        return;
    };
    let raw = *raw as u32;
    let modrm = (raw & 0xff) as u8;
    let va = insn.va;

    if modrm & 0xc0 == 0xc0 {
        let i = match insn.ops.get(1) {
            Some(Operand::St(i)) => *i,
            _ => {
                b.emit_trap(abi::TRAP_UNREACHABLE, va);
                return;
            }
        };
        lower_fpu_reg(b, raw, i, va);
    } else if let Some(Operand::Mem(m)) = insn.ops.get(1) {
        let esc = ((raw >> 8) & 0xff) as u8;
        let reg_field = (modrm >> 3) & 7;
        let ea = b.emit_ea(m);
        lower_fpu_mem(b, esc, reg_field, m, &ea, va);
    } else {
        b.emit_trap(abi::TRAP_UNREACHABLE, va);
    }
}

/// Emit an exact IEEE-754 `double` hex literal (`llvm-as-16` keeps every ULP bit-exact).
fn hex_f64(v: f64) -> String {
    let bits = v.to_bits();
    format!("0x{bits:016X}")
}

// --- Stack helpers -------------------------------------------------------

/// Physical slot index of `ST(i)`: `(FP_TOP + i) & 7`.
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

/// Read `ST(i)` from SSA `%fp.{slot}` when promoted, or `cpu->fp_regs[]` otherwise.
fn fpu_load_st(b: &mut FnBuilder, i: i32) -> String {
    if let Some(depth) = b.fpu_ssa_depth {
        let slot = (depth as i32) - 1 - i;
        let v = b.tmp();
        b.line(&format!("{v} = load double, ptr %fp.{slot}, align 8"));
        v
    } else {
        let s = fpu_slot(b, i);
        b.load_fp_reg(&s)
    }
}

/// Write `ST(i)` to SSA `%fp.{slot}` when promoted, or `cpu->fp_regs[]` otherwise.
fn fpu_store_st(b: &mut FnBuilder, i: i32, val_f64: &str) {
    if let Some(depth) = b.fpu_ssa_depth {
        let slot = (depth as i32) - 1 - i;
        b.line(&format!("store double {val_f64}, ptr %fp.{slot}, align 8"));
    } else {
        let s = fpu_slot(b, i);
        b.store_fp_reg(&s, val_f64);
    }
}

/// `PUSH x`: `FP_TOP = (FP_TOP - 1) & 7`, then `ST(0) = x`.
fn fpu_push(b: &mut FnBuilder, val_f64: &str) {
    if let Some(depth) = b.fpu_ssa_depth {
        b.line(&format!("store double {val_f64}, ptr %fp.{depth}, align 8"));
        b.fpu_ssa_depth = Some(depth + 1);
    } else {
        let top = b.load_cpu_reg(abi::FP_TOP);
        let dec = b.tmp();
        let next = b.tmp();
        b.line(&format!("{dec} = sub i32 {top}, 1"));
        b.line(&format!("{next} = and i32 {dec}, 7"));
        b.store_cpu_reg(abi::FP_TOP, &next);
        b.store_fp_reg(&next, val_f64);
    }
}

/// `POP`: `FP_TOP = (FP_TOP + 1) & 7` (`fincstp` is exactly this).
fn fpu_pop(b: &mut FnBuilder) {
    if let Some(depth) = b.fpu_ssa_depth {
        b.fpu_ssa_depth = Some(depth - 1);
    } else {
        let top = b.load_cpu_reg(abi::FP_TOP);
        let inc = b.tmp();
        let next = b.tmp();
        b.line(&format!("{inc} = add i32 {top}, 1"));
        b.line(&format!("{next} = and i32 {inc}, 7"));
        b.store_cpu_reg(abi::FP_TOP, &next);
    }
}

/// `FDECSTP`: `FP_TOP = (FP_TOP - 1) & 7` (rotates the stack, stores no value).
fn fpu_dec_top(b: &mut FnBuilder) {
    let top = b.load_cpu_reg(abi::FP_TOP);
    let dec = b.tmp();
    let next = b.tmp();
    b.line(&format!("{dec} = sub i32 {top}, 1"));
    b.line(&format!("{next} = and i32 {dec}, 7"));
    b.store_cpu_reg(abi::FP_TOP, &next);
}

/// x87 status word as observed by `FNSTSW`: `(FP_STATUS & 0xC7FF) | ((effective_top & 7) << 11)`.
fn fpu_sw_word(b: &mut FnBuilder) -> String {
    let st = b.load_cpu_reg(abi::FP_STATUS);
    let mut top = b.load_cpu_reg(abi::FP_TOP);
    if let Some(depth) = b.fpu_ssa_depth {
        if depth != 0 {
            let adj = b.tmp();
            b.line(&format!("{adj} = sub i32 {top}, {depth}"));
            top = adj;
        }
    }
    let cleared = b.tmp();
    let top_m = b.tmp();
    let top_sh = b.tmp();
    let word32 = b.tmp();
    b.line(&format!("{cleared} = and i32 {st}, -14337")); // ~0x3800
    b.line(&format!("{top_m} = and i32 {top}, 7"));
    b.line(&format!("{top_sh} = shl i32 {top_m}, 11"));
    b.line(&format!("{word32} = or i32 {cleared}, {top_sh}"));
    word32
}

// --- x87 condition codes (C0..C3) & EFLAGS (FCOMI family) -----------------

/// `FCOM`/`FCOMP`/`FUCOM`/`FCOM P`/`FTST`: update `C3:C2:C0` and clear `C1`.
///
/// * `a > rhs`   -> `0x0000`
/// * `a < rhs`   -> `0x0100` (C0)
/// * `a == rhs`  -> `0x4000` (C3)
/// * unordered   -> `0x4500` (C3, C2, C0)
fn fpu_compare(b: &mut FnBuilder, a: &str, rhs: &str) {
    let is_unord = b.tmp();
    let is_lt = b.tmp();
    let is_eq = b.tmp();
    let c_eq = b.tmp();
    let c_lt = b.tmp();
    let cc_bits = b.tmp();
    b.line(&format!("{is_unord} = fcmp uno double {a}, {rhs}"));
    b.line(&format!("{is_lt} = fcmp olt double {a}, {rhs}"));
    b.line(&format!("{is_eq} = fcmp oeq double {a}, {rhs}"));
    b.line(&format!("{c_eq} = select i1 {is_eq}, i32 16384, i32 0")); // 0x4000 (C3)
    b.line(&format!("{c_lt} = select i1 {is_lt}, i32 256, i32 {c_eq}")); // 0x0100 (C0)
    b.line(&format!(
        "{cc_bits} = select i1 {is_unord}, i32 17664, i32 {c_lt}"
    )); // 0x4500 (C3|C2|C0)

    let old_st = b.load_cpu_reg(abi::FP_STATUS);
    let cleared = b.tmp();
    let new_st = b.tmp();
    b.line(&format!("{cleared} = and i32 {old_st}, -18177")); // ~0x4700 clears C3,C2,C1,C0
    b.line(&format!("{new_st} = or i32 {cleared}, {cc_bits}"));
    b.store_cpu_reg(abi::FP_STATUS, &new_st);
}

/// `FCOMI`/`FCOMIP`/`FUCOMI`/`FUCOMIP`: compare into EFLAGS and leave `FP_STATUS` untouched.
fn fpu_compare_flags(b: &mut FnBuilder, a: &str, rhs: &str) {
    let is_unord = b.tmp();
    let is_lt = b.tmp();
    let is_eq = b.tmp();
    let zf = b.tmp();
    let cf = b.tmp();
    let pfb = b.tmp();
    b.line(&format!("{is_unord} = fcmp uno double {a}, {rhs}"));
    b.line(&format!("{is_lt} = fcmp olt double {a}, {rhs}"));
    b.line(&format!("{is_eq} = fcmp oeq double {a}, {rhs}"));
    b.line(&format!("{zf} = or i1 {is_unord}, {is_eq}"));
    b.line(&format!("{cf} = or i1 {is_unord}, {is_lt}"));
    // PF=1 (unordered) <=> even parity <=> pf_byte = 0; PF=0 <=> pf_byte = 1.
    b.line(&format!("{pfb} = select i1 {is_unord}, i8 0, i8 1"));
    b.line(&format!("store i1 {zf}, ptr %fl.zf, align 1"));
    b.line(&format!("store i1 {cf}, ptr %fl.cf, align 1"));
    b.line(&format!("store i8 {pfb}, ptr %fl.pf_byte, align 1"));
    b.line("store i1 false, ptr %fl.of, align 1");
    b.line("store i1 false, ptr %fl.sf, align 1");
    b.line("store i1 false, ptr %fl.af, align 1");
}

/// `FCMOVcc ST(0), ST(i)`: `ST(0) = (cc) ? ST(i) : ST(0)`.
fn fpu_fcmov(b: &mut FnBuilder, i: i32, cc: u8) {
    let cond = flags::emit_cc(b, cc);
    let cur = fpu_load_st(b, 0);
    let alt = fpu_load_st(b, i);
    let sel = b.tmp();
    b.line(&format!(
        "{sel} = select i1 {cond}, double {alt}, double {cur}"
    ));
    fpu_store_st(b, 0, &sel);
}

// --- Arithmetic helpers --------------------------------------------------

/// `ST(0) op= rhs` for memory-form arithmetic (`/0../7`); `/2` and `/3` compare.
fn fpu_mem_arith(b: &mut FnBuilder, reg_field: u8, rhs: &str) {
    let lhs = fpu_load_st(b, 0);
    match reg_field {
        2 | 3 => {
            fpu_compare(b, &lhs, rhs);
            if reg_field == 3 {
                fpu_pop(b);
            }
        }
        0 | 1 | 4 | 5 | 6 | 7 => {
            let res = b.tmp();
            match reg_field {
                0 => b.line(&format!("{res} = fadd double {lhs}, {rhs}")),
                1 => b.line(&format!("{res} = fmul double {lhs}, {rhs}")),
                4 => b.line(&format!("{res} = fsub double {lhs}, {rhs}")),
                5 => b.line(&format!("{res} = fsub double {rhs}, {lhs}")),
                6 => b.line(&format!("{res} = fdiv double {lhs}, {rhs}")),
                _ => b.line(&format!("{res} = fdiv double {rhs}, {lhs}")),
            }
            fpu_store_st(b, 0, &res);
        }
        _ => unreachable!(),
    }
}

/// Register-form arithmetic.
///
/// * `0xD8` (`to_sti == false`): destination is `ST(0)`.
/// * `0xDC`/`0xDE` (`to_sti == true`): destination is `ST(i)`.
///
/// The Intel `0xDC`/`0xDE` `/4` vs `/5` (and `/6` vs `/7`) reversal is encoded
/// here: `/4` is `FSUBR = ST(0) - ST(i)` while `/5` is `FSUB = ST(i) - ST(0)`
/// (likewise `/6` is `FDIVR` and `/7` is `FDIV`).
fn fpu_reg_arith(b: &mut FnBuilder, i: i32, reg_field: u8, to_sti: bool, pop: bool) {
    let st0 = fpu_load_st(b, 0);
    let sti = fpu_load_st(b, i);
    let res = b.tmp();
    match reg_field {
        0 => b.line(&format!("{res} = fadd double {st0}, {sti}")),
        1 => b.line(&format!("{res} = fmul double {st0}, {sti}")),
        4 => b.line(&format!("{res} = fsub double {st0}, {sti}")),
        5 => b.line(&format!("{res} = fsub double {sti}, {st0}")),
        6 => b.line(&format!("{res} = fdiv double {st0}, {sti}")),
        7 => b.line(&format!("{res} = fdiv double {sti}, {st0}")),
        _ => unreachable!(),
    }
    if to_sti {
        fpu_store_st(b, i, &res);
    } else {
        fpu_store_st(b, 0, &res);
    }
    if pop {
        fpu_pop(b);
    }
}

/// `FISTTP m16/m32/m64`: round toward zero (temporarily forcing the x87 RC field
/// to `11b`) and store the integer, then pop.
fn fpu_fisttp(b: &mut FnBuilder, size: u8, ea: &str) {
    let cw = b.load_fp_control();
    let masked = b.tmp();
    let trunc_cw = b.tmp();
    b.line(&format!("{masked} = and i32 {cw}, -3073")); // ~0x0C00
    b.line(&format!("{trunc_cw} = or i32 {masked}, 3072")); // RC = 11b (truncate)
    b.store_fp_control(&trunc_cw);
    let helper = match size {
        2 => "rt_fist_store16",
        4 => "rt_fist_store32",
        _ => "rt_fist_store64",
    };
    b.line(&format!(
        "call void @{helper}(ptr %cpu, ptr %mem, i32 {ea})"
    ));
    b.store_fp_control(&cw);
    b.emit_abort_check();
    fpu_pop(b);
}

// --- Memory forms (`modrm < 0xC0`) ---------------------------------------

fn lower_fpu_mem(b: &mut FnBuilder, esc: u8, reg_field: u8, m: &MemOp, ea: &str, va: u32) {
    match esc {
        // Arithmetic / compare rows: memory width follows the escape byte.
        0xD8 => {
            let meta = b.mem_load_meta(m, 4);
            let rhs = b.load_mem_f32_meta(ea, va, meta);
            fpu_mem_arith(b, reg_field, &rhs);
        }
        0xDC => {
            let meta = b.mem_load_meta(m, 8);
            let rhs = b.load_mem_f64_meta(ea, va, meta);
            fpu_mem_arith(b, reg_field, &rhs);
        }
        0xDA => {
            let meta = b.mem_load_meta(m, 4);
            let raw = b.load_mem_meta(ea, 4, va, meta);
            let rhs = b.tmp();
            b.line(&format!("{rhs} = sitofp i32 {raw} to double"));
            fpu_mem_arith(b, reg_field, &rhs);
        }
        0xDE => {
            let meta = b.mem_load_meta(m, 2);
            let raw = b.load_mem_meta(ea, 2, va, meta);
            let rhs = b.tmp();
            b.line(&format!("{rhs} = sitofp i16 {raw} to double"));
            fpu_mem_arith(b, reg_field, &rhs);
        }
        0xD9 => match reg_field {
            0 => {
                // FLD m32
                let meta = b.mem_load_meta(m, 4);
                let v = b.load_mem_f32_meta(ea, va, meta);
                fpu_push(b, &v);
            }
            2 => {
                // FST m32
                let v = fpu_load_st(b, 0);
                b.store_mem_f32(ea, &v, va);
            }
            3 => {
                // FSTP m32
                let v = fpu_load_st(b, 0);
                b.store_mem_f32(ea, &v, va);
                fpu_pop(b);
            }
            4 => {
                // FLDENV m14/m28
                b.line(&format!(
                    "call void @rt_fldenv(ptr %cpu, ptr %mem, i32 {ea})"
                ));
                b.emit_abort_check();
            }
            5 => {
                // FLDCW m16
                let w16 = b.load_mem(ea, 2, va);
                let w32 = b.tmp();
                b.line(&format!("{w32} = zext i16 {w16} to i32"));
                b.store_fp_control(&w32);
            }
            6 => {
                // FNSTENV m14/m28
                b.line(&format!(
                    "call void @rt_fnstenv(ptr %cpu, ptr %mem, i32 {ea})"
                ));
                b.emit_abort_check();
            }
            7 => {
                // FNSTCW m16
                let cw = b.load_fp_control();
                let w16 = b.tmp();
                b.line(&format!("{w16} = trunc i32 {cw} to i16"));
                b.store_mem(ea, 2, &w16, va);
            }
            _ => b.emit_trap(abi::TRAP_UNREACHABLE, va),
        },
        0xDB => match reg_field {
            0 => {
                // FILD m32
                let raw = b.load_mem(ea, 4, va);
                let v = b.tmp();
                b.line(&format!("{v} = sitofp i32 {raw} to double"));
                fpu_push(b, &v);
            }
            1 => fpu_fisttp(b, 4, ea),
            2 => {
                // FIST m32
                b.line(&format!(
                    "call void @rt_fist_store32(ptr %cpu, ptr %mem, i32 {ea})"
                ));
                b.emit_abort_check();
            }
            3 => {
                // FISTP m32
                b.line(&format!(
                    "call void @rt_fist_store32(ptr %cpu, ptr %mem, i32 {ea})"
                ));
                b.emit_abort_check();
                fpu_pop(b);
            }
            5 => {
                // FLD m80
                let v = b.tmp();
                b.line(&format!(
                    "{v} = call double @rt_m80_load(ptr %cpu, ptr %mem, i32 {ea})"
                ));
                b.emit_abort_check();
                fpu_push(b, &v);
            }
            7 => {
                // FSTP m80
                let v = fpu_load_st(b, 0);
                b.line(&format!(
                    "call void @rt_m80_store(ptr %cpu, ptr %mem, i32 {ea}, double {v})"
                ));
                b.emit_abort_check();
                fpu_pop(b);
            }
            _ => b.emit_trap(abi::TRAP_UNREACHABLE, va),
        },
        0xDD => match reg_field {
            0 => {
                // FLD m64
                let meta = b.mem_load_meta(m, 8);
                let v = b.load_mem_f64_meta(ea, va, meta);
                fpu_push(b, &v);
            }
            1 => fpu_fisttp(b, 8, ea),
            2 => {
                // FST m64
                let v = fpu_load_st(b, 0);
                b.store_mem_f64(ea, &v, va);
            }
            3 => {
                // FSTP m64
                let v = fpu_load_st(b, 0);
                b.store_mem_f64(ea, &v, va);
                fpu_pop(b);
            }
            4 => {
                // FRSTOR m94/m108
                b.line(&format!(
                    "call void @rt_frstor(ptr %cpu, ptr %mem, i32 {ea})"
                ));
                b.emit_abort_check();
            }
            6 => {
                // FNSAVE m94/m108
                b.line(&format!(
                    "call void @rt_fnsave(ptr %cpu, ptr %mem, i32 {ea})"
                ));
                b.emit_abort_check();
            }
            7 => {
                // FNSTSW m16
                let w32 = fpu_sw_word(b);
                let w16 = b.tmp();
                b.line(&format!("{w16} = trunc i32 {w32} to i16"));
                b.store_mem(ea, 2, &w16, va);
            }
            _ => b.emit_trap(abi::TRAP_UNREACHABLE, va),
        },
        0xDF => match reg_field {
            0 => {
                // FILD m16
                let raw = b.load_mem(ea, 2, va);
                let v = b.tmp();
                b.line(&format!("{v} = sitofp i16 {raw} to double"));
                fpu_push(b, &v);
            }
            1 => fpu_fisttp(b, 2, ea),
            2 => {
                // FIST m16
                b.line(&format!(
                    "call void @rt_fist_store16(ptr %cpu, ptr %mem, i32 {ea})"
                ));
                b.emit_abort_check();
            }
            3 => {
                // FISTP m16
                b.line(&format!(
                    "call void @rt_fist_store16(ptr %cpu, ptr %mem, i32 {ea})"
                ));
                b.emit_abort_check();
                fpu_pop(b);
            }
            5 => {
                // FILD m64
                let raw = b.load_mem_i64(ea, va);
                let v = b.tmp();
                b.line(&format!("{v} = sitofp i64 {raw} to double"));
                fpu_push(b, &v);
            }
            7 => {
                // FISTP m64
                b.line(&format!(
                    "call void @rt_fist_store64(ptr %cpu, ptr %mem, i32 {ea})"
                ));
                b.emit_abort_check();
                fpu_pop(b);
            }
            _ => b.emit_trap(abi::TRAP_UNREACHABLE, va),
        },
        _ => b.emit_trap(abi::TRAP_UNREACHABLE, va),
    }
}

// --- Register forms (`modrm >= 0xC0`) ------------------------------------

fn lower_fpu_reg(b: &mut FnBuilder, raw: u32, i: i32, va: u32) {
    let reg_field = ((raw >> 3) & 7) as u8;
    match raw {
        // FCOMPP / FUCOMPP
        0xDED9 | 0xDAE9 => {
            let lhs = fpu_load_st(b, 0);
            let rhs = fpu_load_st(b, 1);
            fpu_compare(b, &lhs, &rhs);
            fpu_pop(b);
            fpu_pop(b);
        }

        // FCHS
        0xD9E0 => {
            let v = fpu_load_st(b, 0);
            let r = b.tmp();
            b.line(&format!("{r} = fneg double {v}"));
            fpu_store_st(b, 0, &r);
        }
        // FABS
        0xD9E1 => {
            let v = fpu_load_st(b, 0);
            let r = b.tmp();
            b.line(&format!("{r} = call double @llvm.fabs.f64(double {v})"));
            fpu_store_st(b, 0, &r);
        }
        // FTST
        0xD9E4 => {
            let v = fpu_load_st(b, 0);
            fpu_compare(b, &v, "0.0");
        }
        // FXAM
        0xD9E5 => b.line("call void @rt_fxam(ptr %cpu)"),

        // Constant loads (exact IEEE-754 bit patterns via LLVM hex literals).
        0xD9E8 => fpu_push(b, "1.0"),
        0xD9E9 => fpu_push(b, &hex_f64(std::f64::consts::LOG2_10)),
        0xD9EA => fpu_push(b, &hex_f64(std::f64::consts::LOG2_E)),
        0xD9EB => fpu_push(b, &hex_f64(std::f64::consts::PI)),
        0xD9EC => fpu_push(b, &hex_f64(std::f64::consts::LOG10_2)),
        0xD9ED => fpu_push(b, &hex_f64(std::f64::consts::LN_2)),
        0xD9EE => fpu_push(b, "0.0"),

        // Transcendentals routed to the guest `rt_cpu_helper` (libm-backed).
        0xD9F0 => b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 4)"), // F2XM1
        0xD9F1 => b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 3)"), // FYL2X
        0xD9F2 => b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 2)"), // FPTAN
        0xD9F3 => b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 1)"), // FPATAN
        0xD9F5 => b.line("call void @rt_fprem(ptr %cpu, i32 1)"),               // FPREM1
        0xD9F6 => fpu_dec_top(b),                                               // FDECSTP
        0xD9F7 => fpu_pop(b),                                                   // FINCSTP
        0xD9F8 => b.line("call void @rt_fprem(ptr %cpu, i32 0)"),               // FPREM
        0xD9F9 => b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 5)"), // FYL2XP1
        // FSQRT
        0xD9FA => {
            let v = fpu_load_st(b, 0);
            let r = b.tmp();
            b.line(&format!("{r} = call double @llvm.sqrt.f64(double {v})"));
            fpu_store_st(b, 0, &r);
        }
        0xD9FB => b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 8)"), // FSINCOS
        // FRNDINT
        0xD9FC => {
            let v = fpu_load_st(b, 0);
            let cw = b.load_fp_control();
            let r = b.tmp();
            b.line(&format!(
                "{r} = call double @rt_round_ctrl(double {v}, i32 {cw})"
            ));
            fpu_store_st(b, 0, &r);
        }
        0xD9FD => b.line("call void @rt_fscale(ptr %cpu)"), // FSCALE
        0xD9FE => b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 6)"), // FSIN
        0xD9FF => b.line("call void @rt_cpu_helper(ptr %cpu, ptr %mem, i32 7)"), // FCOS

        // FNSTSW AX
        0xDFE0 => {
            let w32 = fpu_sw_word(b);
            let ax = b.tmp();
            b.line(&format!("{ax} = trunc i32 {w32} to i16"));
            b.write_reg(abi::EAX, 2, &ax);
        }
        // FNCLEX: clear exception flags + stack-fault + busy, preserve C0..C3.
        0xDBE2 => {
            let st = b.load_cpu_reg(abi::FP_STATUS);
            let cleared = b.tmp();
            b.line(&format!("{cleared} = and i32 {st}, -33024")); // ~0x80FF
            b.store_cpu_reg(abi::FP_STATUS, &cleared);
        }
        // FNINIT
        0xDBE3 => {
            b.store_cpu_reg(abi::FP_TOP, "0");
            b.store_cpu_reg(abi::FP_STATUS, "0");
            let cw = abi::CONTROL_WORD_INIT.to_string();
            b.store_fp_control(&cw);
        }

        _ => match raw & 0xfff8 {
            // FLD ST(i): read the source slot BEFORE rotating the top of stack!
            0xD9C0 => {
                let v = fpu_load_st(b, i);
                fpu_push(b, &v);
            }
            // FXCH ST(i)
            0xD9C8 => {
                let v0 = fpu_load_st(b, 0);
                let vi = fpu_load_st(b, i);
                fpu_store_st(b, i, &v0);
                fpu_store_st(b, 0, &vi);
            }
            // FNOP / FFREE ST(i) (no register tag word is modelled)
            0xD9D0 | 0xDDC0 => {}
            // FST ST(i)
            0xDDD0 => {
                let v = fpu_load_st(b, 0);
                fpu_store_st(b, i, &v);
            }
            // FSTP ST(i) (both the D9 and DD encodings)
            0xD9D8 | 0xDDD8 => {
                let v = fpu_load_st(b, 0);
                fpu_store_st(b, i, &v);
                fpu_pop(b);
            }
            // FCOM / FUCOM ST(i) (FCOM also has the DC D0 encoding)
            0xD8D0 | 0xDCD0 | 0xDDE0 => {
                let lhs = fpu_load_st(b, 0);
                let rhs = fpu_load_st(b, i);
                fpu_compare(b, &lhs, &rhs);
            }
            // FCOMP / FUCOMP ST(i) (FCOMP also has the DC D8 encoding)
            0xD8D8 | 0xDCD8 | 0xDDE8 => {
                let lhs = fpu_load_st(b, 0);
                let rhs = fpu_load_st(b, i);
                fpu_compare(b, &lhs, &rhs);
                fpu_pop(b);
            }
            // FCMOVB / FCMOVE / FCMOVBE / FCMOVU
            0xDAC0 => fpu_fcmov(b, i, 2),
            0xDAC8 => fpu_fcmov(b, i, 4),
            0xDAD0 => fpu_fcmov(b, i, 6),
            0xDAD8 => fpu_fcmov(b, i, 10),
            // FCMOVNB / FCMOVNE / FCMOVNBE / FCMOVNU
            0xDBC0 => fpu_fcmov(b, i, 3),
            0xDBC8 => fpu_fcmov(b, i, 5),
            0xDBD0 => fpu_fcmov(b, i, 7),
            0xDBD8 => fpu_fcmov(b, i, 11),

            // FCOM / FCOMP ST(i) on the `0xDE` row (`/2` does not pop).
            0xDED0 => {
                let lhs = fpu_load_st(b, 0);
                let rhs = fpu_load_st(b, i);
                fpu_compare(b, &lhs, &rhs);
            }
            0xDED8 => {
                let lhs = fpu_load_st(b, 0);
                let rhs = fpu_load_st(b, i);
                fpu_compare(b, &lhs, &rhs);
                fpu_pop(b);
            }

            // `0xD8` arithmetic: destination ST(0).
            0xD8C0..=0xD8F8 => fpu_reg_arith(b, i, reg_field, false, false),
            // `0xDC` arithmetic: destination ST(i), SUB/DIV reversed by encoding.
            0xDCC0..=0xDCF8 => fpu_reg_arith(b, i, reg_field, true, false),
            // `0xDE` popped arithmetic: destination ST(i), then pop.
            0xDEC0..=0xDEF8 => fpu_reg_arith(b, i, reg_field, true, true),

            // FCOMI / FUCOMI (Pentium Pro+)
            0xDBE8 | 0xDBF0 => {
                let lhs = fpu_load_st(b, 0);
                let rhs = fpu_load_st(b, i);
                fpu_compare_flags(b, &lhs, &rhs);
            }
            // FCOMIP / FUCOMIP (Pentium Pro+), pop afterwards
            0xDFE8 | 0xDFF0 => {
                let lhs = fpu_load_st(b, 0);
                let rhs = fpu_load_st(b, i);
                fpu_compare_flags(b, &lhs, &rhs);
                fpu_pop(b);
            }
            // FFREEP ST(i) (undocumented 287 form): free + pop.
            0xDFC0 => fpu_pop(b),

            _ => b.emit_trap(abi::TRAP_UNREACHABLE, va),
        },
    }
}
