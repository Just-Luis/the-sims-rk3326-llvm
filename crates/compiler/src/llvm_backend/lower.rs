//! Function/basic-block LLVM IR lowerer with `M1` reference implementations per family.
//!
//! Reference lowerers implemented here serve as the exact templates for `M2` DeepSeek batches:
//! - Data/Stack: `Mov`, `Lea`, `Push`, `Pop`, `Leave`, `Nop`
//! - ALU/Compare: `Add`, `Sub`, `Cmp`, `Xor`, `And`, `Or`, `Test`, `Inc`, `Dec`
//! - Shift: `Shl` (with exact zero-count flag preservation)
//! - Flags: `Sahf`, `Lahf`, `Clc`, `Stc`, `Cmc`, `Cld`, `Std`
//! - Control Flow: `Jcc`, `Jmp` (direct, switch jump table, tail-call), `Call` (direct native `bl`,
//!   static IAT import, indirect dispatch), `Ret`
//! - x87 FPU: complete `lower_fpu.rs` (all `0xD8..=0xDF` memory & register forms)

use crate::frontend::blocks::Block;
use crate::llvm_backend::abi;
use crate::llvm_backend::flags;
use crate::llvm_backend::hooks::HookPlan;
use crate::llvm_backend::ir::{int_ty, op_width, FnBuilder};
use crate::x86::types::{Insn, Mnem, Operand};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Context shared across functions emitted in a shard.
pub struct LowerCtx<'a> {
    pub known_funcs: &'a HashSet<u32>,
    /// Maps static Win32 IAT slot VA -> synthetic `API_BASE + idx * 4` dispatch VA.
    /// Imports belonging to mapped guest DLLs (`gimex.dll`, `ijl10.dll`) are intentionally omitted
    /// so calls read the patched guest DLL code VA at runtime via `rt_call_indirect`.
    pub iat_by_va: &'a HashMap<u32, u32>,
    /// Maps static Win32 IAT slot VA -> zero-FFI `InlineApi` shim (16 leaf Win32 APIs).
    pub iat_shims: &'a HashMap<u32, abi::InlineApi>,
    /// Maps FNV-1a-verified `Sims.exe` function entry VA -> Bucket #1 `HookPlan`.
    pub hook_plans: &'a HashMap<u32, HookPlan>,
    /// Read-only PE section VA ranges `(start, end)` eligible for `!invariant.load !0`.
    pub ro_ranges: &'a [(u32, u32)],
    pub checked_memory: bool,
    pub sync_flags_at_boundary: bool,
    /// Emit `minsize optsize` function attributes (used on non-PGO builds to keep `.text <= 25 MiB`).
    pub minsize: bool,
    /// Collects all external `@fn_XXXXXXXX` symbols referenced in this shard.
    pub external_calls: BTreeSet<u32>,
    /// Collects inline IAT shims referenced in this shard.
    pub used_shims: BTreeSet<abi::InlineApi>,
    /// Collects Bucket #1 whole-function hooks referenced in this shard.
    pub used_whole_hooks: BTreeSet<&'static str>,
    /// Collects Bucket #1 mid-function hooks referenced in this shard.
    pub used_mid_hooks: BTreeSet<&'static str>,
}

/// Output of lowering one discovered guest function.
pub struct LoweredFunction {
    pub ir: String,
    /// `(return_va, resume_id)` pairs for warm-boot mid-function resume dispatch.
    pub resume_points: Vec<(u32, u16)>,
}

