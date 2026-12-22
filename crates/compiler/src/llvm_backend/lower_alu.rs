//! `M2` Batch 1: x86-32 ALU & data-movement lowering (`MOVSX`..`POPF`).
//!
//! Drop-in module for `lower.rs`. [`lower_alu_data_insn`] lowers the 21 mnemonics that are not
//! covered by the `M1` reference lowerer and returns `true` when it consumed the instruction.
//! Every other `Mnem` returns `false` so the caller can fall through to the remaining `M2`
//! batches. All emission uses native SSA flag slots (`%fl.*`), `@llvm.*.with.overflow.*`
//! intrinsics and LLVM 16 opaque pointers — no `cpu->regs[]` spill on any fast path.

use crate::llvm_backend::abi;
use crate::llvm_backend::flags;
use crate::llvm_backend::ir::{int_ty, op_width, FnBuilder};
use crate::x86::types::{Insn, Mnem, Operand};

/// Lower one x86-32 ALU / data-movement instruction into LLVM 16 IR.
///
/// Returns `true` for the 21 mnemonics owned by this batch, `false` for everything else.
pub fn lower_alu_data_insn(b: &mut FnBuilder, insn: &Insn) -> bool {
    let va = insn.va;

    // `CWD`/`CDQ`/`PUSHAD`/`POPAD`/`PUSHF`/`POPF` are implicit-operand forms; the rest must
    // carry at least one decoded operand (guard keeps malformed streams panic-free).
    let implicit_only = matches!(
        insn.mnem,
        Mnem::Cwde | Mnem::Cdq | Mnem::Pushad | Mnem::Popad | Mnem::Pushf | Mnem::Popf
    );
    if !implicit_only && insn.ops.is_empty() {
        return false;
    }

    match insn.mnem {
        // --- Sign/zero extend & swap ---
        Mnem::Movsx | Mnem::Movzx => {
            let dst_size = op_width(&insn.ops[0]);
            let src_size = op_width(&insn.ops[1]);
            let src = b.read_operand(&insn.ops[1], src_size, va);
            let wide = if src_size == dst_size {
                // `sext i16 to i16` would be invalid IR: pass through unchanged.
                src
            } else {
                let src_ty = int_ty(src_size);
                let dst_ty = int_ty(dst_size);
                let op = if insn.mnem == Mnem::Movsx {
                    "sext"
                } else {
                    "zext"
                };
                let t = b.tmp();
                b.line(&format!("{t} = {op} {src_ty} {src} to {dst_ty}"));
                t
            };
            b.write_operand(&insn.ops[0], dst_size, &wide, va);
        }
        Mnem::Xchg => {
            let size = op_width(&insn.ops[0]);
            // Cache memory EAs first so an exchange can never consume a clobbered address.
            let ea_a = ea_of(b, &insn.ops[0]);
            let ea_b = ea_of(b, &insn.ops[1]);
            let a = read_cached(b, &insn.ops[0], size, va, ea_a.as_deref());
            let c = read_cached(b, &insn.ops[1], size, va, ea_b.as_deref());
            write_cached(b, &insn.ops[1], size, &a, va, ea_b.as_deref());
            write_cached(b, &insn.ops[0], size, &c, va, ea_a.as_deref());
        }
        Mnem::Bswap => {
            let size = op_width(&insn.ops[0]);
            if size == 4 {
                let v = b.read_operand(&insn.ops[0], 4, va);
                let r = b.tmp();
                b.line(&format!("{r} = call i32 @llvm.bswap.i32(i32 {v})"));
                b.write_operand(&insn.ops[0], 4, &r, va);
            } else {
                // Intel leaves the 16-bit BSWAP result undefined; deterministic `0`.
                b.write_operand(&insn.ops[0], size, "0", va);
            }
        }

        // --- Arithmetic & negate/not ---
        Mnem::Adc => {
            let size = op_width(&insn.ops[0]);
            let ty = int_ty(size);
            let lhs = b.read_operand(&insn.ops[0], size, va);
            let rhs = b.read_operand(&insn.ops[1], size, va);
            let cin = b.tmp();
            b.line(&format!("{cin} = load i1, ptr %fl.cf, align 1"));
            let cin_ty = b.tmp();
            b.line(&format!("{cin_ty} = zext i1 {cin} to {ty}"));

            // Two-step widening so `rhs == -1 && cin == 1` cannot lose the carry-out.
            let u1 = b.tmp();
            let t1 = b.tmp();
            let c1 = b.tmp();
            b.line(&format!(
                "{u1} = call {{ {ty}, i1 }} @llvm.uadd.with.overflow.{ty}({ty} {lhs}, {ty} {rhs})"
            ));
            b.line(&format!("{t1} = extractvalue {{ {ty}, i1 }} {u1}, 0"));
            b.line(&format!("{c1} = extractvalue {{ {ty}, i1 }} {u1}, 1"));
            let u2 = b.tmp();
            let res = b.tmp();
            let c2 = b.tmp();
            b.line(&format!(
                "{u2} = call {{ {ty}, i1 }} @llvm.uadd.with.overflow.{ty}({ty} {t1}, {ty} {cin_ty})"
            ));
            b.line(&format!("{res} = extractvalue {{ {ty}, i1 }} {u2}, 0"));
            b.line(&format!("{c2} = extractvalue {{ {ty}, i1 }} {u2}, 1"));
            let cf = b.tmp();
            b.line(&format!("{cf} = or i1 {c1}, {c2}"));
            b.line(&format!("store i1 {cf}, ptr %fl.cf, align 1"));

            // `OF = msb((lhs ^ res) & (rhs ^ res))` is exact for every `cin`.
            let x1 = b.tmp();
            let x2 = b.tmp();
            let both = b.tmp();
            let of = b.tmp();
            b.line(&format!("{x1} = xor {ty} {lhs}, {res}"));
            b.line(&format!("{x2} = xor {ty} {rhs}, {res}"));
            b.line(&format!("{both} = and {ty} {x1}, {x2}"));
            b.line(&format!("{of} = icmp slt {ty} {both}, 0"));
            b.line(&format!("store i1 {of}, ptr %fl.of, align 1"));

            flags::store_zsp(b, size, &res);
            flags::store_af(b, size, &lhs, &rhs, &res);
            b.write_operand(&insn.ops[0], size, &res, va);
        }
        Mnem::Sbb => {
            let size = op_width(&insn.ops[0]);
            let ty = int_ty(size);
            let lhs = b.read_operand(&insn.ops[0], size, va);
            let rhs = b.read_operand(&insn.ops[1], size, va);
            let cin = b.tmp();
            b.line(&format!("{cin} = load i1, ptr %fl.cf, align 1"));
            let cin_ty = b.tmp();
            b.line(&format!("{cin_ty} = zext i1 {cin} to {ty}"));

            let u1 = b.tmp();
            let t1 = b.tmp();
            let b1 = b.tmp();
            b.line(&format!(
                "{u1} = call {{ {ty}, i1 }} @llvm.usub.with.overflow.{ty}({ty} {lhs}, {ty} {rhs})"
            ));
            b.line(&format!("{t1} = extractvalue {{ {ty}, i1 }} {u1}, 0"));
            b.line(&format!("{b1} = extractvalue {{ {ty}, i1 }} {u1}, 1"));
            let u2 = b.tmp();
            let res = b.tmp();
            let b2 = b.tmp();
            b.line(&format!(
                "{u2} = call {{ {ty}, i1 }} @llvm.usub.with.overflow.{ty}({ty} {t1}, {ty} {cin_ty})"
            ));
            b.line(&format!("{res} = extractvalue {{ {ty}, i1 }} {u2}, 0"));
            b.line(&format!("{b2} = extractvalue {{ {ty}, i1 }} {u2}, 1"));
            let cf = b.tmp();
            b.line(&format!("{cf} = or i1 {b1}, {b2}"));
            b.line(&format!("store i1 {cf}, ptr %fl.cf, align 1"));

            // `OF = msb((lhs ^ rhs) & (lhs ^ res))` is exact for every `cin`.
            let x1 = b.tmp();
            let x2 = b.tmp();
            let both = b.tmp();
            let of = b.tmp();
            b.line(&format!("{x1} = xor {ty} {lhs}, {rhs}"));
            b.line(&format!("{x2} = xor {ty} {lhs}, {res}"));
            b.line(&format!("{both} = and {ty} {x1}, {x2}"));
            b.line(&format!("{of} = icmp slt {ty} {both}, 0"));
            b.line(&format!("store i1 {of}, ptr %fl.of, align 1"));

            flags::store_zsp(b, size, &res);
            flags::store_af(b, size, &lhs, &rhs, &res);
            b.write_operand(&insn.ops[0], size, &res, va);
        }
        Mnem::Neg => {
            // `0 - orig` reproduces every NEG flag rule (CF = orig != 0, OF at INT_MIN, AF).
            let size = op_width(&insn.ops[0]);
            let orig = b.read_operand(&insn.ops[0], size, va);
            let res = flags::emit_sub(b, size, "0", &orig);
            b.write_operand(&insn.ops[0], size, &res, va);
        }
        Mnem::Not => {
            let size = op_width(&insn.ops[0]);
            let ty = int_ty(size);
            let v = b.read_operand(&insn.ops[0], size, va);
            let res = b.tmp();
            b.line(&format!("{res} = xor {ty} {v}, -1"));
            // NOT never touches EFLAGS.
            b.write_operand(&insn.ops[0], size, &res, va);
        }

        // --- Multiply ---
        Mnem::Mul => lower_mul(b, insn, false),
        Mnem::Imul => {
            if insn.ops.len() == 1 {
                lower_mul(b, insn, true);
            } else {
                lower_imul_multi(b, insn);
            }
        }

        // --- Divide (with `#DE` traps) ---
        Mnem::Div => lower_div(b, insn, false, va),
        Mnem::Idiv => lower_div(b, insn, true, va),

        // --- Sign extensions ---
        Mnem::Cwde => {
            let ax = b.read_reg(abi::EAX, 2);
            let eax = b.tmp();
            b.line(&format!("{eax} = sext i16 {ax} to i32"));
            b.store_reg32(abi::EAX, &eax);
        }
        Mnem::Cdq => {
            let eax = b.load_reg32(abi::EAX);
            let edx = b.tmp();
            b.line(&format!("{edx} = ashr i32 {eax}, 31"));
            b.store_reg32(abi::EDX, &edx);
        }

        // --- Atomic / exchange ALU ---
        Mnem::Xadd => {
            let size = op_width(&insn.ops[0]);
            let ea_dst = ea_of(b, &insn.ops[0]);
            let dst_val = read_cached(b, &insn.ops[0], size, va, ea_dst.as_deref());
            let src_val = b.read_operand(&insn.ops[1], size, va);
            let sum = flags::emit_add(b, size, &dst_val, &src_val);
            // Source receives the original destination (written first: `xadd eax, eax`).
            b.write_operand(&insn.ops[1], size, &dst_val, va);
            write_cached(b, &insn.ops[0], size, &sum, va, ea_dst.as_deref());
        }
        Mnem::Cmpxchg => {
            let size = op_width(&insn.ops[0]);
            let ty = int_ty(size);
            let ea_dst = ea_of(b, &insn.ops[0]);
            let acc = b.read_reg(abi::EAX, size);
            let dst_val = read_cached(b, &insn.ops[0], size, va, ea_dst.as_deref());
            let src_val = b.read_operand(&insn.ops[1], size, va);
            // Full CMP flag set: ZF = (acc == dst), plus CF/OF/SF/PF/AF.
            let _ = flags::emit_sub(b, size, &acc, &dst_val);

            let eq = b.tmp();
            let eq_lbl = b.lbl("cmpxchg_eq");
            let ne_lbl = b.lbl("cmpxchg_ne");
            let done_lbl = b.lbl("cmpxchg_done");
            b.line(&format!("{eq} = icmp eq {ty} {acc}, {dst_val}"));
            b.line(&format!("br i1 {eq}, label %{eq_lbl}, label %{ne_lbl}"));

            b.label(&eq_lbl);
            write_cached(b, &insn.ops[0], size, &src_val, va, ea_dst.as_deref());
            b.line(&format!("br label %{done_lbl}"));

            b.label(&ne_lbl);
            b.write_reg(abi::EAX, size, &dst_val);
            b.line(&format!("br label %{done_lbl}"));

            b.label(&done_lbl);
        }

        // --- Table lookup ---
        Mnem::Xlat => lower_xlat(b, insn, va),

        // --- Stack & flags bulk ---
        Mnem::Pushad => {
            // PUSHAD stores the pre-instruction ESP, so capture it before the first push.
            let orig_esp = b.load_reg32(abi::ESP);
            for r in [abi::EAX, abi::ECX, abi::EDX, abi::EBX] {
                let v = b.load_reg32(r);
                b.push32(&v, va);
            }
            b.push32(&orig_esp, va);
            for r in [abi::EBP, abi::ESI, abi::EDI] {
                let v = b.load_reg32(r);
                b.push32(&v, va);
            }
        }
        Mnem::Popad => {
            for r in [abi::EDI, abi::ESI, abi::EBP] {
                let v = b.pop32(va);
                b.store_reg32(r, &v);
            }
            // The saved-ESP slot is read (to advance ESP) and discarded.
            let _ = b.pop32(va);
            for r in [abi::EBX, abi::EDX, abi::ECX, abi::EAX] {
                let v = b.pop32(va);
                b.store_reg32(r, &v);
            }
        }
        Mnem::Pushf => {
            let is16 = matches!(insn.ops.first(), Some(Operand::Imm(2)));
            let ef = flags::pack_eflags(b);
            if is16 {
                let ef16 = b.tmp();
                b.line(&format!("{ef16} = trunc i32 {ef} to i16"));
                b.push16(&ef16, va);
            } else {
                b.push32(&ef, va);
            }
        }
        Mnem::Popf => {
            let is16 = matches!(insn.ops.first(), Some(Operand::Imm(2)));
            if is16 {
                let lo16 = b.pop16(va);
                let lo32 = b.tmp();
                let cur = flags::pack_eflags(b);
                let hi = b.tmp();
                let merged = b.tmp();
                b.line(&format!("{lo32} = zext i16 {lo16} to i32"));
                // POPFW only defines EFLAGS[15:0]; bits 31:16 are preserved.
                b.line(&format!("{hi} = and i32 {cur}, -65536"));
                b.line(&format!("{merged} = or i32 {hi}, {lo32}"));
                flags::unpack_eflags(b, &merged);
            } else {
                let ef = b.pop32(va);
                flags::unpack_eflags(b, &ef);
            }
        }

        _ => return false,
    }

    true
}

