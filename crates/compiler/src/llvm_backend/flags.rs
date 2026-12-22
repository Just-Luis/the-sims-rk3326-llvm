//! Native LLVM SSA flag lowering (`@llvm.{u,s}{add,sub}.with.overflow` + `icmp`).
//!
//! Dead flags (`PF`, `AF`, unused `OF`/`CF`) are completely deleted by LLVM `mem2reg` + DCE,
//! while live flags fold directly into ARM64 `adds`/`subs`/`cmp`/`tst` + `b.cond`/`cset`.

use crate::llvm_backend::abi;
use crate::llvm_backend::ir::{int_ty, FnBuilder};

/// Store `ZF`, `SF`, and lazy `PF` byte for an integer result of width `size` (`1 | 2 | 4`).
pub fn store_zsp(b: &mut FnBuilder, size: u8, res: &str) {
    let ty = int_ty(size);
    let zf = b.tmp();
    let sf = b.tmp();
    b.line(&format!("{zf} = icmp eq {ty} {res}, 0"));
    b.line(&format!("{sf} = icmp slt {ty} {res}, 0"));
    b.line(&format!("store i1 {zf}, ptr %fl.zf, align 1"));
    b.line(&format!("store i1 {sf}, ptr %fl.sf, align 1"));
    if size == 1 {
        b.line(&format!("store i8 {res}, ptr %fl.pf_byte, align 1"));
    } else {
        let pfb = b.tmp();
        b.line(&format!("{pfb} = trunc {ty} {res} to i8"));
        b.line(&format!("store i8 {pfb}, ptr %fl.pf_byte, align 1"));
    }
}

/// Store `AF` (auxiliary half-carry from bit 3 to bit 4: `((lhs ^ rhs ^ res) & 0x10) != 0`).
pub fn store_af(b: &mut FnBuilder, size: u8, lhs: &str, rhs: &str, res: &str) {
    let ty = int_ty(size);
    let x1 = b.tmp();
    let x2 = b.tmp();
    let masked = b.tmp();
    let af = b.tmp();
    b.line(&format!("{x1} = xor {ty} {lhs}, {rhs}"));
    b.line(&format!("{x2} = xor {ty} {x1}, {res}"));
    b.line(&format!("{masked} = and {ty} {x2}, 16"));
    b.line(&format!("{af} = icmp ne {ty} {masked}, 0"));
    b.line(&format!("store i1 {af}, ptr %fl.af, align 1"));
}

/// `lhs + rhs` with full x86 arithmetic flags (`CF`, `OF`, `ZF`, `SF`, `PF`, `AF`).
pub fn emit_add(b: &mut FnBuilder, size: u8, lhs: &str, rhs: &str) -> String {
    let ty = int_ty(size);
    let uagg = b.tmp();
    let res = b.tmp();
    let cf = b.tmp();
    let sagg = b.tmp();
    let of = b.tmp();
    b.line(&format!(
        "{uagg} = call {{ {ty}, i1 }} @llvm.uadd.with.overflow.{ty}({ty} {lhs}, {ty} {rhs})"
    ));
    b.line(&format!("{res} = extractvalue {{ {ty}, i1 }} {uagg}, 0"));
    b.line(&format!("{cf} = extractvalue {{ {ty}, i1 }} {uagg}, 1"));
    b.line(&format!(
        "{sagg} = call {{ {ty}, i1 }} @llvm.sadd.with.overflow.{ty}({ty} {lhs}, {ty} {rhs})"
    ));
    b.line(&format!("{of} = extractvalue {{ {ty}, i1 }} {sagg}, 1"));
    b.line(&format!("store i1 {cf}, ptr %fl.cf, align 1"));
    b.line(&format!("store i1 {of}, ptr %fl.of, align 1"));
    store_zsp(b, size, &res);
    store_af(b, size, lhs, rhs, &res);
    res
}

