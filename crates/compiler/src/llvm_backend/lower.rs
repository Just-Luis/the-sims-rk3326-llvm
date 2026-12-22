//! Function/basic-block LLVM IR lowerer with `M1` reference implementations per family.
//!
//! Reference lowerers implemented here serve as the exact templates for `M2` DeepSeek batches:
//! - Data/Stack: `Mov`, `Lea`, `Push`, `Pop`, `Leave`, `Nop`
//! - ALU/Compare: `Add`, `Sub`, `Cmp`, `Xor`, `And`, `Or`, `Test`, `Inc`, `Dec`
//! - Shift: `Shl` (with exact zero-count flag preservation)
//! - Flags: `Sahf`, `Lahf`, `Clc`, `Stc`, `Cmc`, `Cld`, `Std`
//! - Control Flow: `Jcc`, `Jmp` (direct, switch jump table, tail-call), `Call` (direct native `bl`,
//!   static IAT import, indirect dispatch), `Ret`
//! - x87 FPU reference: `fld`, `fadd`/`faddp`, `fst`/`fstp`, `fcom`/`fcomp`/`fcompp`, `fnstsw ax`

use crate::frontend::blocks::Block;
use crate::llvm_backend::abi;
use crate::llvm_backend::flags;
use crate::llvm_backend::ir::{int_ty, FnBuilder};
use crate::x86::types::{Insn, Mnem, Operand};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Context shared across functions emitted in a shard.
pub struct LowerCtx<'a> {
    pub known_funcs: &'a HashSet<u32>,
    /// Maps static IAT slot VA -> 0-based IAT import index (`dispatch_import` argument).
    pub iat_by_va: &'a HashMap<u32, u32>,
    pub checked_memory: bool,
    /// Collects all external `@fn_XXXXXXXX` symbols referenced in this shard.
    pub external_calls: BTreeSet<u32>,
}

/// Operand byte width (`1 | 2 | 4`), defaulting to 4 for immediate-only forms.
fn op_width(op: &Operand) -> u8 {
    match op {
        Operand::Reg { size, .. } => *size,
        Operand::Mem(m) => m.size,
        Operand::Imm(_) | Operand::St(_) => 4,
    }
}

/// Check whether a function touches the direction flag (`DF`).
fn function_uses_df(blocks: &[Block]) -> bool {
    blocks.iter().flat_map(|b| &b.insns).any(|i| {
        matches!(
            i.mnem,
            Mnem::Cld
                | Mnem::Std
                | Mnem::Movs
                | Mnem::Stos
                | Mnem::Lods
                | Mnem::Scas
                | Mnem::Cmps
                | Mnem::Pushf
                | Mnem::Popf
        )
    })
}

/// Emit complete LLVM 16 IR for a single discovered guest function.
pub fn lower_function(
    entry_va: u32,
    blocks: &[Block],
    block_index: &HashMap<u32, usize>,
    ctx: &mut LowerCtx<'_>,
) -> String {
    let mut b = FnBuilder::new(ctx.checked_memory);
    b.begin_function(entry_va, function_uses_df(blocks));

    for block in blocks {
        b.label(&format!("bb_{:08x}", block.va));
        for insn in &block.insns {
            if b.terminated {
                break;
            }
            lower_insn(&mut b, insn, block_index, ctx);
        }
        if !b.terminated {
            if let Some(&fallthrough) = block.succs.first() {
                if block_index.contains_key(&fallthrough) {
                    b.line(&format!("br label %bb_{fallthrough:08x}"));
                } else {
                    emit_trap(&mut b, abi::TRAP_CALL_FALLTHROUGH, block.va);
                }
            } else {
                emit_trap(&mut b, abi::TRAP_UNREACHABLE, block.va);
            }
            b.terminated = true;
        }
    }

    b.end_function();
    b.out
}

fn emit_trap(b: &mut FnBuilder, code: u32, va: u32) {
    b.spill_gprs_to_cpu();
    b.line(&format!("call void @rt_trap(ptr %cpu, i32 {code}, i32 {va})"));
    b.emit_ret_state();
}