// --- Local helpers -------------------------------------------------------------

/// Effective address of `op` when it is a memory operand (computed exactly once).
fn ea_of(b: &mut FnBuilder, op: &Operand) -> Option<String> {
    if let Operand::Mem(m) = op {
        Some(b.emit_ea(m))
    } else {
        None
    }
}

/// Read `op` reusing a pre-computed effective address when it is a memory operand.
fn read_cached(
    b: &mut FnBuilder,
    op: &Operand,
    size: u8,
    insn_va: u32,
    ea: Option<&str>,
) -> String {
    match ea {
        Some(addr) if matches!(op, Operand::Mem(_)) => b.load_mem(addr, size, insn_va),
        _ => b.read_operand(op, size, insn_va),
    }
}

/// Write `op` reusing a pre-computed effective address when it is a memory operand.
fn write_cached(
    b: &mut FnBuilder,
    op: &Operand,
    size: u8,
    val: &str,
    insn_va: u32,
    ea: Option<&str>,
) {
    match ea {
        Some(addr) if matches!(op, Operand::Mem(_)) => b.store_mem(addr, size, val, insn_va),
        _ => b.write_operand(op, size, val, insn_va),
    }
}

/// `MUL`/`IMUL` update only `CF` and `OF` (both hold the same "result truncated" predicate).
fn store_cf_of(b: &mut FnBuilder, ovf: &str) {
    b.line(&format!("store i1 {ovf}, ptr %fl.cf, align 1"));
    b.line(&format!("store i1 {ovf}, ptr %fl.of, align 1"));
}