/// `lhs - rhs` with full x86 arithmetic flags (`CF`, `OF`, `ZF`, `SF`, `PF`, `AF`).
pub fn emit_sub(b: &mut FnBuilder, size: u8, lhs: &str, rhs: &str) -> String {
    let ty = int_ty(size);
    let uagg = b.tmp();
    let res = b.tmp();
    let cf = b.tmp();
    let sagg = b.tmp();
    let of = b.tmp();
    b.line(&format!(
        "{uagg} = call {{ {ty}, i1 }} @llvm.usub.with.overflow.{ty}({ty} {lhs}, {ty} {rhs})"
    ));
    b.line(&format!("{res} = extractvalue {{ {ty}, i1 }} {uagg}, 0"));
    b.line(&format!("{cf} = extractvalue {{ {ty}, i1 }} {uagg}, 1"));
    b.line(&format!(
        "{sagg} = call {{ {ty}, i1 }} @llvm.ssub.with.overflow.{ty}({ty} {lhs}, {ty} {rhs})"
    ));
    b.line(&format!("{of} = extractvalue {{ {ty}, i1 }} {sagg}, 1"));
    b.line(&format!("store i1 {cf}, ptr %fl.cf, align 1"));
    b.line(&format!("store i1 {of}, ptr %fl.of, align 1"));
    store_zsp(b, size, &res);
    store_af(b, size, lhs, rhs, &res);
    res
}

/// `lhs +/- 1` for `INC` / `DEC`: updates `OF`, `ZF`, `SF`, `PF`, `AF` and preserves `CF`.
pub fn emit_inc_dec(b: &mut FnBuilder, size: u8, lhs: &str, is_dec: bool) -> String {
    let ty = int_ty(size);
    let intr = if is_dec { "ssub" } else { "sadd" };
    let sagg = b.tmp();
    let res = b.tmp();
    let of = b.tmp();
    b.line(&format!(
        "{sagg} = call {{ {ty}, i1 }} @llvm.{intr}.with.overflow.{ty}({ty} {lhs}, {ty} 1)"
    ));
    b.line(&format!("{res} = extractvalue {{ {ty}, i1 }} {sagg}, 0"));
    b.line(&format!("{of} = extractvalue {{ {ty}, i1 }} {sagg}, 1"));
    b.line(&format!("store i1 {of}, ptr %fl.of, align 1"));
    store_zsp(b, size, &res);
    store_af(b, size, lhs, "1", &res);
    res
}

/// Bitwise logic flags (`AND`, `OR`, `XOR`, `TEST`): `CF = 0`, `OF = 0`, updates `ZF`, `SF`, `PF`.
pub fn emit_logic_flags(b: &mut FnBuilder, size: u8, res: &str) {
    b.line("store i1 false, ptr %fl.cf, align 1");
    b.line("store i1 false, ptr %fl.of, align 1");
    store_zsp(b, size, res);
}