/// Check whether a function contains any `Call` instructions (needs SEH unwind & resume switch).
fn function_has_calls(blocks: &[Block]) -> bool {
    blocks
        .iter()
        .flat_map(|b| &b.insns)
        .any(|i| i.mnem == Mnem::Call)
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

/// Conservative check whether `ESP` (the stack pointer) might escape into another register
/// or callee. When `false` (leaf function, no `lea` of `esp`/`ebp`, no copy of `esp` to another
/// GPR, no string ops), `[esp+...]` and `push`/`pop` are provably disjoint from non-stack RAM.
fn function_stack_escapes(blocks: &[Block]) -> bool {
    let esp = abi::ESP;
    let ebp = abi::EBP;
    for blk in blocks {
        for insn in &blk.insns {
            match insn.mnem {
                Mnem::Call
                | Mnem::Movs
                | Mnem::Stos
                | Mnem::Lods
                | Mnem::Scas
                | Mnem::Cmps => return true,
                Mnem::Lea => {
                    if let Some(Operand::Mem(m)) = insn.ops.get(1) {
                        if m.base == esp as i8
                            || m.index == esp as i8
                            || m.base == ebp as i8
                            || m.index == ebp as i8
                        {
                            return true;
                        }
                    }
                }
                Mnem::Xchg => {
                    if insn
                        .ops
                        .iter()
                        .any(|op| matches!(op, Operand::Reg { r, .. } if *r == esp))
                    {
                        return true;
                    }
                }
                Mnem::Add | Mnem::Sub | Mnem::And => {
                    // Self-updates like `sub esp, 0x10` or `and esp, -16` do not escape `esp`.
                    if insn
                        .ops
                        .get(1)
                        .is_some_and(|op| matches!(op, Operand::Reg { r, .. } if *r == esp))
                    {
                        return true;
                    }
                }
                Mnem::Push | Mnem::Pop | Mnem::Leave | Mnem::Ret | Mnem::Cmp | Mnem::Test => {
                    // Pushing `esp` itself escapes it.
                    if insn.mnem == Mnem::Push
                        && insn
                            .ops
                            .first()
                            .is_some_and(|op| matches!(op, Operand::Reg { r, .. } if *r == esp))
                    {
                        return true;
                    }
                }
                _ => {
                    // Any other instruction reading `esp` as a register operand conservatively escapes.
                    if insn
                        .ops
                        .iter()
                        .any(|op| matches!(op, Operand::Reg { r, .. } if *r == esp))
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Emit complete LLVM 16 IR for a single discovered guest function.
pub fn lower_function(
    entry_va: u32,
    blocks: &[Block],
    block_index: &HashMap<u32, usize>,
    ctx: &mut LowerCtx<'_>,
) -> LoweredFunction {
    let plan = ctx.hook_plans.get(&entry_va).copied();
    let has_calls = function_has_calls(blocks);
    let fpu_ssa_depths = if plan.is_none() && !has_calls {
        crate::llvm_backend::lower_fpu::analyze_fpu_ssa(entry_va, blocks, block_index)
    } else {
        None
    };
    let mut b = FnBuilder::new(ctx.checked_memory, ctx.sync_flags_at_boundary);
    b.ro_ranges = ctx.ro_ranges.to_vec();
    b.stack_disjoint = !function_stack_escapes(blocks);
    b.begin_function_entry(
        entry_va,
        function_uses_df(blocks),
        has_calls,
        ctx.minsize,
        fpu_ssa_depths.is_some(),
    );
    let entry_split = b.out.len();
    b.terminated = true;

    let mut resume_points: Vec<(u32, u16)> = Vec::new();
    let mut next_resume_id: u16 = 1;

    // Collect mid-function hook jump targets (e.g. SmoothPan `0x004a8d72`) that may sit
    // inside a basic block so we split the block and emit a valid `%bb_XXXXXXXX` label.
    let mut mid_targets: HashSet<u32> = HashSet::new();
    if let Some(p) = plan {
        for mh in p.mid_hooks {
            if !block_index.contains_key(&mh.target)
                && blocks
                    .iter()
                    .any(|blk| blk.insns.iter().any(|i| i.va == mh.target))
            {
                mid_targets.insert(mh.target);
            }
        }
    }

    for block in blocks {
        b.fpu_ssa_depth = fpu_ssa_depths
            .as_ref()
            .and_then(|depths| depths.get(&block.va).copied());
        b.label(&format!("bb_{:08x}", block.va));
        for insn in &block.insns {
            if insn.va != block.va && mid_targets.contains(&insn.va) {
                if !b.terminated {
                    b.line(&format!("br label %bb_{:08x}", insn.va));
                }
                b.label(&format!("bb_{:08x}", insn.va));
            }
            if b.terminated {
                break;
            }
            if let Some(mh) = plan.and_then(|p| p.mid_at(insn.va)) {
                if block_index.contains_key(&mh.target) || mid_targets.contains(&mh.target) {
                    ctx.used_mid_hooks.insert(mh.helper);
                    emit_mid_hook_guard(&mut b, mh);
                }
            }
            lower_insn(
                &mut b,
                insn,
                block_index,
                ctx,
                &mut resume_points,
                &mut next_resume_id,
            );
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

    // Splice entry terminator (either straight jump for leaf functions, or cold resume switch),
    // optionally routing normal entry (`resume_id == 0`) through a Bucket #1 whole-function hook.
    let normal_entry_lbl = if let Some(wh) = plan.and_then(|p| p.whole_func) {
        ctx.used_whole_hooks.insert(wh.helper);
        emit_whole_hook_blocks(&mut b, wh, entry_va);
        "whole_hook_check".to_string()
    } else {
        format!("bb_{entry_va:08x}")
    };

    let mut entry_tail = String::new();
    if resume_points.is_empty() {
        entry_tail.push_str(&format!("  br label %{normal_entry_lbl}\n"));
    } else {
        let resume_off = abi::RESUME_NEXT as usize * 4;
        entry_tail.push_str(&format!(
            "  %res_ptr = getelementptr inbounds i8, ptr %cpu, i64 {resume_off}\n\
             \x20 %res_id = load i32, ptr %res_ptr, align 4\n\
             \x20 %is_res = icmp ne i32 %res_id, 0\n\
             \x20 %esp_init = load i32, ptr %reg.4, align 4\n\
             \x20 %esp_lim = select i1 %is_res, i32 -1, i32 %esp_init\n\
             \x20 store i32 %esp_lim, ptr %entry_sp, align 4\n\
             \x20 br i1 %is_res, label %resume_dispatch, label %{normal_entry_lbl}\n\
             resume_dispatch:\n\
             \x20 store i32 0, ptr %res_ptr, align 4\n\
             \x20 switch i32 %res_id, label %bb_{entry_va:08x} ["
        ));
        for &(_, rid) in &resume_points {
            entry_tail.push_str(&format!(" i32 {rid}, label %resume_{rid}"));
        }
        entry_tail.push_str(" ]\n");

        // Shared cold unwind / abort / fallthrough exit block (one per function, not per call site!)
        b.label("fn_unwind_exit");
        let ab_ptr = b.tmp();
        let ab = b.tmp();
        let is_ab = b.tmp();
        let act_ret = b.load_cpu_reg(abi::ACTUAL_RETURN);
        let no_ret = b.tmp();
        let not_ab = b.tmp();
        let is_fall = b.tmp();
        let ft_lbl = b.lbl("fn_ft");
        let ret_lbl = b.lbl("fn_unw_ret");
        b.line(&format!(
            "{ab_ptr} = getelementptr inbounds i8, ptr %cpu, i64 {}",
            abi::CPU_OFF_ABORT_FLAG
        ));
        b.line(&format!("{ab} = load i32, ptr {ab_ptr}, align 4"));
        b.line(&format!("{is_ab} = icmp ne i32 {ab}, 0"));
        b.line(&format!(
            "{no_ret} = icmp eq i32 {act_ret}, {}",
            abi::ACTUAL_RETURN_NONE as i32
        ));
        b.line(&format!("{not_ab} = xor i1 {is_ab}, true"));
        b.line(&format!("{is_fall} = and i1 {not_ab}, {no_ret}"));
        b.line(&format!(
            "br i1 {is_fall}, label %{ft_lbl}, label %{ret_lbl}"
        ));
        b.label(&ft_lbl);
        b.spill_gprs_to_cpu();
        b.line(&format!(
            "call void @rt_trap(ptr %cpu, i32 {}, i32 {})",
            abi::TRAP_CALL_FALLTHROUGH,
            entry_va as i32
        ));
        b.line(&format!("br label %{ret_lbl}"));
        b.label(&ret_lbl);
        b.emit_ret_state();
    }
    b.out.insert_str(entry_split, &entry_tail);

    b.end_function();
    LoweredFunction {
        ir: b.out,
        resume_points,
    }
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
    resume_points: &mut Vec<(u32, u16)>,
    next_resume_id: &mut u16,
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
                if let Some(api_va) = static_iat_api_va(&insn.ops[0], ctx) {
                    b.spill_gprs_to_cpu();
                    if let Some(shim) = static_iat_shim(&insn.ops[0], ctx) {
                        ctx.used_shims.insert(shim);
                        b.line(&format!(
                            "call void @rt_dispatch_shim_{}(ptr %cpu, ptr %mem, i32 {}, i32 {})",
                            shim.suffix(),
                            api_va as i32,
                            va as i32
                        ));
                    } else {
                        b.line(&format!(
                            "call void @rt_dispatch_import(ptr %cpu, ptr %mem, i32 {}, i32 {})",
                            api_va as i32, va as i32
                        ));
                    }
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
                                sw.push_str(&format!(
                                    " i32 {}, label %bb_{case_va:08x}",
                                    case_va as i32
                                ));
                            }
                        }
                        sw.push_str(" ]");
                        b.line(&sw);
                        b.label(&def_lbl);
                        emit_indirect_tail(b, &target, va);
                    } else {
                        emit_indirect_tail(b, &target, va);
                    }
                }
            }
            b.terminated = true;
        }
        Mnem::Call => {
            let ret_va = insn.va.wrapping_add(insn.size);
            let rid = *next_resume_id;
            *next_resume_id = next_resume_id.saturating_add(1);
            if rid != 0 {
                resume_points.push((ret_va, rid));
            }
            let none_i32 = abi::ACTUAL_RETURN_NONE as i32;

            if let Some(target) = insn.rel {
                // Direct call -> native LLVM direct `call fastcc %GuestState @fn_XXXXXXXX` (single ARM64 `bl`)
                b.push32(&format!("{}", ret_va as i32), va);
                b.store_cpu_reg(abi::ACTUAL_RETURN, &format!("{none_i32}"));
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
                        "call void @rt_call_indirect(ptr %cpu, ptr %mem, i32 {}, i32 {})",
                        target as i32, va as i32
                    ));
                    b.reload_gprs_from_cpu();
                }
            } else if let Some(api_va) = static_iat_api_va(&insn.ops[0], ctx) {
                // Static Win32 IAT call: push ret_va, sync GuestCpu, invoke inline shim or host dispatch_import
                b.push32(&format!("{}", ret_va as i32), va);
                b.store_cpu_reg(abi::ACTUAL_RETURN, &format!("{none_i32}"));
                b.spill_gprs_to_cpu();
                if let Some(shim) = static_iat_shim(&insn.ops[0], ctx) {
                    ctx.used_shims.insert(shim);
                    b.line(&format!(
                        "call void @rt_dispatch_shim_{}(ptr %cpu, ptr %mem, i32 {}, i32 {})",
                        shim.suffix(),
                        api_va as i32,
                        va as i32
                    ));
                } else {
                    b.line(&format!(
                        "call void @rt_dispatch_import(ptr %cpu, ptr %mem, i32 {}, i32 {})",
                        api_va as i32, va as i32
                    ));
                }
                b.reload_gprs_from_cpu();
            } else {
                // Indirect call (`call r32` or `call [m32]`): evaluate target BEFORE pushing ret_va!
                // Uses zero-spill `@rt_icall_fastcc` so 99%+ C++ vtable hits never touch `cpu->regs[]`.
                let target = b.read_operand(&insn.ops[0], 4, va);
                b.push32(&format!("{}", ret_va as i32), va);
                b.store_cpu_reg(abi::ACTUAL_RETURN, &format!("{none_i32}"));
                let [eax, ecx, edx, ebx, sp_bp, si_di] = b.pack_call_args();
                let ret_state = b.tmp();
                b.line(&format!(
                    "{ret_state} = call fastcc %GuestState @rt_icall_fastcc(i32 {eax}, i32 {ecx}, i32 {edx}, i32 {ebx}, i64 {sp_bp}, i64 {si_di}, ptr %cpu, ptr %mem, i32 {target}, i32 {})",
                    va as i32
                ));
                b.unpack_ret_state(&ret_state);
            }
            emit_post_call_check(b, va, ret_va, rid);
        }
        Mnem::Ret => {
            crate::llvm_backend::lower_fpu::flush_fpu_ssa(b);
            let ret_addr = b.pop32(va);
            b.store_cpu_reg(abi::ACTUAL_RETURN, &ret_addr);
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
        Mnem::Fpu => crate::llvm_backend::lower_fpu::lower_fpu_insn(b, insn),

        // --- Explicit traps ---
        Mnem::Ud2 => emit_trap(b, abi::TRAP_UD2, va),
        Mnem::Int3 => emit_trap(b, abi::TRAP_INT3, va),

        // --- Remaining M2 mnemonics (lower_alu + lower_bits_strings) ---
        _ => {
            if !crate::llvm_backend::lower_alu::lower_alu_data_insn(b, insn)
                && !crate::llvm_backend::lower_bits_strings::lower_bits_strings_insn(
                    b,
                    insn,
                    block_index,
                )
            {
                emit_trap(b, abi::TRAP_UNREACHABLE, va);
            }
        }
    }
}