/// One-operand `MUL` (`signed == false`) / `IMUL` (`signed == true`) for 8/16/32-bit.
fn lower_mul(b: &mut FnBuilder, insn: &Insn, signed: bool) {
    let va = insn.va;
    let size = op_width(&insn.ops[0]);
    let rm = b.read_operand(&insn.ops[0], size, va);

    match size {
        1 => {
            // AL * rm8 -> AX. EDX and EAX[31:16] must stay untouched.
            let al = b.read_reg(abi::EAX, 1);
            let a16 = b.tmp();
            let r16 = b.tmp();
            if signed {
                b.line(&format!("{a16} = sext i8 {al} to i16"));
                b.line(&format!("{r16} = sext i8 {rm} to i16"));
            } else {
                b.line(&format!("{a16} = zext i8 {al} to i16"));
                b.line(&format!("{r16} = zext i8 {rm} to i16"));
            }
            let p = b.tmp();
            b.line(&format!("{p} = mul i16 {a16}, {r16}"));
            let ovf = b.tmp();
            if signed {
                let lo = b.tmp();
                let lo_s = b.tmp();
                b.line(&format!("{lo} = trunc i16 {p} to i8"));
                b.line(&format!("{lo_s} = sext i8 {lo} to i16"));
                b.line(&format!("{ovf} = icmp ne i16 {p}, {lo_s}"));
            } else {
                // High byte != 0 <=> product > 0xFF.
                b.line(&format!("{ovf} = icmp ugt i16 {p}, 255"));
            }
            store_cf_of(b, &ovf);
            b.write_reg(abi::EAX, 2, &p);
        }
        2 => {
            // AX * rm16 -> DX:AX.
            let ax = b.read_reg(abi::EAX, 2);
            let a32 = b.tmp();
            let r32 = b.tmp();
            if signed {
                b.line(&format!("{a32} = sext i16 {ax} to i32"));
                b.line(&format!("{r32} = sext i16 {rm} to i32"));
            } else {
                b.line(&format!("{a32} = zext i16 {ax} to i32"));
                b.line(&format!("{r32} = zext i16 {rm} to i32"));
            }
            let p = b.tmp();
            b.line(&format!("{p} = mul i32 {a32}, {r32}"));
            let lo = b.tmp();
            let hi_sh = b.tmp();
            let hi = b.tmp();
            let ovf = b.tmp();
            b.line(&format!("{lo} = trunc i32 {p} to i16"));
            b.line(&format!("{hi_sh} = lshr i32 {p}, 16"));
            b.line(&format!("{hi} = trunc i32 {hi_sh} to i16"));
            if signed {
                let lo_s = b.tmp();
                b.line(&format!("{lo_s} = sext i16 {lo} to i32"));
                b.line(&format!("{ovf} = icmp ne i32 {p}, {lo_s}"));
            } else {
                b.line(&format!("{ovf} = icmp ugt i32 {p}, 65535"));
            }
            store_cf_of(b, &ovf);
            b.write_reg(abi::EAX, 2, &lo);
            b.write_reg(abi::EDX, 2, &hi);
        }
        _ => {
            // EAX * rm32 -> EDX:EAX.
            let eax = b.load_reg32(abi::EAX);
            let a64 = b.tmp();
            let r64 = b.tmp();
            if signed {
                b.line(&format!("{a64} = sext i32 {eax} to i64"));
                b.line(&format!("{r64} = sext i32 {rm} to i64"));
            } else {
                b.line(&format!("{a64} = zext i32 {eax} to i64"));
                b.line(&format!("{r64} = zext i32 {rm} to i64"));
            }
            let p = b.tmp();
            b.line(&format!("{p} = mul i64 {a64}, {r64}"));
            let lo = b.tmp();
            let hi64 = b.tmp();
            let hi = b.tmp();
            let ovf = b.tmp();
            b.line(&format!("{lo} = trunc i64 {p} to i32"));
            b.line(&format!("{hi64} = lshr i64 {p}, 32"));
            b.line(&format!("{hi} = trunc i64 {hi64} to i32"));
            if signed {
                let lo_s = b.tmp();
                b.line(&format!("{lo_s} = sext i32 {lo} to i64"));
                b.line(&format!("{ovf} = icmp ne i64 {p}, {lo_s}"));
            } else {
                b.line(&format!("{ovf} = icmp ne i32 {hi}, 0"));
            }
            store_cf_of(b, &ovf);
            b.store_reg32(abi::EAX, &lo);
            b.store_reg32(abi::EDX, &hi);
        }
    }
}