/// Exact x86 `SHL` with `count & 31` masking and zero-count flag preservation.
pub fn emit_shl(b: &mut FnBuilder, size: u8, val: &str, raw_count_i8: &str) -> String {
    let ty = int_ty(size);
    let bits: u32 = u32::from(size) * 8;
    let cnt32 = b.tmp();
    let cnt = b.tmp();
    let is_zero = b.tmp();
    b.line(&format!("{cnt32} = zext i8 {raw_count_i8} to i32"));
    b.line(&format!("{cnt} = and i32 {cnt32}, 31"));
    b.line(&format!("{is_zero} = icmp eq i32 {cnt}, 0"));

    // Compute shifted result in i32 (safe even when size < 4 and cnt >= bits)
    let val32 = if size == 4 {
        val.to_string()
    } else {
        let z = b.tmp();
        b.line(&format!("{z} = zext {ty} {val} to i32"));
        z
    };
    let shifted32 = b.tmp();
    b.line(&format!("{shifted32} = shl i32 {val32}, {cnt}"));
    let res = if size == 4 {
        shifted32.clone()
    } else {
        let tr = b.tmp();
        b.line(&format!("{tr} = trunc i32 {shifted32} to {ty}"));
        tr
    };

    // Only update flags when (count & 31) != 0
    let upd_lbl = b.lbl("shl_fl");
    let done_lbl = b.lbl("shl_done");
    b.line(&format!(
        "br i1 {is_zero}, label %{done_lbl}, label %{upd_lbl}"
    ));

    b.label(&upd_lbl);
    // CF = last bit shifted out = ((val32 >> (bits - cnt)) & 1) if cnt <= bits else 0
    let in_range = b.tmp();
    let shift_amt = b.tmp();
    let safe_shift = b.tmp();
    let shifted_out = b.tmp();
    let cf_bit = b.tmp();
    let cf_raw = b.tmp();
    let cf = b.tmp();
    b.line(&format!("{in_range} = icmp ule i32 {cnt}, {bits}"));
    b.line(&format!("{shift_amt} = sub i32 {bits}, {cnt}"));
    b.line(&format!(
        "{safe_shift} = select i1 {in_range}, i32 {shift_amt}, i32 0"
    ));
    b.line(&format!("{shifted_out} = lshr i32 {val32}, {safe_shift}"));
    b.line(&format!("{cf_bit} = and i32 {shifted_out}, 1"));
    b.line(&format!("{cf_raw} = icmp ne i32 {cf_bit}, 0"));
    b.line(&format!("{cf} = and i1 {in_range}, {cf_raw}"));
    b.line(&format!("store i1 {cf}, ptr %fl.cf, align 1"));

    // OF = (res_msb != CF)
    let msb = b.tmp();
    let of = b.tmp();
    b.line(&format!("{msb} = icmp slt {ty} {res}, 0"));
    b.line(&format!("{of} = xor i1 {msb}, {cf}"));
    b.line(&format!("store i1 {of}, ptr %fl.of, align 1"));

    store_zsp(b, size, &res);
    b.line(&format!("br label %{done_lbl}"));

    b.label(&done_lbl);
    res
}

/// Evaluate x86 parity flag `PF` (`true` iff low 8 bits of `%fl.pf_byte` have even popcount).
pub fn load_pf(b: &mut FnBuilder) -> String {
    let byte = b.tmp();
    let cnt = b.tmp();
    let odd = b.tmp();
    let pf = b.tmp();
    b.line(&format!("{byte} = load i8, ptr %fl.pf_byte, align 1"));
    b.line(&format!("{cnt} = call i8 @llvm.ctpop.i8(i8 {byte})"));
    b.line(&format!("{odd} = and i8 {cnt}, 1"));
    b.line(&format!("{pf} = icmp eq i8 {odd}, 0"));
    pf
}

/// Evaluate an x86 condition code `cc` (`0..=15`) to an `i1` SSA value.
pub fn emit_cc(b: &mut FnBuilder, cc: u8) -> String {
    let load_flag = |b: &mut FnBuilder, slot: &str| {
        let t = b.tmp();
        b.line(&format!("{t} = load i1, ptr {slot}, align 1"));
        t
    };
    let invert = |b: &mut FnBuilder, v: String| {
        let t = b.tmp();
        b.line(&format!("{t} = xor i1 {v}, true"));
        t
    };
    match cc {
        0 => load_flag(b, "%fl.of"),                 // O
        1 => {
            let v = load_flag(b, "%fl.of");
            invert(b, v)                             // NO
        }
        2 => load_flag(b, "%fl.cf"),                 // B / C
        3 => {
            let v = load_flag(b, "%fl.cf");
            invert(b, v)                             // AE / NC
        }
        4 => load_flag(b, "%fl.zf"),                 // E / Z
        5 => {
            let v = load_flag(b, "%fl.zf");
            invert(b, v)                             // NE / NZ
        }
        6 => {
            let cf = load_flag(b, "%fl.cf");
            let zf = load_flag(b, "%fl.zf");
            let r = b.tmp();
            b.line(&format!("{r} = or i1 {cf}, {zf}"));
            r                                        // BE
        }
        7 => {
            let cf = load_flag(b, "%fl.cf");
            let zf = load_flag(b, "%fl.zf");
            let any = b.tmp();
            b.line(&format!("{any} = or i1 {cf}, {zf}"));
            invert(b, any)                           // A
        }
        8 => load_flag(b, "%fl.sf"),                 // S
        9 => {
            let v = load_flag(b, "%fl.sf");
            invert(b, v)                             // NS
        }
        10 => load_pf(b),                            // P
        11 => {
            let v = load_pf(b);
            invert(b, v)                             // NP
        }
        12 => {
            let sf = load_flag(b, "%fl.sf");
            let of = load_flag(b, "%fl.of");
            let r = b.tmp();
            b.line(&format!("{r} = xor i1 {sf}, {of}"));
            r                                        // L
        }
        13 => {
            let sf = load_flag(b, "%fl.sf");
            let of = load_flag(b, "%fl.of");
            let r = b.tmp();
            b.line(&format!("{r} = icmp eq i1 {sf}, {of}"));
            r                                        // GE
        }
        14 => {
            let zf = load_flag(b, "%fl.zf");
            let sf = load_flag(b, "%fl.sf");
            let of = load_flag(b, "%fl.of");
            let lt = b.tmp();
            let r = b.tmp();
            b.line(&format!("{lt} = xor i1 {sf}, {of}"));
            b.line(&format!("{r} = or i1 {zf}, {lt}"));
            r                                        // LE
        }
        15 => {
            let zf = load_flag(b, "%fl.zf");
            let sf = load_flag(b, "%fl.sf");
            let of = load_flag(b, "%fl.of");
            let lt = b.tmp();
            let le = b.tmp();
            b.line(&format!("{lt} = xor i1 {sf}, {of}"));
            b.line(&format!("{le} = or i1 {zf}, {lt}"));
            invert(b, le)                            // G
        }
        _ => panic!("invalid x86 condition code {cc}"),
    }
}