/// Compact post-call SEH unwind & abort check branching to the shared `%fn_unwind_exit` block.
fn emit_post_call_check(b: &mut FnBuilder, _call_va: u32, ret_va: u32, resume_id: u16) {
    let ab_ptr = b.tmp();
    let ab = b.tmp();
    let act_ret = b.load_cpu_reg(abi::ACTUAL_RETURN);
    let ret_diff = b.tmp();
    let ab_or_ret = b.tmp();
    let bad_ret = b.tmp();
    b.line(&format!(
        "{ab_ptr} = getelementptr inbounds i8, ptr %cpu, i64 {}",
        abi::CPU_OFF_ABORT_FLAG
    ));
    b.line(&format!("{ab} = load i32, ptr {ab_ptr}, align 4"));
    b.line(&format!("{ret_diff} = xor i32 {act_ret}, {}", ret_va as i32));
    b.line(&format!("{ab_or_ret} = or i32 {ab}, {ret_diff}"));
    b.line(&format!("{bad_ret} = icmp ne i32 {ab_or_ret}, 0"));

    let cur_sp = b.load_reg32(abi::ESP);
    let lim_sp = b.tmp();
    let unw_sp = b.tmp();
    let need_unwind = b.tmp();
    b.line(&format!("{lim_sp} = load i32, ptr %entry_sp, align 4"));
    b.line(&format!("{unw_sp} = icmp ugt i32 {cur_sp}, {lim_sp}"));
    b.line(&format!("{need_unwind} = or i1 {bad_ret}, {unw_sp}"));

    let ok_lbl = b.lbl("call_ok");
    let res_lbl = if resume_id != 0 {
        format!("resume_{resume_id}")
    } else {
        b.lbl("call_cont")
    };

    b.line(&format!(
        "br i1 {need_unwind}, label %fn_unwind_exit, label %{ok_lbl}"
    ));

    b.label(&ok_lbl);
    b.store_cpu_reg(
        abi::ACTUAL_RETURN,
        &format!("{}", abi::ACTUAL_RETURN_NONE as i32),
    );
    b.line(&format!("br label %{res_lbl}"));

    b.label(&res_lbl);
}