/// Two- and three-operand `IMUL` (16/32-bit): `dst = src * imm/reg`.
fn lower_imul_multi(b: &mut FnBuilder, insn: &Insn) {
    let va = insn.va;
    let (dst, left, right) = if insn.ops.len() >= 3 {
        (&insn.ops[0], &insn.ops[1], &insn.ops[2])
    } else {
        (&insn.ops[0], &insn.ops[0], &insn.ops[1])
    };
    let size = op_width(dst);
    let lhs = b.read_operand(left, size, va);
    let rhs = b.read_operand(right, size, va);

    if size == 2 {
        let l32 = b.tmp();
        let r32 = b.tmp();
        let p = b.tmp();
        let res = b.tmp();
        let res32 = b.tmp();
        let ovf = b.tmp();
        b.line(&format!("{l32} = sext i16 {lhs} to i32"));
        b.line(&format!("{r32} = sext i16 {rhs} to i32"));
        b.line(&format!("{p} = mul i32 {l32}, {r32}"));
        b.line(&format!("{res} = trunc i32 {p} to i16"));
        b.line(&format!("{res32} = sext i16 {res} to i32"));
        b.line(&format!("{ovf} = icmp ne i32 {p}, {res32}"));
        store_cf_of(b, &ovf);
        b.write_operand(dst, 2, &res, va);
    } else {
        let l64 = b.tmp();
        let r64 = b.tmp();
        let p = b.tmp();
        let res = b.tmp();
        let res64 = b.tmp();
        let ovf = b.tmp();
        b.line(&format!("{l64} = sext i32 {lhs} to i64"));
        b.line(&format!("{r64} = sext i32 {rhs} to i64"));
        b.line(&format!("{p} = mul i64 {l64}, {r64}"));
        b.line(&format!("{res} = trunc i64 {p} to i32"));
        b.line(&format!("{res64} = sext i32 {res} to i64"));
        b.line(&format!("{ovf} = icmp ne i64 {p}, {res64}"));
        store_cf_of(b, &ovf);
        // 32-bit IMUL also produces a defined ZF/SF/PF (matches the differential suite).
        flags::store_zsp(b, 4, &res);
        b.write_operand(dst, 4, &res, va);
    }
}