/// Emit a single x86 instruction into `b`.
fn lower_insn(
    b: &mut FnBuilder,
    insn: &Insn,
    block_index: &HashMap<u32, usize>,
    ctx: &mut LowerCtx<'_>,
) {
    let va = insn.va;
    match insn.mnem {
        Mnem::Nop => {}

        // --- Data movement & stack ---
        Mnem::Mov => {
            let size = op_width(&insn.ops[0]);
            let val = b.read_operand(&insn.ops[1], size, va);
            b.write_operand(&insn.ops[0], size, &val, va);
        }
        Mnem::Lea => {
            let size = op_width(&insn.ops[0]);
            let Operand::Mem(ref m) = insn.ops[1] else {
                panic!("LEA without memory operand at {va:#x}");
            };
            let ea = b.emit_ea(m);
            let val = match size {
                4 => ea,
                2 => {
                    let tr = b.tmp();
                    b.line(&format!("{tr} = trunc i32 {ea} to i16"));
                    tr
                }
                _ => panic!("invalid LEA width {size} at {va:#x}"),
            };
            b.write_operand(&insn.ops[0], size, &val, va);
        }
        Mnem::Push => {
            let is_16 = matches!(insn.ops.get(1), Some(Operand::Imm(2)))
                || matches!(insn.ops[0], Operand::Reg { size: 2, .. })
                || matches!(insn.ops[0], Operand::Mem(ref m) if m.size == 2);
            if is_16 {
                let v = b.read_operand(&insn.ops[0], 2, va);
                b.push16(&v, va);
            } else {
                let v = b.read_operand(&insn.ops[0], 4, va);
                b.push32(&v, va);
            }
        }
        Mnem::Pop => {
            let size = op_width(&insn.ops[0]);
            if size == 2 {
                let v = b.pop16(va);
                b.write_operand(&insn.ops[0], 2, &v, va);
            } else {
                let v = b.pop32(va);
                b.write_operand(&insn.ops[0], 4, &v, va);
            }
        }
        Mnem::Leave => {
            let ebp = b.load_reg32(abi::EBP);
            b.store_reg32(abi::ESP, &ebp);
            let old_ebp = b.pop32(va);
            b.store_reg32(abi::EBP, &old_ebp);
        }

        // --- Core ALU & Compare ---
        Mnem::Add => {
            let size = op_width(&insn.ops[0]);
            let lhs = b.read_operand(&insn.ops[0], size, va);
            let rhs = b.read_operand(&insn.ops[1], size, va);
            let res = flags::emit_add(b, size, &lhs, &rhs);
            b.write_operand(&insn.ops[0], size, &res, va);
        }
        Mnem::Sub => {
            let size = op_width(&insn.ops[0]);
            let lhs = b.read_operand(&insn.ops[0], size, va);
            let rhs = b.read_operand(&insn.ops[1], size, va);
            let res = flags::emit_sub(b, size, &lhs, &rhs);
            b.write_operand(&insn.ops[0], size, &res, va);
        }
        Mnem::Cmp => {
            let size = op_width(&insn.ops[0]);
            let lhs = b.read_operand(&insn.ops[0], size, va);
            let rhs = b.read_operand(&insn.ops[1], size, va);
            let _ = flags::emit_sub(b, size, &lhs, &rhs);
        }
        Mnem::Inc | Mnem::Dec => {
            let size = op_width(&insn.ops[0]);
            let lhs = b.read_operand(&insn.ops[0], size, va);
            let res = flags::emit_inc_dec(b, size, &lhs, insn.mnem == Mnem::Dec);
            b.write_operand(&insn.ops[0], size, &res, va);
        }
        Mnem::And | Mnem::Or | Mnem::Xor | Mnem::Test => {
            let size = op_width(&insn.ops[0]);
            let ty = int_ty(size);
            let lhs = b.read_operand(&insn.ops[0], size, va);
            let rhs = b.read_operand(&insn.ops[1], size, va);
            let op_name = match insn.mnem {
                Mnem::And | Mnem::Test => "and",
                Mnem::Or => "or",
                Mnem::Xor => "xor",
                _ => unreachable!(),
            };
            let res = b.tmp();
            b.line(&format!("{res} = {op_name} {ty} {lhs}, {rhs}"));
            flags::emit_logic_flags(b, size, &res);
            if insn.mnem != Mnem::Test {
                b.write_operand(&insn.ops[0], size, &res, va);
            }
        }

        // --- Shift reference ---
        Mnem::Shl => {
            let size = op_width(&insn.ops[0]);
            let lhs = b.read_operand(&insn.ops[0], size, va);
            let cnt = b.read_operand(&insn.ops[1], 1, va);
            let res = flags::emit_shl(b, size, &lhs, &cnt);
            b.write_operand(&insn.ops[0], size, &res, va);
        }

        // --- Flag control ---
        Mnem::Sahf => flags::emit_sahf(b),
        Mnem::Lahf => flags::emit_lahf(b),
        Mnem::Clc => b.line("store i1 false, ptr %fl.cf, align 1"),
        Mnem::Stc => b.line("store i1 true, ptr %fl.cf, align 1"),
        Mnem::Cmc => {
            let cur = b.tmp();
            let inv = b.tmp();
            b.line(&format!("{cur} = load i1, ptr %fl.cf, align 1"));
            b.line(&format!("{inv} = xor i1 {cur}, true"));
            b.line(&format!("store i1 {inv}, ptr %fl.cf, align 1"));
        }
        Mnem::Cld => b.line("store i1 false, ptr %fl.df, align 1"),
        Mnem::Std => b.line("store i1 true, ptr %fl.df, align 1"),

        // --- Control flow ---
        Mnem::Jcc => {
            let cc = insn.cc.expect("Jcc missing cc");
            let target = insn.rel.expect("Jcc missing rel");
            let fallthrough = insn.va + insn.size;
            let cond = flags::emit_cc(b, cc);
            if block_index.contains_key(&target) && block_index.contains_key(&fallthrough) {
                b.line(&format!(
                    "br i1 {cond}, label %bb_{target:08x}, label %bb_{fallthrough:08x}"
                ));
            } else {
                // Rare cross-function conditional tail-jump
                let taken_lbl = b.lbl("jcc_ext");
                let next_lbl = if block_index.contains_key(&fallthrough) {
                    format!("bb_{fallthrough:08x}")
                } else {
                    b.lbl("jcc_fall")
                };
                b.line(&format!(
                    "br i1 {cond}, label %{taken_lbl}, label %{next_lbl}"
                ));
                b.label(&taken_lbl);
                emit_external_tail_jump(b, target, va, ctx);
                if !block_index.contains_key(&fallthrough) {
                    b.label(&next_lbl);
                    emit_trap(b, abi::TRAP_CALL_FALLTHROUGH, va);
                }
            }
            b.terminated = true;
        }
        Mnem::Jmp => {
            if let Some(target) = insn.rel {
                if block_index.contains_key(&target) {
                    b.line(&format!("br label %bb_{target:08x}"));
                } else {
                    emit_external_tail_jump(b, target, va, ctx);
                }
            } else {
                // Indirect jump: static IAT thunk jump, switch jump table, or general indirect jump
                if let Some(iat_idx) = static_iat_index(&insn.ops[0], ctx) {
                    b.spill_gprs_to_cpu();
                    b.line(&format!(
                        "call void @rt_dispatch_import(ptr %cpu, ptr %mem, i32 {iat_idx})"
                    ));
                    b.reload_gprs_from_cpu();
                    b.emit_ret_state();
                } else {
                    let target = b.read_operand(&insn.ops[0], 4, va);
                    let valid_cases: Vec<u32> = insn
                        .switch_targets
                        .iter()
                        .copied()
                        .filter(|t| block_index.contains_key(t))
                        .collect();
                    if !valid_cases.is_empty() {
                        let def_lbl = b.lbl("sw_default");
                        let mut sw = format!("switch i32 {target}, label %{def_lbl} [");
                        let mut seen = HashSet::new();
                        for case_va in valid_cases {
                            if seen.insert(case_va) {
                                sw.push_str(&format!(" i32 {case_va}, label %bb_{case_va:08x}"));
                            }
                        }
                        sw.push_str(" ]");
                        b.line(&sw);
                        b.label(&def_lbl);
                        emit_indirect_tail(b, &target);
                    } else {
                        emit_indirect_tail(b, &target);
                    }
                }
            }
            b.terminated = true;
        }
        Mnem::Call => {
            let ret_va = insn.va + insn.size;
            if let Some(target) = insn.rel {
                // Direct call -> native LLVM direct `call fastcc %GuestState @fn_XXXXXXXX` (single ARM64 `bl`)
                b.push32(&format!("{ret_va}"), va);
                if ctx.known_funcs.contains(&target) {
                    ctx.external_calls.insert(target);
                    let [eax, ecx, edx, ebx, sp_bp, si_di] = b.pack_call_args();
                    let ret_state = b.tmp();
                    b.line(&format!(
                        "{ret_state} = call fastcc %GuestState @fn_{target:08x}(i32 {eax}, i32 {ecx}, i32 {edx}, i32 {ebx}, i64 {sp_bp}, i64 {si_di}, ptr %cpu, ptr %mem)"
                    ));
                    b.unpack_ret_state(&ret_state);
                } else {
                    b.spill_gprs_to_cpu();
                    b.line(&format!(
                        "call void @rt_call_indirect(ptr %cpu, ptr %mem, i32 {target})"
                    ));
                    b.reload_gprs_from_cpu();
                }
            } else if let Some(iat_idx) = static_iat_index(&insn.ops[0], ctx) {
                // Static IAT Win32 API call: push ret_va, sync GuestCpu, invoke host dispatch_import
                b.push32(&format!("{ret_va}"), va);
                b.spill_gprs_to_cpu();
                b.line(&format!(
                    "call void @rt_dispatch_import(ptr %cpu, ptr %mem, i32 {iat_idx})"
                ));
                b.reload_gprs_from_cpu();
            } else {
                // Indirect call (`call r32` or `call [m32]`): evaluate target BEFORE pushing ret_va!
                let target = b.read_operand(&insn.ops[0], 4, va);
                b.push32(&format!("{ret_va}"), va);
                b.spill_gprs_to_cpu();
                b.line(&format!(
                    "call void @rt_call_indirect(ptr %cpu, ptr %mem, i32 {target})"
                ));
                b.reload_gprs_from_cpu();
            }
        }
        Mnem::Ret => {
            let _ret_addr = b.pop32(va);
            if let Some(Operand::Imm(pop_bytes)) = insn.ops.first() {
                if *pop_bytes != 0 {
                    let esp = b.load_reg32(abi::ESP);
                    let next = b.tmp();
                    b.line(&format!("{next} = add i32 {esp}, {pop_bytes}"));
                    b.store_reg32(abi::ESP, &next);
                }
            }
            b.emit_ret_state();
        }

        // --- x87 FPU M1 reference lowerer ---
        Mnem::Fpu => lower_fpu_ref(b, insn),

        // --- Explicit traps ---
        Mnem::Ud2 => emit_trap(b, abi::TRAP_UD2, va),
        Mnem::Int3 => emit_trap(b, abi::TRAP_INT3, va),

        // --- Remaining M2 mnemonics (delegated to DeepSeek M2 batches) ---
        _ => emit_trap(b, abi::TRAP_UNREACHABLE, va),
    }
}