/// `SAHF`: load `SF`, `ZF`, `AF`, `PF`, `CF` from `AH` (`r = 4, size = 1`).
pub fn emit_sahf(b: &mut FnBuilder) {
    let ah = b.read_reg(4, 1);
    let bit = |b: &mut FnBuilder, mask: u8| {
        let m = b.tmp();
        let flag = b.tmp();
        b.line(&format!("{m} = and i8 {ah}, {mask}"));
        b.line(&format!("{flag} = icmp ne i8 {m}, 0"));
        flag
    };
    let cf = bit(b, 0x01);
    let pf = bit(b, 0x04);
    let af = bit(b, 0x10);
    let zf = bit(b, 0x40);
    let sf = bit(b, 0x80);
    b.line(&format!("store i1 {cf}, ptr %fl.cf, align 1"));
    b.line(&format!("store i1 {af}, ptr %fl.af, align 1"));
    b.line(&format!("store i1 {zf}, ptr %fl.zf, align 1"));
    b.line(&format!("store i1 {sf}, ptr %fl.sf, align 1"));
    // PF=1 (even parity) -> pf_byte = 0; PF=0 (odd parity) -> pf_byte = 1
    let pfb = b.tmp();
    b.line(&format!("{pfb} = select i1 {pf}, i8 0, i8 1"));
    b.line(&format!("store i8 {pfb}, ptr %fl.pf_byte, align 1"));
}

/// `LAHF`: store `SF:ZF:0:AF:0:PF:1:CF` into `AH`.
pub fn emit_lahf(b: &mut FnBuilder) {
    let pack_bit = |b: &mut FnBuilder, flag: &str, bit_val: u8, acc: &str| {
        let v = b.tmp();
        let out = b.tmp();
        b.line(&format!("{v} = select i1 {flag}, i8 {bit_val}, i8 0"));
        b.line(&format!("{out} = or i8 {acc}, {v}"));
        out
    };
    let cf = b.tmp();
    let af = b.tmp();
    let zf = b.tmp();
    let sf = b.tmp();
    b.line(&format!("{cf} = load i1, ptr %fl.cf, align 1"));
    b.line(&format!("{af} = load i1, ptr %fl.af, align 1"));
    b.line(&format!("{zf} = load i1, ptr %fl.zf, align 1"));
    b.line(&format!("{sf} = load i1, ptr %fl.sf, align 1"));
    let pf = load_pf(b);
    let mut acc = "2".to_string(); // reserved bit 1 always 1
    acc = pack_bit(b, &cf, 0x01, &acc);
    acc = pack_bit(b, &pf, 0x04, &acc);
    acc = pack_bit(b, &af, 0x10, &acc);
    acc = pack_bit(b, &zf, 0x40, &acc);
    acc = pack_bit(b, &sf, 0x80, &acc);
    b.write_reg(4, 1, &acc);
}