/// Open the `#DE` trap CFG: branch to a trap block when `cond`, else continue in a fresh block.
fn div_open(b: &mut FnBuilder, cond: &str) -> (String, String) {
    let trap_lbl = b.lbl("div_trap");
    let chk_lbl = b.lbl("div_chk");
    let ok_lbl = b.lbl("div_ok");
    b.line(&format!(
        "br i1 {cond}, label %{trap_lbl}, label %{chk_lbl}"
    ));
    b.label(&chk_lbl);
    (trap_lbl, ok_lbl)
}

/// Close the `#DE` trap CFG: quotient-overflow branch, trap block, then the resume block.
///
/// `emit_trap` spills GPRs inside the trap block only; `EAX`/`EDX` are never written before
/// the checks, so a trapped `DIV`/`IDIV` leaves them architecturally untouched.
fn div_close(b: &mut FnBuilder, trap_lbl: &str, ok_lbl: &str, oob: &str, va: u32) {
    b.line(&format!(
        "br i1 {oob}, label %{trap_lbl}, label %{ok_lbl}"
    ));
    b.label(trap_lbl);
    b.emit_trap(abi::TRAP_DIV_ERROR, va);
    b.label(ok_lbl);
}

/// `DIV` (`signed == false`) / `IDIV` (`signed == true`) with exact `#DE` checks.
fn lower_div(b: &mut FnBuilder, insn: &Insn, signed: bool, va: u32) {
    let size = op_width(&insn.ops[0]);
    let d = b.read_operand(&insn.ops[0], size, va);

    match size {
        1 => {
            // Dividend AX; quotient/remainder are validated in i32.
            let ax = b.read_reg(abi::EAX, 2);
            let num = b.tmp();
            let dv = b.tmp();
            if signed {
                b.line(&format!("{num} = sext i16 {ax} to i32"));
                b.line(&format!("{dv} = sext i8 {d} to i32"));
            } else {
                b.line(&format!("{num} = zext i16 {ax} to i32"));
                b.line(&format!("{dv} = zext i8 {d} to i32"));
            }
            let zero = b.tmp();
            b.line(&format!("{zero} = icmp eq i32 {dv}, 0"));
            let (trap_lbl, ok_lbl) = div_open(b, &zero);

            let q = b.tmp();
            let r = b.tmp();
            let oob = b.tmp();
            if signed {
                let lt = b.tmp();
                let gt = b.tmp();
                b.line(&format!("{q} = sdiv i32 {num}, {dv}"));
                b.line(&format!("{r} = srem i32 {num}, {dv}"));
                b.line(&format!("{lt} = icmp slt i32 {q}, -128"));
                b.line(&format!("{gt} = icmp sgt i32 {q}, 127"));
                b.line(&format!("{oob} = or i1 {lt}, {gt}"));
            } else {
                b.line(&format!("{q} = udiv i32 {num}, {dv}"));
                b.line(&format!("{r} = urem i32 {num}, {dv}"));
                b.line(&format!("{oob} = icmp ugt i32 {q}, 255"));
            }
            div_close(b, &trap_lbl, &ok_lbl, &oob, va);

            // AX = (remainder << 8) | quotient; EDX and EAX[31:16] preserved.
            let q8 = b.tmp();
            let r8 = b.tmp();
            let r16 = b.tmp();
            let r16_sh = b.tmp();
            let q16 = b.tmp();
            let ax_out = b.tmp();
            b.line(&format!("{q8} = trunc i32 {q} to i8"));
            b.line(&format!("{r8} = trunc i32 {r} to i8"));
            b.line(&format!("{r16} = zext i8 {r8} to i16"));
            b.line(&format!("{r16_sh} = shl i16 {r16}, 8"));
            b.line(&format!("{q16} = zext i8 {q8} to i16"));
            b.line(&format!("{ax_out} = or i16 {r16_sh}, {q16}"));
            b.write_reg(abi::EAX, 2, &ax_out);
        }
        2 => {
            // Dividend DX:AX widened to i64 (avoids INT32_MIN / -1 UB entirely).
            let ax = b.read_reg(abi::EAX, 2);
            let dx = b.read_reg(abi::EDX, 2);
            let ax32 = b.tmp();
            let dx32 = b.tmp();
            let dx_hi = b.tmp();
            let num32 = b.tmp();
            let num = b.tmp();
            let dv = b.tmp();
            b.line(&format!("{ax32} = zext i16 {ax} to i32"));
            b.line(&format!("{dx32} = zext i16 {dx} to i32"));
            b.line(&format!("{dx_hi} = shl i32 {dx32}, 16"));
            b.line(&format!("{num32} = or i32 {dx_hi}, {ax32}"));
            if signed {
                b.line(&format!("{num} = sext i32 {num32} to i64"));
                b.line(&format!("{dv} = sext i16 {d} to i64"));
            } else {
                b.line(&format!("{num} = zext i32 {num32} to i64"));
                b.line(&format!("{dv} = zext i16 {d} to i64"));
            }
            let zero = b.tmp();
            b.line(&format!("{zero} = icmp eq i64 {dv}, 0"));
            let (trap_lbl, ok_lbl) = div_open(b, &zero);

            let q = b.tmp();
            let r = b.tmp();
            let oob = b.tmp();
            if signed {
                let lt = b.tmp();
                let gt = b.tmp();
                b.line(&format!("{q} = sdiv i64 {num}, {dv}"));
                b.line(&format!("{r} = srem i64 {num}, {dv}"));
                b.line(&format!("{lt} = icmp slt i64 {q}, -32768"));
                b.line(&format!("{gt} = icmp sgt i64 {q}, 32767"));
                b.line(&format!("{oob} = or i1 {lt}, {gt}"));
            } else {
                b.line(&format!("{q} = udiv i64 {num}, {dv}"));
                b.line(&format!("{r} = urem i64 {num}, {dv}"));
                b.line(&format!("{oob} = icmp ugt i64 {q}, 65535"));
            }
            div_close(b, &trap_lbl, &ok_lbl, &oob, va);

            let q16 = b.tmp();
            let r16 = b.tmp();
            b.line(&format!("{q16} = trunc i64 {q} to i16"));
            b.line(&format!("{r16} = trunc i64 {r} to i16"));
            b.write_reg(abi::EAX, 2, &q16);
            b.write_reg(abi::EDX, 2, &r16);
        }
        _ => {
            // Dividend EDX:EAX as a 64-bit value (bit-identical for signed & unsigned).
            let eax = b.load_reg32(abi::EAX);
            let edx = b.load_reg32(abi::EDX);
            let eax64 = b.tmp();
            let edx64 = b.tmp();
            let edx_hi = b.tmp();
            let num = b.tmp();
            let dv = b.tmp();
            b.line(&format!("{eax64} = zext i32 {eax} to i64"));
            b.line(&format!("{edx64} = zext i32 {edx} to i64"));
            b.line(&format!("{edx_hi} = shl i64 {edx64}, 32"));
            b.line(&format!("{num} = or i64 {edx_hi}, {eax64}"));
            if signed {
                b.line(&format!("{dv} = sext i32 {d} to i64"));
            } else {
                b.line(&format!("{dv} = zext i32 {d} to i64"));
            }
            let zero = b.tmp();
            b.line(&format!("{zero} = icmp eq i64 {dv}, 0"));
            let mut bad = zero;
            if signed {
                // IDIV i64::MIN by -1 would be LLVM UB / SIGFPE: trap it as `#DE` first.
                let is_min = b.tmp();
                let is_m1 = b.tmp();
                let both = b.tmp();
                let any = b.tmp();
                b.line(&format!(
                    "{is_min} = icmp eq i64 {num}, -9223372036854775808"
                ));
                b.line(&format!("{is_m1} = icmp eq i64 {dv}, -1"));
                b.line(&format!("{both} = and i1 {is_min}, {is_m1}"));
                b.line(&format!("{any} = or i1 {bad}, {both}"));
                bad = any;
            }
            let (trap_lbl, ok_lbl) = div_open(b, &bad);

            let q = b.tmp();
            let r = b.tmp();
            let oob = b.tmp();
            if signed {
                let lt = b.tmp();
                let gt = b.tmp();
                b.line(&format!("{q} = sdiv i64 {num}, {dv}"));
                b.line(&format!("{r} = srem i64 {num}, {dv}"));
                b.line(&format!("{lt} = icmp slt i64 {q}, -2147483648"));
                b.line(&format!("{gt} = icmp sgt i64 {q}, 2147483647"));
                b.line(&format!("{oob} = or i1 {lt}, {gt}"));
            } else {
                b.line(&format!("{q} = udiv i64 {num}, {dv}"));
                b.line(&format!("{r} = urem i64 {num}, {dv}"));
                b.line(&format!("{oob} = icmp ugt i64 {q}, 4294967295"));
            }
            div_close(b, &trap_lbl, &ok_lbl, &oob, va);

            let lo = b.tmp();
            let rem = b.tmp();
            b.line(&format!("{lo} = trunc i64 {q} to i32"));
            b.line(&format!("{rem} = trunc i64 {r} to i32"));
            b.store_reg32(abi::EAX, &lo);
            b.store_reg32(abi::EDX, &rem);
        }
    }
}