fn static_iat_index(op: &Operand, ctx: &LowerCtx<'_>) -> Option<u32> {
    let Operand::Mem(m) = op else {
        return None;
    };
    if m.base == -1 && m.index == -1 && !m.fs {
        ctx.iat_by_va.get(&(m.disp as u32)).copied()
    } else {
        None
    }
}

fn emit_external_tail_jump(b: &mut FnBuilder, target: u32, va: u32, ctx: &mut LowerCtx<'_>) {
    if ctx.known_funcs.contains(&target) {
        ctx.external_calls.insert(target);
        let [eax, ecx, edx, ebx, sp_bp, si_di] = b.pack_call_args();
        let ret_state = b.tmp();
        b.line(&format!(
            "{ret_state} = musttail call fastcc %GuestState @fn_{target:08x}(i32 {eax}, i32 {ecx}, i32 {edx}, i32 {ebx}, i64 {sp_bp}, i64 {si_di}, ptr %cpu, ptr %mem)"
        ));
        b.line(&format!("ret %GuestState {ret_state}"));
        b.terminated = true;
    } else {
        let target_s = format!("{target}");
        let _ = va;
        emit_indirect_tail(b, &target_s);
    }
}

fn emit_indirect_tail(b: &mut FnBuilder, target: &str) {
    b.spill_gprs_to_cpu();
    b.line(&format!(
        "call void @rt_call_indirect(ptr %cpu, ptr %mem, i32 {target})"
    ));
    b.reload_gprs_from_cpu();
    b.emit_ret_state();
}