fn static_iat_api_va(op: &Operand, ctx: &LowerCtx<'_>) -> Option<u32> {
    let Operand::Mem(m) = op else {
        return None;
    };
    if m.base == -1 && m.index == -1 && !m.fs && m.size == 4 {
        ctx.iat_by_va.get(&(m.disp as u32)).copied()
    } else {
        None
    }
}

fn static_iat_shim(op: &Operand, ctx: &LowerCtx<'_>) -> Option<abi::InlineApi> {
    let Operand::Mem(m) = op else {
        return None;
    };
    if m.base == -1 && m.index == -1 && !m.fs && m.size == 4 {
        ctx.iat_shims.get(&(m.disp as u32)).copied()
    } else {
        None
    }
}

/// Emit whole-function Bucket #1 hook check/call/hit blocks branched to from `entry` when `resume_id == 0`.
fn emit_whole_hook_blocks(b: &mut FnBuilder, wh: crate::llvm_backend::hooks::WholeHook, entry_va: u32) {
    let call_lbl = b.lbl("whole_hook_call");
    let hit_lbl = b.lbl("whole_hook_hit");
    b.label("whole_hook_check");
    let mp = b.cpu_field_ptr(abi::CPU_OFF_HOOK_MASK);
    let mask = b.tmp();
    let masked = b.tmp();
    let enabled = b.tmp();
    b.line(&format!("{mask} = load i32, ptr {mp}, align 4"));
    b.line(&format!("{masked} = and i32 {mask}, {}", wh.bit as i32));
    b.line(&format!("{enabled} = icmp ne i32 {masked}, 0"));
    b.line(&format!(
        "br i1 {enabled}, label %{call_lbl}, label %bb_{entry_va:08x}"
    ));

    b.label(&call_lbl);
    b.spill_gprs_to_cpu();
    let rc = b.tmp();
    let hit = b.tmp();
    b.line(&format!(
        "{rc} = call i32 @{}(ptr %cpu, ptr %mem, i32 {})",
        wh.helper, entry_va as i32
    ));
    b.reload_gprs_from_cpu();
    b.line(&format!("{hit} = icmp ne i32 {rc}, 0"));
    b.line(&format!(
        "br i1 {hit}, label %{hit_lbl}, label %bb_{entry_va:08x}"
    ));

    b.label(&hit_lbl);
    b.emit_ret_state();
}