/// Pack current SSA flags (plus preserved non-status bits in `%fl.upper`) into a 32-bit EFLAGS value.
pub fn pack_eflags(b: &mut FnBuilder) -> String {
    let pack_bit = |b: &mut FnBuilder, flag: &str, mask: u32, acc: &str| {
        let v = b.tmp();
        let out = b.tmp();
        b.line(&format!("{v} = select i1 {flag}, i32 {mask}, i32 0"));
        b.line(&format!("{out} = or i32 {acc}, {v}"));
        out
    };
    let upper = b.tmp();
    let base = b.tmp();
    let cf = b.tmp();
    let af = b.tmp();
    let zf = b.tmp();
    let sf = b.tmp();
    let df = b.tmp();
    let of = b.tmp();
    b.line(&format!("{upper} = load i32, ptr %fl.upper, align 4"));
    b.line(&format!("{base} = or i32 {upper}, {}", abi::EFLAG_RESERVED1));
    b.line(&format!("{cf} = load i1, ptr %fl.cf, align 1"));
    b.line(&format!("{af} = load i1, ptr %fl.af, align 1"));
    b.line(&format!("{zf} = load i1, ptr %fl.zf, align 1"));
    b.line(&format!("{sf} = load i1, ptr %fl.sf, align 1"));
    b.line(&format!("{df} = load i1, ptr %fl.df, align 1"));
    b.line(&format!("{of} = load i1, ptr %fl.of, align 1"));
    let pf = load_pf(b);
    let mut acc = base;
    acc = pack_bit(b, &cf, abi::EFLAG_CF, &acc);
    acc = pack_bit(b, &pf, abi::EFLAG_PF, &acc);
    acc = pack_bit(b, &af, abi::EFLAG_AF, &acc);
    acc = pack_bit(b, &zf, abi::EFLAG_ZF, &acc);
    acc = pack_bit(b, &sf, abi::EFLAG_SF, &acc);
    acc = pack_bit(b, &df, abi::EFLAG_DF, &acc);
    acc = pack_bit(b, &of, abi::EFLAG_OF, &acc);
    acc
}

/// Unpack a 32-bit x86 EFLAGS value into SSA flag slots and preserve non-status bits in `%fl.upper`.
pub fn unpack_eflags(b: &mut FnBuilder, eflags: &str) {
    let bit = |b: &mut FnBuilder, mask: u32| {
        let m = b.tmp();
        let flag = b.tmp();
        b.line(&format!("{m} = and i32 {eflags}, {mask}"));
        b.line(&format!("{flag} = icmp ne i32 {m}, 0"));
        flag
    };
    let upper = b.tmp();
    // Preserve all bits outside CF|PF|AF|ZF|SF|DF|OF (0x0CD5)
    b.line(&format!("{upper} = and i32 {eflags}, -3286"));
    b.line(&format!("store i32 {upper}, ptr %fl.upper, align 4"));
    let cf = bit(b, abi::EFLAG_CF);
    let pf = bit(b, abi::EFLAG_PF);
    let af = bit(b, abi::EFLAG_AF);
    let zf = bit(b, abi::EFLAG_ZF);
    let sf = bit(b, abi::EFLAG_SF);
    let df = bit(b, abi::EFLAG_DF);
    let of = bit(b, abi::EFLAG_OF);
    b.line(&format!("store i1 {cf}, ptr %fl.cf, align 1"));
    b.line(&format!("store i1 {af}, ptr %fl.af, align 1"));
    b.line(&format!("store i1 {zf}, ptr %fl.zf, align 1"));
    b.line(&format!("store i1 {sf}, ptr %fl.sf, align 1"));
    b.line(&format!("store i1 {df}, ptr %fl.df, align 1"));
    b.line(&format!("store i1 {of}, ptr %fl.of, align 1"));
    let pfb = b.tmp();
    b.line(&format!("{pfb} = select i1 {pf}, i8 0, i8 1"));
    b.line(&format!("store i8 {pfb}, ptr %fl.pf_byte, align 1"));
}