// --- x87 FPU M1 reference helpers (exact template for M2 Batch 3) ---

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

fn fpu_compare(b: &mut FnBuilder, a: &str, rhs: &str) {
    // x87 C3(bit 14), C2(bit 10), C0(bit 8):
    //   a > rhs -> 0x0000
    //   a < rhs -> 0x0100 (C0=1)
    //   a == rhs -> 0x4000 (C3=1)
    //   unordered -> 0x4500 (C3=1, C2=1, C0=1)
    let is_unord = b.tmp();
    let is_lt = b.tmp();
    let is_eq = b.tmp();
    let c_eq = b.tmp();
    let c_lt = b.tmp();
    let cc_bits = b.tmp();
    b.line(&format!("{is_unord} = fcmp uno double {a}, {rhs}"));
    b.line(&format!("{is_lt} = fcmp olt double {a}, {rhs}"));
    b.line(&format!("{is_eq} = fcmp oeq double {a}, {rhs}"));
    b.line(&format!("{c_eq} = select i1 {is_eq}, i32 16384, i32 0")); // 0x4000
    b.line(&format!("{c_lt} = select i1 {is_lt}, i32 256, i32 {c_eq}")); // 0x0100
    b.line(&format!(
        "{cc_bits} = select i1 {is_unord}, i32 17664, i32 {c_lt}"
    )); // 0x4500

    let old_st = b.load_cpu_reg(abi::FP_STATUS);
    let cleared = b.tmp();
    let new_st = b.tmp();
    b.line(&format!("{cleared} = and i32 {old_st}, -17665")); // ~0x4500
    b.line(&format!("{new_st} = or i32 {cleared}, {cc_bits}"));
    b.store_cpu_reg(abi::FP_STATUS, &new_st);
}