/// Emit mid-function Bucket #1 hook guard right before lowering the instruction at `mh.hook_va`.
fn emit_mid_hook_guard(b: &mut FnBuilder, mh: &crate::llvm_backend::hooks::MidHook) {
    let call_lbl = b.lbl("mid_hook_call");
    let hit_lbl = b.lbl("mid_hook_hit");
    let fall_lbl = b.lbl("mid_hook_fall");

    let mp = b.cpu_field_ptr(abi::CPU_OFF_HOOK_MASK);
    let mask = b.tmp();
    let masked = b.tmp();
    let enabled = b.tmp();
    b.line(&format!("{mask} = load i32, ptr {mp}, align 4"));
    b.line(&format!("{masked} = and i32 {mask}, {}", mh.bit as i32));
    b.line(&format!("{enabled} = icmp ne i32 {masked}, 0"));
    b.line(&format!(
        "br i1 {enabled}, label %{call_lbl}, label %{fall_lbl}"
    ));

    b.label(&call_lbl);
    b.spill_gprs_to_cpu();
    if mh.writes_flags {
        let ef = flags::pack_eflags(b);
        b.store_cpu_reg(abi::FLAGS, &ef);
    }
    let rc = b.tmp();
    let hit = b.tmp();
    b.line(&format!("{rc} = call i32 @{}(ptr %cpu, ptr %mem)", mh.helper));
    b.reload_gprs_from_cpu();
    b.line(&format!("{hit} = icmp ne i32 {rc}, 0"));
    b.line(&format!(
        "br i1 {hit}, label %{hit_lbl}, label %{fall_lbl}"
    ));

    b.label(&hit_lbl);
    if mh.writes_flags {
        let ef = b.load_cpu_reg(abi::FLAGS);
        flags::unpack_eflags(b, &ef);
    }
    b.line(&format!("br label %bb_{:08x}", mh.target));

    b.label(&fall_lbl);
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
        let target_s = format!("{}", target as i32);
        emit_indirect_tail(b, &target_s, va);
    }
}

fn emit_indirect_tail(b: &mut FnBuilder, target: &str, va: u32) {
    let [eax, ecx, edx, ebx, sp_bp, si_di] = b.pack_call_args();
    let ret_state = b.tmp();
    b.line(&format!(
        "{ret_state} = tail call fastcc %GuestState @rt_icall_fastcc(i32 {eax}, i32 {ecx}, i32 {edx}, i32 {ebx}, i64 {sp_bp}, i64 {si_di}, ptr %cpu, ptr %mem, i32 {target}, i32 {})",
        va as i32
    ));
    b.line(&format!("ret %GuestState {ret_state}"));
    b.terminated = true;
}