/// `XLAT`: `AL = mem[{fs:}(E)BX + AL]` with x86 16-bit address-size wraparound.
fn lower_xlat(b: &mut FnBuilder, insn: &Insn, va: u32) {
    let al = b.read_reg(abi::EAX, 1);
    let al32 = b.tmp();
    b.line(&format!("{al32} = zext i8 {al} to i32"));
    let ebx = b.load_reg32(abi::EBX);
    let mut addr = b.tmp();
    if matches!(insn.ops.get(1), Some(Operand::Imm(16))) {
        // 16-bit address size: BX + AL wraps modulo 0x10000.
        let bx = b.tmp();
        let sum = b.tmp();
        b.line(&format!("{bx} = and i32 {ebx}, 65535"));
        b.line(&format!("{sum} = add i32 {bx}, {al32}"));
        b.line(&format!("{addr} = and i32 {sum}, 65535"));
    } else {
        b.line(&format!("{addr} = add i32 {ebx}, {al32}"));
    }
    if matches!(insn.ops.first(), Some(Operand::Mem(m)) if m.fs) {
        let teb = b.load_cpu_reg(abi::TEB_BASE);
        let biased = b.tmp();
        b.line(&format!("{biased} = add i32 {teb}, {addr}"));
        addr = biased;
    }
    let val = b.load_mem(&addr, 1, va);
    b.write_reg(abi::EAX, 1, &val);
}