fn lower_fpu_ref(b: &mut FnBuilder, insn: &Insn) {
    let Operand::Imm(raw) = insn.ops[0] else {
        emit_trap(b, abi::TRAP_UNREACHABLE, insn.va);
        return;
    };
    let esc = ((raw >> 8) & 0xff) as u8;
    let modrm = (raw & 0xff) as u8;
    let reg_field = (modrm >> 3) & 7;
    let va = insn.va;

    match &insn.ops[1] {
        Operand::Mem(m) => {
            let ea = b.emit_ea(m);
            match (esc, reg_field) {
                (0xD9, 0) => {
                    // fld m32
                    let v = b.load_mem_f32(&ea, va);
                    fpu_push(b, &v);
                }
                (0xDD, 0) => {
                    // fld m64
                    let v = b.load_mem_f64(&ea, va);
                    fpu_push(b, &v);
                }
                (0xD8, 0) => {
                    // fadd m32
                    let rhs = b.load_mem_f32(&ea, va);
                    let s0 = fpu_slot(b, 0);
                    let lhs = b.load_fp_reg(&s0);
                    let sum = b.tmp();
                    b.line(&format!("{sum} = fadd double {lhs}, {rhs}"));
                    b.store_fp_reg(&s0, &sum);
                }
                (0xDC, 0) => {
                    // fadd m64
                    let rhs = b.load_mem_f64(&ea, va);
                    let s0 = fpu_slot(b, 0);
                    let lhs = b.load_fp_reg(&s0);
                    let sum = b.tmp();
                    b.line(&format!("{sum} = fadd double {lhs}, {rhs}"));
                    b.store_fp_reg(&s0, &sum);
                }
                (0xD9, 2) | (0xD9, 3) => {
                    // fst / fstp m32
                    let s0 = fpu_slot(b, 0);
                    let v = b.load_fp_reg(&s0);
                    b.store_mem_f32(&ea, &v, va);
                    if reg_field == 3 {
                        fpu_pop(b);
                    }
                }
                (0xDD, 2) | (0xDD, 3) => {
                    // fst / fstp m64
                    let s0 = fpu_slot(b, 0);
                    let v = b.load_fp_reg(&s0);
                    b.store_mem_f64(&ea, &v, va);
                    if reg_field == 3 {
                        fpu_pop(b);
                    }
                }
                (0xD8, 2) | (0xD8, 3) => {
                    // fcom / fcomp m32
                    let rhs = b.load_mem_f32(&ea, va);
                    let s0 = fpu_slot(b, 0);
                    let lhs = b.load_fp_reg(&s0);
                    fpu_compare(b, &lhs, &rhs);
                    if reg_field == 3 {
                        fpu_pop(b);
                    }
                }
                (0xDC, 2) | (0xDC, 3) => {
                    // fcom / fcomp m64
                    let rhs = b.load_mem_f64(&ea, va);
                    let s0 = fpu_slot(b, 0);
                    let lhs = b.load_fp_reg(&s0);
                    fpu_compare(b, &lhs, &rhs);
                    if reg_field == 3 {
                        fpu_pop(b);
                    }
                }
                _ => emit_trap(b, abi::TRAP_UNREACHABLE, va),
            }
        }
        Operand::St(i) => match (esc, modrm) {
            (0xDF, 0xE0) => {
                // fnstsw ax
                let st = b.load_cpu_reg(abi::FP_STATUS);
                let top = b.load_cpu_reg(abi::FP_TOP);
                let cleared = b.tmp();
                let top_sh = b.tmp();
                let word32 = b.tmp();
                let ax = b.tmp();
                b.line(&format!("{cleared} = and i32 {st}, -14337")); // ~(7 << 11)
                b.line(&format!("{top_sh} = shl i32 {top}, 11"));
                b.line(&format!("{word32} = or i32 {cleared}, {top_sh}"));
                b.line(&format!("{ax} = trunc i32 {word32} to i16"));
                b.write_reg(abi::EAX, 2, &ax);
            }
            (0xD9, 0xC0..=0xC7) => {
                // fld st(i)
                let si = fpu_slot(b, *i);
                let v = b.load_fp_reg(&si);
                fpu_push(b, &v);
            }
            (0xD8, 0xC0..=0xC7) => {
                // fadd st(0), st(i)
                let s0 = fpu_slot(b, 0);
                let si = fpu_slot(b, *i);
                let lhs = b.load_fp_reg(&s0);
                let rhs = b.load_fp_reg(&si);
                let sum = b.tmp();
                b.line(&format!("{sum} = fadd double {lhs}, {rhs}"));
                b.store_fp_reg(&s0, &sum);
            }
            (0xDC, 0xC0..=0xC7) | (0xDE, 0xC0..=0xC7) => {
                // fadd / faddp st(i), st(0)
                let s0 = fpu_slot(b, 0);
                let si = fpu_slot(b, *i);
                let lhs = b.load_fp_reg(&si);
                let rhs = b.load_fp_reg(&s0);
                let sum = b.tmp();
                b.line(&format!("{sum} = fadd double {lhs}, {rhs}"));
                b.store_fp_reg(&si, &sum);
                if esc == 0xDE {
                    fpu_pop(b);
                }
            }
            (0xD8, 0xD0..=0xDF) => {
                // fcom / fcomp st(i)
                let s0 = fpu_slot(b, 0);
                let si = fpu_slot(b, *i);
                let lhs = b.load_fp_reg(&s0);
                let rhs = b.load_fp_reg(&si);
                fpu_compare(b, &lhs, &rhs);
                if modrm >= 0xD8 {
                    fpu_pop(b);
                }
            }
            (0xDE, 0xD9) => {
                // fcompp
                let s0 = fpu_slot(b, 0);
                let s1 = fpu_slot(b, 1);
                let lhs = b.load_fp_reg(&s0);
                let rhs = b.load_fp_reg(&s1);
                fpu_compare(b, &lhs, &rhs);
                fpu_pop(b);
                fpu_pop(b);
            }
            _ => emit_trap(b, abi::TRAP_UNREACHABLE, va),
        },
        _ => emit_trap(b, abi::TRAP_UNREACHABLE, va),
    }
}
