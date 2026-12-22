//! `M2` Batch 5: complete x87 FPU differential test suite + all-ISA Cortex-A35 ThinLTO binary gate.
//!
//! Every case below is a self-contained x86-32 function (ending in `0xC3` `ret`) that is decoded by
//! the real frontend, lowered to LLVM 16 IR, verified with `llvm-as-16` / `opt-16 -passes=verify`,
//! linked with `-flto=thin` through `ninja`, and executed through `dlopen` by the shared harness in
//! `tests.rs`.  Memory forms use `[edx]` (`mod=00, rm=2`) unless noted; `[ecx]` is `rm=1`,
//! `[ebx]` is `rm=3`.
//!
//! Coverage:
//! - `0xD8`/`0xDC`/`0xDA`/`0xDE` memory arithmetic + compare (all 8 `reg_field` ops, `m32f`/`m64f`/`i32`/`i16`).
//! - `0xD9`/`0xDB`/`0xDD`/`0xDF` loads/stores, `fild`/`fist`/`fistp` (`m16`/`m32`/`m64`) and integer
//!   saturation (`INT*_MIN` + `FP_STATUS` IE bit 0).
//! - All four x87 rounding modes on `frndint` and `fistp m32`.
//! - Reversed `0xDC`/`0xDE` `fsub`/`fsubr`/`fdiv`/`fdivr` register direction, stack ops, constants.
//! - `fcom`/`fcomp`/`fcompp`/`fucom*`/`ftst`/`fxam`, `fnstsw ax`+`sahf` branching, `fnstsw m16`,
//!   `fldcw`/`fnstcw`/`fnclex`/`fninit`.
//! - libm transcendentals, `fscale`, `fprem`/`fprem1`, `m80` extended floats, `fnstenv`/`fldenv`,
//!   `fnsave`/`frstor`.

use super::abi;
use super::tests::{has_tool, run_llvm_diff_cases, CaseResult, DiffCase};
use crate::frontend::blocks::split_blocks;
use crate::frontend::DiscoveredFunctions;
use crate::guestmem::GuestMem;
use crate::llvm_backend::{emit_from_discovered, LlvmBackendConfig, TargetArch};
use std::collections::HashMap;
use std::process::Command;

/// Guest scratch addresses used by the memory-form cases (inside the 64 KiB diff RAM).
const MEM0: u32 = 0x3000;
const MEM1: u32 = 0x3100;
const MEM2: u32 = 0x3200;

/// Rounding-control bits inside `cpu.fp_control` (`0x027F | mode`).
const RC_NEAREST: u32 = 0x0000;
const RC_FLOOR: u32 = 0x0400;
const RC_CEIL: u32 = 0x0800;
const RC_TRUNC: u32 = 0x0C00;

/// `LSE` mnemonics that must never appear in a Cortex-A35 build (`ADR-004`).
const LSE_MNEMONICS: [&str; 10] = [
    "ldadd", "ldclr", "ldeor", "ldset", "ldsmax", "ldsmin", "ldumax", "ldumin", "swp", "cas",
];

// ---------------------------------------------------------------------------------------------
// Local test helpers (the shared harness lives in `tests.rs`).
// ---------------------------------------------------------------------------------------------

/// Read logical `ST(k)` (physical slot `(FP_TOP + k) & 7`).
fn st(res: &CaseResult, k: usize) -> f64 {
    res.fp_regs[(res.regs[abi::FP_TOP as usize] as usize + k) & 7]
}

fn f32b(v: f32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn f64b(v: f64) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn i16b(v: i16) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn i32b(v: i32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn i64b(v: i64) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

/// Tolerance comparison (`NaN` matches `NaN`).
fn close(a: f64, b: f64, tol: f64) -> bool {
    (a.is_nan() && b.is_nan()) || (a - b).abs() <= tol
}

/// Build a case with `FP_TOP = top` and `ST(k) = st_vals[k]`.
fn case_st(name: &'static str, code: Vec<u8>, top: u32, st_vals: &[(usize, f64)]) -> DiffCase {
    let mut c = DiffCase::new(name, code);
    c.regs[abi::FP_TOP as usize] = top;
    for &(k, v) in st_vals {
        c.fp_regs[(top as usize + k) & 7] = v;
    }
    c
}

/// `[edx] = data` case with `ST(0) = st0`.
fn mem_data_case(name: &'static str, code: Vec<u8>, st0: f64, data: Vec<u8>) -> DiffCase {
    let mut c = case_st(name, code, 0, &[(0, st0)]);
    c.regs[abi::EDX as usize] = MEM0;
    c.mem_writes.push((MEM0, data));
    c
}

/// Store case: `[edx]` is read back as `len` bytes, `ST(0) = st0`.
fn store_data_case(name: &'static str, code: Vec<u8>, st0: f64, len: u32) -> DiffCase {
    let mut c = case_st(name, code, 0, &[(0, st0)]);
    c.regs[abi::EDX as usize] = MEM0;
    c.check_mem.push((MEM0, len));
    c
}

/// Rounding-mode case (`fp_control = 0x027F | mode`), optional `check_mem` of `len` bytes at `[edx]`.
fn rnd_case(name: &'static str, code: Vec<u8>, mode: u32, st0: f64, len: u32) -> DiffCase {
    let mut c = case_st(name, code, 0, &[(0, st0)]);
    c.fp_control = 0x027F | mode;
    c.regs[abi::EDX as usize] = MEM0;
    if len > 0 {
        c.check_mem.push((MEM0, len));
    }
    c
}

/// Look a case result up by its (unique) name.
fn case_by<'a>(res: &'a [CaseResult], cases: &[DiffCase], name: &str) -> &'a CaseResult {
    let idx = cases
        .iter()
        .position(|c| c.name == name)
        .unwrap_or_else(|| panic!("missing diff case {name}"));
    &res[idx]
}

// ---------------------------------------------------------------------------------------------
// Test 1: memory arithmetic, loads/stores, integer conversions, saturation, rounding modes.
// ---------------------------------------------------------------------------------------------
#[test]
fn diff_x87_mem_arith_loads_stores_and_int_conversions() {
    let mut cases: Vec<DiffCase> = Vec::new();

    // --- 0xD8 (m32 float) all 8 ops: ST(0)=10.0, [edx]=4.0f ------------------------------------
    let m32 = f32b(4.0);
    for (name, reg) in [
        ("d8_m32_fadd", 0u8),
        ("d8_m32_fmul", 1),
        ("d8_m32_fcom", 2),
        ("d8_m32_fcomp", 3),
        ("d8_m32_fsub", 4),
        ("d8_m32_fsubr", 5),
        ("d8_m32_fdiv", 6),
        ("d8_m32_fdivr", 7),
    ] {
        cases.push(mem_data_case(
            name,
            vec![0xD8, (reg << 3) | 2, 0xC3],
            10.0,
            m32.clone(),
        ));
    }

    // --- 0xDC (m64 float) all 8 ops ------------------------------------------------------------
    let m64 = f64b(4.0);
    for (name, reg) in [
        ("dc_m64_fadd", 0u8),
        ("dc_m64_fmul", 1),
        ("dc_m64_fcom", 2),
        ("dc_m64_fcomp", 3),
        ("dc_m64_fsub", 4),
        ("dc_m64_fsubr", 5),
        ("dc_m64_fdiv", 6),
        ("dc_m64_fdivr", 7),
    ] {
        cases.push(mem_data_case(
            name,
            vec![0xDC, (reg << 3) | 2, 0xC3],
            10.0,
            m64.clone(),
        ));
    }

    // --- 0xDA (m32 signed int) all 8 ops: ST(0)=10.0, [edx]=-7 ---------------------------------
    let i32v = i32b(-7);
    for (name, reg) in [
        ("da_i32_fiadd", 0u8),
        ("da_i32_fimul", 1),
        ("da_i32_ficom", 2),
        ("da_i32_ficomp", 3),
        ("da_i32_fisub", 4),
        ("da_i32_fisubr", 5),
        ("da_i32_fidiv", 6),
        ("da_i32_fidivr", 7),
    ] {
        cases.push(mem_data_case(
            name,
            vec![0xDA, (reg << 3) | 2, 0xC3],
            10.0,
            i32v.clone(),
        ));
    }

    // --- 0xDE (m16 signed int) all 8 ops: ST(0)=10.0, [edx]=-1000 ------------------------------
    let i16v = i16b(-1000);
    for (name, reg) in [
        ("de_i16_fiadd", 0u8),
        ("de_i16_fimul", 1),
        ("de_i16_ficom", 2),
        ("de_i16_ficomp", 3),
        ("de_i16_fisub", 4),
        ("de_i16_fisubr", 5),
        ("de_i16_fidiv", 6),
        ("de_i16_fidivr", 7),
    ] {
        cases.push(mem_data_case(
            name,
            vec![0xDE, (reg << 3) | 2, 0xC3],
            10.0,
            i16v.clone(),
        ));
    }

    // --- Loads / stores / integer conversions --------------------------------------------------
    // D9 /0 fld m32, /2 fst m32, /3 fstp m32
    cases.push(mem_data_case(
        "d9_fld_m32",
        vec![0xD9, 0x02, 0xC3],
        0.0,
        m32.clone(),
    ));
    cases.push(store_data_case(
        "d9_fst_m32",
        vec![0xD9, 0x12, 0xC3],
        2.5,
        4,
    ));
    cases.push(store_data_case(
        "d9_fstp_m32",
        vec![0xD9, 0x1A, 0xC3],
        2.5,
        4,
    ));
    // DD /0 fld m64, /2 fst m64, /3 fstp m64
    cases.push(mem_data_case(
        "dd_fld_m64",
        vec![0xDD, 0x02, 0xC3],
        0.0,
        f64b(2.25),
    ));
    cases.push(store_data_case(
        "dd_fst_m64",
        vec![0xDD, 0x12, 0xC3],
        3.5,
        8,
    ));
    cases.push(store_data_case(
        "dd_fstp_m64",
        vec![0xDD, 0x1A, 0xC3],
        3.5,
        8,
    ));
    // DF /0 fild m16, /2 fist m16, /3 fistp m16
    cases.push(mem_data_case(
        "df_fild_m16",
        vec![0xDF, 0x02, 0xC3],
        0.0,
        i16b(-1234),
    ));
    cases.push(store_data_case(
        "df_fist_m16",
        vec![0xDF, 0x12, 0xC3],
        3000.0,
        2,
    ));
    cases.push(store_data_case(
        "df_fistp_m16",
        vec![0xDF, 0x1A, 0xC3],
        3000.0,
        2,
    ));
    // DB /0 fild m32, /2 fist m32, /3 fistp m32
    cases.push(mem_data_case(
        "db_fild_m32",
        vec![0xDB, 0x02, 0xC3],
        0.0,
        i32b(-123_456_789),
    ));
    cases.push(store_data_case(
        "db_fist_m32",
        vec![0xDB, 0x12, 0xC3],
        3000.0,
        4,
    ));
    cases.push(store_data_case(
        "db_fistp_m32",
        vec![0xDB, 0x1A, 0xC3],
        3000.0,
        4,
    ));
    // DF /5 fild m64, /7 fistp m64
    cases.push(mem_data_case(
        "df_fild_m64",
        vec![0xDF, 0x2A, 0xC3],
        0.0,
        i64b(-1_234_567_890_123),
    ));
    cases.push(store_data_case(
        "df_fistp_m64",
        vec![0xDF, 0x3A, 0xC3],
        3000.0,
        8,
    ));

    // --- Integer overflow / "indefinite" saturation -------------------------------------------
    cases.push(store_data_case(
        "df_fistp_m16_sat",
        vec![0xDF, 0x1A, 0xC3],
        40000.0,
        2,
    ));
    cases.push(store_data_case(
        "db_fistp_m32_sat_3e9",
        vec![0xDB, 0x1A, 0xC3],
        3.0e9,
        4,
    ));
    cases.push(store_data_case(
        "db_fistp_m32_sat_nan",
        vec![0xDB, 0x1A, 0xC3],
        f64::NAN,
        4,
    ));
    cases.push(store_data_case(
        "df_fistp_m64_sat_1e20",
        vec![0xDF, 0x3A, 0xC3],
        1.0e20,
        8,
    ));

    // --- All 4 rounding modes on frndint (D9 FC) ----------------------------------------------
    let frndint: [(&'static str, u32, f64, f64); 18] = [
        ("frndint_near_2_5", RC_NEAREST, 2.5, 2.0),
        ("frndint_near_n2_5", RC_NEAREST, -2.5, -2.0),
        ("frndint_near_2_3", RC_NEAREST, 2.3, 2.0),
        ("frndint_near_n2_3", RC_NEAREST, -2.3, -2.0),
        ("frndint_near_3_5", RC_NEAREST, 3.5, 4.0),
        ("frndint_near_n3_5", RC_NEAREST, -3.5, -4.0),
        ("frndint_floor_2_5", RC_FLOOR, 2.5, 2.0),
        ("frndint_floor_n2_5", RC_FLOOR, -2.5, -3.0),
        ("frndint_floor_2_3", RC_FLOOR, 2.3, 2.0),
        ("frndint_floor_n2_3", RC_FLOOR, -2.3, -3.0),
        ("frndint_ceil_2_5", RC_CEIL, 2.5, 3.0),
        ("frndint_ceil_n2_5", RC_CEIL, -2.5, -2.0),
        ("frndint_ceil_2_3", RC_CEIL, 2.3, 3.0),
        ("frndint_ceil_n2_3", RC_CEIL, -2.3, -2.0),
        ("frndint_trunc_2_9", RC_TRUNC, 2.9, 2.0),
        ("frndint_trunc_n2_9", RC_TRUNC, -2.9, -2.0),
        ("frndint_trunc_2_5", RC_TRUNC, 2.5, 2.0),
        ("frndint_trunc_n2_5", RC_TRUNC, -2.5, -2.0),
    ];
    for &(name, mode, v, _) in &frndint {
        cases.push(rnd_case(name, vec![0xD9, 0xFC, 0xC3], mode, v, 0));
    }

    // --- All 4 rounding modes on fistp m32 (DB 1A) --------------------------------------------
    let fistp: [(&'static str, u32, f64, i32); 18] = [
        ("fist_near_2_5", RC_NEAREST, 2.5, 2),
        ("fist_near_n2_5", RC_NEAREST, -2.5, -2),
        ("fist_near_2_3", RC_NEAREST, 2.3, 2),
        ("fist_near_n2_3", RC_NEAREST, -2.3, -2),
        ("fist_near_3_5", RC_NEAREST, 3.5, 4),
        ("fist_near_n3_5", RC_NEAREST, -3.5, -4),
        ("fist_floor_2_5", RC_FLOOR, 2.5, 2),
        ("fist_floor_n2_5", RC_FLOOR, -2.5, -3),
        ("fist_floor_2_3", RC_FLOOR, 2.3, 2),
        ("fist_floor_n2_3", RC_FLOOR, -2.3, -3),
        ("fist_ceil_2_5", RC_CEIL, 2.5, 3),
        ("fist_ceil_n2_5", RC_CEIL, -2.5, -2),
        ("fist_ceil_2_3", RC_CEIL, 2.3, 3),
        ("fist_ceil_n2_3", RC_CEIL, -2.3, -2),
        ("fist_trunc_2_9", RC_TRUNC, 2.9, 2),
        ("fist_trunc_n2_9", RC_TRUNC, -2.9, -2),
        ("fist_trunc_2_5", RC_TRUNC, 2.5, 2),
        ("fist_trunc_n2_5", RC_TRUNC, -2.5, -2),
    ];
    for &(name, mode, v, _) in &fistp {
        cases.push(rnd_case(name, vec![0xDB, 0x1A, 0xC3], mode, v, 4));
    }

    let Some(res) = run_llvm_diff_cases("x87_mem_arith", &cases, false) else {
        return;
    };

    // 0xD8 m32 float
    let r = case_by(&res, &cases, "d8_m32_fadd");
    assert_eq!(st(r, 0), 14.0);
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    let r = case_by(&res, &cases, "d8_m32_fmul");
    assert_eq!(st(r, 0), 40.0);
    let r = case_by(&res, &cases, "d8_m32_fcom");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0000); // 10 > 4
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    let r = case_by(&res, &cases, "d8_m32_fcomp");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0000);
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    let r = case_by(&res, &cases, "d8_m32_fsub");
    assert_eq!(st(r, 0), 6.0); // ST(0) - mem
    let r = case_by(&res, &cases, "d8_m32_fsubr");
    assert_eq!(st(r, 0), -6.0); // mem - ST(0)
    let r = case_by(&res, &cases, "d8_m32_fdiv");
    assert_eq!(st(r, 0), 2.5); // ST(0) / mem
    let r = case_by(&res, &cases, "d8_m32_fdivr");
    assert_eq!(st(r, 0), 4.0 / 10.0); // mem / ST(0)

    // 0xDC m64 float
    let r = case_by(&res, &cases, "dc_m64_fadd");
    assert_eq!(st(r, 0), 14.0);
    let r = case_by(&res, &cases, "dc_m64_fmul");
    assert_eq!(st(r, 0), 40.0);
    let r = case_by(&res, &cases, "dc_m64_fcom");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0000);
    let r = case_by(&res, &cases, "dc_m64_fcomp");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0000);
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    let r = case_by(&res, &cases, "dc_m64_fsub");
    assert_eq!(st(r, 0), 6.0);
    let r = case_by(&res, &cases, "dc_m64_fsubr");
    assert_eq!(st(r, 0), -6.0);
    let r = case_by(&res, &cases, "dc_m64_fdiv");
    assert_eq!(st(r, 0), 2.5);
    let r = case_by(&res, &cases, "dc_m64_fdivr");
    assert_eq!(st(r, 0), 4.0 / 10.0);

    // 0xDA m32 signed integer
    let r = case_by(&res, &cases, "da_i32_fiadd");
    assert_eq!(st(r, 0), 3.0); // 10 + (-7)
    let r = case_by(&res, &cases, "da_i32_fimul");
    assert_eq!(st(r, 0), -70.0);
    let r = case_by(&res, &cases, "da_i32_ficom");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0000); // 10 > -7
    let r = case_by(&res, &cases, "da_i32_ficomp");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    let r = case_by(&res, &cases, "da_i32_fisub");
    assert_eq!(st(r, 0), 17.0);
    let r = case_by(&res, &cases, "da_i32_fisubr");
    assert_eq!(st(r, 0), -17.0);
    let r = case_by(&res, &cases, "da_i32_fidiv");
    assert_eq!(st(r, 0), 10.0 / -7.0);
    let r = case_by(&res, &cases, "da_i32_fidivr");
    assert_eq!(st(r, 0), -7.0 / 10.0);

    // 0xDE m16 signed integer
    let r = case_by(&res, &cases, "de_i16_fiadd");
    assert_eq!(st(r, 0), -990.0); // 10 + (-1000)
    let r = case_by(&res, &cases, "de_i16_fimul");
    assert_eq!(st(r, 0), -10_000.0);
    let r = case_by(&res, &cases, "de_i16_ficom");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0000);
    let r = case_by(&res, &cases, "de_i16_ficomp");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    let r = case_by(&res, &cases, "de_i16_fisub");
    assert_eq!(st(r, 0), 1010.0);
    let r = case_by(&res, &cases, "de_i16_fisubr");
    assert_eq!(st(r, 0), -1010.0);
    let r = case_by(&res, &cases, "de_i16_fidiv");
    assert_eq!(st(r, 0), 10.0 / -1000.0);
    let r = case_by(&res, &cases, "de_i16_fidivr");
    assert_eq!(st(r, 0), -1000.0 / 10.0);

    // Loads / stores
    let r = case_by(&res, &cases, "d9_fld_m32");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert_eq!(st(r, 0), 4.0);
    let r = case_by(&res, &cases, "d9_fst_m32");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert_eq!(r.mem[0], f32b(2.5));
    let r = case_by(&res, &cases, "d9_fstp_m32");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert_eq!(r.mem[0], f32b(2.5));
    let r = case_by(&res, &cases, "dd_fld_m64");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert_eq!(st(r, 0), 2.25);
    let r = case_by(&res, &cases, "dd_fst_m64");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert_eq!(r.mem[0], f64b(3.5));
    let r = case_by(&res, &cases, "dd_fstp_m64");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert_eq!(r.mem[0], f64b(3.5));
    let r = case_by(&res, &cases, "df_fild_m16");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert_eq!(st(r, 0), -1234.0);
    let r = case_by(&res, &cases, "df_fist_m16");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert_eq!(r.mem[0], i16b(3000));
    let r = case_by(&res, &cases, "df_fistp_m16");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert_eq!(r.mem[0], i16b(3000));
    let r = case_by(&res, &cases, "db_fild_m32");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert_eq!(st(r, 0), -123_456_789.0);
    let r = case_by(&res, &cases, "db_fist_m32");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert_eq!(r.mem[0], i32b(3000));
    let r = case_by(&res, &cases, "db_fistp_m32");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert_eq!(r.mem[0], i32b(3000));
    let r = case_by(&res, &cases, "df_fild_m64");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert_eq!(st(r, 0), -1_234_567_890_123.0);
    let r = case_by(&res, &cases, "df_fistp_m64");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert_eq!(r.mem[0], i64b(3000));

    // Saturation writes INT*_MIN and raises FP_STATUS IE (bit 0).
    let r = case_by(&res, &cases, "df_fistp_m16_sat");
    assert_eq!(r.mem[0], i16b(i16::MIN));
    assert_ne!(r.regs[abi::FP_STATUS as usize] & 1, 0, "fistp m16 IE bit");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    let r = case_by(&res, &cases, "db_fistp_m32_sat_3e9");
    assert_eq!(r.mem[0], i32b(i32::MIN));
    assert_ne!(r.regs[abi::FP_STATUS as usize] & 1, 0, "fistp m32 IE bit");
    let r = case_by(&res, &cases, "db_fistp_m32_sat_nan");
    assert_eq!(r.mem[0], i32b(i32::MIN));
    assert_ne!(
        r.regs[abi::FP_STATUS as usize] & 1,
        0,
        "fistp m32 NaN IE bit"
    );
    let r = case_by(&res, &cases, "df_fistp_m64_sat_1e20");
    assert_eq!(r.mem[0], i64b(i64::MIN));
    assert_ne!(r.regs[abi::FP_STATUS as usize] & 1, 0, "fistp m64 IE bit");

    // Rounding modes on frndint
    for &(name, _, _, expected) in &frndint {
        let r = case_by(&res, &cases, name);
        assert_eq!(st(r, 0), expected, "frndint {name}");
        assert_eq!(r.regs[abi::FP_TOP as usize], 0, "frndint {name} top");
    }
    // Rounding modes on fistp m32
    for &(name, _, _, expected) in &fistp {
        let r = case_by(&res, &cases, name);
        assert_eq!(r.mem[0], i32b(expected), "fistp {name}");
        assert_eq!(r.regs[abi::FP_TOP as usize], 1, "fistp {name} top");
    }
}

// ---------------------------------------------------------------------------------------------
// Test 2: register arithmetic (reversed DC/DE!), stack manipulation, constants, unary ops.
// ---------------------------------------------------------------------------------------------
#[test]
fn diff_x87_reg_arith_reversed_dc_de_and_stack_ops() {
    let mut cases: Vec<DiffCase> = Vec::new();

    // `ST(0) = 10.0, ST(1) = 3.0` for every binary register form.
    // (name, opcode bytes, expected ST(0), expected ST(1), expected FP_TOP)
    let binops: [(&'static str, [u8; 3], f64, f64, u32); 16] = [
        // 0xD8: destination is ST(0)
        ("d8_fsub_st1", [0xD8, 0xE1, 0xC3], 7.0, 3.0, 0),
        ("d8_fsubr_st1", [0xD8, 0xE9, 0xC3], -7.0, 3.0, 0),
        ("d8_fdiv_st1", [0xD8, 0xF1, 0xC3], 10.0 / 3.0, 3.0, 0),
        ("d8_fdivr_st1", [0xD8, 0xF9, 0xC3], 3.0 / 10.0, 3.0, 0),
        // 0xDC: destination is ST(1) -- reversed /4 /5 /6 /7 direction!
        ("dc_fsubr_st1", [0xDC, 0xE1, 0xC3], 10.0, 7.0, 0), // ST(1) = ST(0) - ST(1)
        ("dc_fsub_st1", [0xDC, 0xE9, 0xC3], 10.0, -7.0, 0), // ST(1) = ST(1) - ST(0)
        ("dc_fdivr_st1", [0xDC, 0xF1, 0xC3], 10.0, 10.0 / 3.0, 0), // ST(1) = ST(0) / ST(1)
        ("dc_fdiv_st1", [0xDC, 0xF9, 0xC3], 10.0, 3.0 / 10.0, 0), // ST(1) = ST(1) / ST(0)
        // 0xDE: same direction as 0xDC, then pop (result lands in new ST(0))
        ("de_fsubrp_st1", [0xDE, 0xE1, 0xC3], 7.0, 0.0, 1),
        ("de_fsubp_st1", [0xDE, 0xE9, 0xC3], -7.0, 0.0, 1),
        ("de_fdivrp_st1", [0xDE, 0xF1, 0xC3], 10.0 / 3.0, 0.0, 1),
        ("de_fdivp_st1", [0xDE, 0xF9, 0xC3], 3.0 / 10.0, 0.0, 1),
        // 0xDE arithmetic-with-pop, 0xDC arithmetic-without-pop
        ("de_faddp_st1", [0xDE, 0xC1, 0xC3], 13.0, 0.0, 1),
        ("de_fmulp_st1", [0xDE, 0xC9, 0xC3], 30.0, 0.0, 1),
        ("dc_fadd_st1", [0xDC, 0xC1, 0xC3], 10.0, 13.0, 0),
        ("dc_fmul_st1", [0xDC, 0xC9, 0xC3], 10.0, 30.0, 0),
    ];
    for &(name, bytes, _, _, _) in &binops {
        cases.push(case_st(name, bytes.to_vec(), 0, &[(0, 10.0), (1, 3.0)]));
    }

    // Stack manipulation
    // fld st(1) -> push a copy of ST(1): new ST(0)=3, ST(1)=10, ST(2)=3, TOP=7
    cases.push(case_st(
        "fld_st1",
        vec![0xD9, 0xC1, 0xC3],
        0,
        &[(0, 10.0), (1, 3.0)],
    ));
    // fxch st(2) with ST(2)=5 -> ST(0)=5, ST(2)=10
    cases.push(case_st(
        "fxch_st2",
        vec![0xD9, 0xCA, 0xC3],
        0,
        &[(0, 10.0), (1, 3.0), (2, 5.0)],
    ));
    // fst st(1) -> ST(1) = ST(0), no pop
    cases.push(case_st(
        "fst_st1",
        vec![0xDD, 0xD1, 0xC3],
        0,
        &[(0, 10.0), (1, 3.0)],
    ));
    // fstp st(0) -> store ST(0) back to itself, then pop
    cases.push(case_st(
        "fstp_st0",
        vec![0xDD, 0xD8, 0xC3],
        0,
        &[(0, 10.0), (1, 3.0)],
    ));
    // fstp st(1) -> ST(1) = ST(0) then pop (new ST(0) is the copied value)
    cases.push(case_st(
        "fstp_st1",
        vec![0xDD, 0xD9, 0xC3],
        0,
        &[(0, 10.0), (1, 3.0)],
    ));
    cases.push(case_st("fdecstp", vec![0xD9, 0xF6, 0xC3], 0, &[]));
    cases.push(case_st("fincstp", vec![0xD9, 0xF7, 0xC3], 0, &[]));
    cases.push(case_st("fnop", vec![0xD9, 0xD0, 0xC3], 0, &[]));
    cases.push(case_st("ffree_st0", vec![0xDD, 0xC0, 0xC3], 0, &[]));

    // Constants (busy-bit-free, exact IEEE-754 doubles) + unary ops
    cases.push(case_st("fld1", vec![0xD9, 0xE8, 0xC3], 0, &[]));
    cases.push(case_st("fldl2t", vec![0xD9, 0xE9, 0xC3], 0, &[]));
    cases.push(case_st("fldl2e", vec![0xD9, 0xEA, 0xC3], 0, &[]));
    cases.push(case_st("fldpi", vec![0xD9, 0xEB, 0xC3], 0, &[]));
    cases.push(case_st("fldlg2", vec![0xD9, 0xEC, 0xC3], 0, &[]));
    cases.push(case_st("fldln2", vec![0xD9, 0xED, 0xC3], 0, &[]));
    cases.push(case_st("fldz", vec![0xD9, 0xEE, 0xC3], 0, &[]));
    cases.push(case_st("fchs", vec![0xD9, 0xE0, 0xC3], 0, &[(0, 2.5)]));
    cases.push(case_st("fabs", vec![0xD9, 0xE1, 0xC3], 0, &[(0, -2.5)]));
    cases.push(case_st("fsqrt", vec![0xD9, 0xFA, 0xC3], 0, &[(0, 2.0)]));

    let Some(res) = run_llvm_diff_cases("x87_reg_arith", &cases, false) else {
        return;
    };

    for &(name, _, expected_st0, expected_st1, expected_top) in &binops {
        let r = case_by(&res, &cases, name);
        assert_eq!(st(r, 0), expected_st0, "{name} ST(0)");
        assert_eq!(st(r, 1), expected_st1, "{name} ST(1)");
        assert_eq!(r.regs[abi::FP_TOP as usize], expected_top, "{name} FP_TOP");
    }

    let r = case_by(&res, &cases, "fld_st1");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert_eq!(st(r, 0), 3.0);
    assert_eq!(st(r, 1), 10.0);
    assert_eq!(st(r, 2), 3.0);

    let r = case_by(&res, &cases, "fxch_st2");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert_eq!(st(r, 0), 5.0);
    assert_eq!(st(r, 1), 3.0);
    assert_eq!(st(r, 2), 10.0);

    let r = case_by(&res, &cases, "fst_st1");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert_eq!(st(r, 0), 10.0);
    assert_eq!(st(r, 1), 10.0);

    let r = case_by(&res, &cases, "fstp_st0");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert_eq!(st(r, 0), 3.0);

    let r = case_by(&res, &cases, "fstp_st1");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert_eq!(st(r, 0), 10.0);

    let r = case_by(&res, &cases, "fdecstp");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    let r = case_by(&res, &cases, "fincstp");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    let r = case_by(&res, &cases, "fnop");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    let r = case_by(&res, &cases, "ffree_st0");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);

    let r = case_by(&res, &cases, "fld1");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert_eq!(st(r, 0), 1.0);
    let r = case_by(&res, &cases, "fldl2t");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert!(close(st(r, 0), std::f64::consts::LOG2_10, 1e-15));
    let r = case_by(&res, &cases, "fldl2e");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert!(close(st(r, 0), std::f64::consts::LOG2_E, 1e-15));
    let r = case_by(&res, &cases, "fldpi");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert!(close(st(r, 0), std::f64::consts::PI, 1e-15));
    let r = case_by(&res, &cases, "fldlg2");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert!(close(st(r, 0), std::f64::consts::LOG10_2, 1e-15));
    let r = case_by(&res, &cases, "fldln2");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert!(close(st(r, 0), std::f64::consts::LN_2, 1e-15));
    let r = case_by(&res, &cases, "fldz");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert_eq!(st(r, 0), 0.0);
    let r = case_by(&res, &cases, "fchs");
    assert_eq!(st(r, 0), -2.5);
    let r = case_by(&res, &cases, "fabs");
    assert_eq!(st(r, 0), 2.5);
    let r = case_by(&res, &cases, "fsqrt");
    assert_eq!(st(r, 0), 2.0f64.sqrt());
}

// ---------------------------------------------------------------------------------------------
// Test 3: comparisons, ftst, fxam, fnstsw/sahf, fldcw/fnstcw/fnclex/fninit.
// ---------------------------------------------------------------------------------------------
#[test]
fn diff_x87_comparisons_ftst_fxam_and_status_control() {
    let mut cases: Vec<DiffCase> = Vec::new();

    // Compare forms: expected C0..C3 mask and FP_TOP after the op.
    let fcom = vec![0xD8, 0xD1, 0xC3]; // fcom st(1)
    let fcomp = vec![0xD8, 0xD9, 0xC3]; // fcomp st(1)
    let fcompp = vec![0xDE, 0xD9, 0xC3]; // fcompp
    let fucom = vec![0xDD, 0xE1, 0xC3]; // fucom st(1)
    let fucomp = vec![0xDD, 0xE9, 0xC3]; // fucomp st(1)
    let fucompp = vec![0xDA, 0xE9, 0xC3]; // fucompp
    cases.push(case_st("fcom_lt", fcom.clone(), 0, &[(0, 1.0), (1, 2.0)]));
    cases.push(case_st("fcom_eq", fcom.clone(), 0, &[(0, 2.0), (1, 2.0)]));
    cases.push(case_st("fcom_gt", fcom.clone(), 0, &[(0, 3.0), (1, 2.0)]));
    cases.push(case_st("fcom_nan", fcom, 0, &[(0, f64::NAN), (1, 2.0)]));
    cases.push(case_st("fcomp_lt", fcomp, 0, &[(0, 1.0), (1, 2.0)]));
    cases.push(case_st(
        "fcompp_lt",
        fcompp.clone(),
        0,
        &[(0, 1.0), (1, 2.0)],
    ));
    cases.push(case_st("fcompp_nan", fcompp, 0, &[(0, 1.0), (1, f64::NAN)]));
    cases.push(case_st("fucom_lt", fucom, 0, &[(0, 1.0), (1, 2.0)]));
    cases.push(case_st("fucomp_gt", fucomp, 0, &[(0, 3.0), (1, 2.0)]));
    cases.push(case_st("fucompp_eq", fucompp, 0, &[(0, 2.0), (1, 2.0)]));

    // ftst (D9 E4): compare ST(0) against +0.0
    cases.push(case_st("ftst_zero", vec![0xD9, 0xE4, 0xC3], 0, &[(0, 0.0)]));
    cases.push(case_st("ftst_neg", vec![0xD9, 0xE4, 0xC3], 0, &[(0, -5.0)]));
    cases.push(case_st("ftst_pos", vec![0xD9, 0xE4, 0xC3], 0, &[(0, 5.0)]));
    cases.push(case_st(
        "ftst_nan",
        vec![0xD9, 0xE4, 0xC3],
        0,
        &[(0, f64::NAN)],
    ));

    // fnstsw ax (DF E0) + sahf (9E) + Jcc over a `mov eax, 1`
    let branches: [(&'static str, u8, f64, f64, u32); 5] = [
        ("sahf_ja_gt", 0x77, 3.0, 2.0, 1),
        ("sahf_ja_lt_not_taken", 0x77, 1.0, 2.0, 0),
        ("sahf_jb_lt", 0x72, 1.0, 2.0, 1),
        ("sahf_je_eq", 0x74, 2.0, 2.0, 1),
        ("sahf_jp_nan", 0x7A, f64::NAN, 2.0, 1),
    ];
    for &(name, jcc, a, b, _) in &branches {
        let code = vec![
            0xD8, 0xD1, // fcom st(1)  -> C0..C3
            0xDF, 0xE0, // fnstsw ax
            0x9E, // sahf
            jcc, 0x06, // jcc +6 -> mov eax, 1
            0xB8, 0x00, 0x00, 0x00, 0x00, 0xC3, // mov eax, 0; ret
            0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3, // mov eax, 1; ret
        ];
        cases.push(case_st(name, code, 0, &[(0, a), (1, b)]));
    }

    // fnstsw m16 (DD 3A) after a real `fcom st(1)` -- status word includes FP_TOP bits 11..13
    let mut c = case_st(
        "fnstsw_m16_gt",
        vec![0xD8, 0xD1, 0xDD, 0x3A, 0xC3],
        0,
        &[(0, 3.0), (1, 2.0)],
    );
    c.regs[abi::EDX as usize] = MEM0;
    c.check_mem.push((MEM0, 2));
    cases.push(c);
    let mut c = case_st(
        "fnstsw_m16_top3",
        vec![0xD8, 0xD1, 0xDD, 0x3A, 0xC3],
        3,
        &[(0, 1.0), (1, 2.0)],
    );
    c.regs[abi::EDX as usize] = MEM0;
    c.check_mem.push((MEM0, 2));
    cases.push(c);

    // fldcw (D9 2A) / fnstcw (D9 3A)
    cases.push(mem_data_case(
        "fldcw",
        vec![0xD9, 0x2A, 0xC3],
        0.0,
        i16b(0x0A7F),
    ));
    let mut c = store_data_case("fnstcw", vec![0xD9, 0x3A, 0xC3], 0.0, 2);
    c.fp_control = 0x0A7F;
    cases.push(c);

    // fxam (D9 E5): C0..C3 classification
    let fxam: [(&'static str, f64, u32); 7] = [
        ("fxam_pos_zero", 0.0, 0x4000),
        ("fxam_neg_zero", -0.0, 0x4200),
        ("fxam_pos_42", 42.0, 0x0400),
        ("fxam_neg_42", -42.0, 0x0600),
        ("fxam_pos_inf", f64::INFINITY, 0x0500),
        ("fxam_neg_inf", f64::NEG_INFINITY, 0x0700),
        ("fxam_qnan", f64::NAN, 0x0100),
    ];
    for &(name, v, _) in &fxam {
        cases.push(case_st(name, vec![0xD9, 0xE5, 0xC3], 0, &[(0, v)]));
    }

    // fnclex (DB E2): clear low byte + bit 15, preserve C0..C3 + FP_TOP
    let mut c = case_st("fnclex", vec![0xDB, 0xE2, 0xC3], 5, &[]);
    c.regs[abi::FP_STATUS as usize] = 0xFFFF;
    c.fp_control = 0x1B3F;
    cases.push(c);

    // fninit (DB E3): FP_TOP=0, FP_STATUS=0, fp_control=0x027F
    let mut c = case_st("fninit", vec![0xDB, 0xE3, 0xC3], 3, &[]);
    c.regs[abi::FP_STATUS as usize] = 0x1234;
    c.fp_control = 0x1B3F;
    cases.push(c);

    let Some(res) = run_llvm_diff_cases("x87_compare", &cases, false) else {
        return;
    };

    let r = case_by(&res, &cases, "fcom_lt");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0100);
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    let r = case_by(&res, &cases, "fcom_eq");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x4000);
    let r = case_by(&res, &cases, "fcom_gt");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0000);
    let r = case_by(&res, &cases, "fcom_nan");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x4500);
    let r = case_by(&res, &cases, "fcomp_lt");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0100);
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    let r = case_by(&res, &cases, "fcompp_lt");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0100);
    assert_eq!(r.regs[abi::FP_TOP as usize], 2);
    let r = case_by(&res, &cases, "fcompp_nan");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x4500);
    let r = case_by(&res, &cases, "fucom_lt");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0100);
    let r = case_by(&res, &cases, "fucomp_gt");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0000);
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    let r = case_by(&res, &cases, "fucompp_eq");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x4000);
    assert_eq!(r.regs[abi::FP_TOP as usize], 2);

    let r = case_by(&res, &cases, "ftst_zero");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x4000);
    let r = case_by(&res, &cases, "ftst_neg");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0100);
    let r = case_by(&res, &cases, "ftst_pos");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0000);
    let r = case_by(&res, &cases, "ftst_nan");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x4500);

    for &(name, _, _, _, expected) in &branches {
        let r = case_by(&res, &cases, name);
        assert_eq!(r.regs[abi::EAX as usize], expected, "{name}");
        assert!(!r.trapped, "{name} trapped");
    }

    let r = case_by(&res, &cases, "fnstsw_m16_gt");
    assert_eq!(r.mem[0], 0x0000u16.to_le_bytes().to_vec());
    let r = case_by(&res, &cases, "fnstsw_m16_top3");
    // C0..C3 = 0x0100 (ST(0) < ST(1)) OR (FP_TOP=3) << 11 == 0x1900
    assert_eq!(r.mem[0], 0x1900u16.to_le_bytes().to_vec());

    let r = case_by(&res, &cases, "fldcw");
    assert_eq!(r.fp_control, 0x0A7F);
    let r = case_by(&res, &cases, "fnstcw");
    assert_eq!(r.mem[0], 0x0A7Fu16.to_le_bytes().to_vec());

    for &(name, _, expected) in &fxam {
        let r = case_by(&res, &cases, name);
        assert_eq!(r.regs[abi::FP_STATUS as usize] & 0x4700, expected, "{name}");
    }

    let r = case_by(&res, &cases, "fnclex");
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x7F00);
    assert_eq!(r.regs[abi::FP_TOP as usize], 5);
    assert_eq!(r.fp_control, 0x1B3F);

    let r = case_by(&res, &cases, "fninit");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0);
    assert_eq!(r.fp_control, 0x027F);
}

// ---------------------------------------------------------------------------------------------
// Test 4: transcendentals, fscale, fprem/fprem1, m80 extended floats, env save/restore.
// ---------------------------------------------------------------------------------------------
#[test]
fn diff_x87_transcendentals_fscale_fprem_m80_env_save() {
    // --- libm transcendentals (helper IDs 1..=8) ----------------------------------------------
    let mut cases: Vec<DiffCase> = vec![
        case_st("fpatan", vec![0xD9, 0xF3, 0xC3], 0, &[(0, 1.0), (1, 2.0)]),
        case_st("fptan", vec![0xD9, 0xF2, 0xC3], 0, &[(0, 0.5)]),
        case_st("fyl2x", vec![0xD9, 0xF1, 0xC3], 0, &[(0, 8.0), (1, 2.0)]),
        case_st("f2xm1", vec![0xD9, 0xF0, 0xC3], 0, &[(0, 0.5)]),
        case_st("fyl2xp1", vec![0xD9, 0xF9, 0xC3], 0, &[(0, 0.5), (1, 3.0)]),
        case_st("fsin", vec![0xD9, 0xFE, 0xC3], 0, &[(0, 0.7)]),
        case_st("fcos", vec![0xD9, 0xFF, 0xC3], 0, &[(0, 0.7)]),
        case_st("fsincos", vec![0xD9, 0xFB, 0xC3], 0, &[(0, 0.7)]),
    ];

    // --- fscale (D9 FD) -----------------------------------------------------------------------
    cases.push(case_st(
        "fscale_1_5_3",
        vec![0xD9, 0xFD, 0xC3],
        0,
        &[(0, 1.5), (1, 3.0)],
    ));
    cases.push(case_st(
        "fscale_12_n2_9",
        vec![0xD9, 0xFD, 0xC3],
        0,
        &[(0, 12.0), (1, -2.9)],
    ));
    cases.push(case_st(
        "fscale_nan_exp",
        vec![0xD9, 0xFD, 0xC3],
        0,
        &[(0, 1.5), (1, f64::NAN)],
    ));
    cases.push(case_st(
        "fscale_overflow",
        vec![0xD9, 0xFD, 0xC3],
        0,
        &[(0, 1.5), (1, 2000.0)],
    ));
    cases.push(case_st(
        "fscale_underflow",
        vec![0xD9, 0xFD, 0xC3],
        0,
        &[(0, -1.5), (1, -2000.0)],
    ));

    // --- fprem (D9 F8) vs fprem1 (D9 F5) ------------------------------------------------------
    let fprem_cases: [(&'static str, u8, f64, f64, f64); 4] = [
        ("fprem_10_75_3_25", 0xF8, 10.75, 3.25, 1.0),
        ("fprem1_10_75_3_25", 0xF5, 10.75, 3.25, 1.0),
        ("fprem_5_5_2", 0xF8, 5.5, 2.0, 1.5),
        ("fprem1_5_5_2", 0xF5, 5.5, 2.0, -0.5),
    ];
    for &(name, op, a, b, _) in &fprem_cases {
        cases.push(case_st(name, vec![0xD9, op, 0xC3], 0, &[(0, a), (1, b)]));
    }

    // --- m80 extended floats (DB 29 fld tbyte [ecx], DB 3A fstp tbyte [edx]) ------------------
    let m80_neg42_25: [u8; 10] = [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA9, 0x04, 0xC0];
    let mut c = case_st(
        "m80_roundtrip_neg42_25",
        vec![0xDB, 0x29, 0xDB, 0x3A, 0xC3],
        0,
        &[],
    );
    c.regs[abi::ECX as usize] = MEM0;
    c.regs[abi::EDX as usize] = MEM1;
    c.mem_writes.push((MEM0, m80_neg42_25.to_vec()));
    c.check_mem.push((MEM1, 10));
    cases.push(c);

    let mut c = case_st(
        "m80_load_neg42_25_to_f64",
        vec![0xDB, 0x29, 0xDD, 0x1A, 0xC3],
        0,
        &[],
    );
    c.regs[abi::ECX as usize] = MEM0;
    c.regs[abi::EDX as usize] = MEM1;
    c.mem_writes.push((MEM0, m80_neg42_25.to_vec()));
    c.check_mem.push((MEM1, 8));
    cases.push(c);

    let m80_pos_zero: [u8; 10] = [0; 10];
    let m80_pos_inf: [u8; 10] = [0, 0, 0, 0, 0, 0, 0, 0x80, 0xFF, 0x7F];
    let m80_neg_inf: [u8; 10] = [0, 0, 0, 0, 0, 0, 0, 0x80, 0xFF, 0xFF];
    for (name, bytes) in [
        ("m80_roundtrip_pos_zero", m80_pos_zero),
        ("m80_roundtrip_pos_inf", m80_pos_inf),
        ("m80_roundtrip_neg_inf", m80_neg_inf),
    ] {
        let mut c = case_st(name, vec![0xDB, 0x29, 0xDB, 0x3A, 0xC3], 0, &[]);
        c.regs[abi::ECX as usize] = MEM0;
        c.regs[abi::EDX as usize] = MEM1;
        c.mem_writes.push((MEM0, bytes.to_vec()));
        c.check_mem.push((MEM1, 10));
        cases.push(c);
    }

    // Subnormal double (1e-310) -> normal m80 -> back to the exact same subnormal double.
    let sub = 1e-310f64;
    let mut c = case_st(
        "m80_subnormal_1e_310_roundtrip",
        vec![0xDD, 0x01, 0xDB, 0x3B, 0xDB, 0x2B, 0xDD, 0x1A, 0xC3],
        0,
        &[],
    );
    c.regs[abi::ECX as usize] = MEM0; // f64 input
    c.regs[abi::EBX as usize] = MEM1; // m80 scratch
    c.regs[abi::EDX as usize] = MEM2; // f64 output
    c.mem_writes.push((MEM0, f64b(sub)));
    c.check_mem.push((MEM1, 10));
    c.check_mem.push((MEM2, 8));
    cases.push(c);

    // --- fnstenv (D9 32) / fninit / fldenv (D9 22) --------------------------------------------
    let mut c = case_st(
        "fnstenv_fldenv",
        vec![0xD9, 0x32, 0xDB, 0xE3, 0xD9, 0x22, 0xC3],
        2,
        &[(0, 1.5), (1, 2.5)],
    );
    c.regs[abi::EDX as usize] = MEM0;
    c.fp_control = 0x1B3F;
    c.regs[abi::FP_STATUS as usize] = 0x0500;
    c.check_mem.push((MEM0, 28));
    cases.push(c);

    // --- fnsave (DD 32) resets the FPU and writes 108 bytes -----------------------------------
    let mut c = case_st(
        "fnsave_resets_state",
        vec![0xDD, 0x32, 0xC3],
        3,
        &[(0, 11.0), (1, 22.0)],
    );
    c.regs[abi::EDX as usize] = MEM0;
    c.fp_control = 0x0A7F;
    c.regs[abi::FP_STATUS as usize] = 0x0500;
    c.check_mem.push((MEM0, 108));
    cases.push(c);

    // --- fnsave / fninit / frstor (DD 22) bit-exact roundtrip of all 8 ST slots ---------------
    let mut c = case_st(
        "fnsave_frstor_roundtrip",
        vec![0xDD, 0x32, 0xDB, 0xE3, 0xDD, 0x22, 0xC3],
        3,
        &[
            (0, 10.0),
            (1, 20.0),
            (2, 30.0),
            (3, 40.0),
            (4, 50.0),
            (5, 60.0),
            (6, 70.0),
            (7, 80.0),
        ],
    );
    c.regs[abi::EDX as usize] = MEM0;
    c.fp_control = 0x0A7F;
    c.regs[abi::FP_STATUS as usize] = 0x0500;
    c.check_mem.push((MEM0, 108));
    let saved_fp_regs = c.fp_regs;
    cases.push(c);

    let Some(res) = run_llvm_diff_cases("x87_transcendental", &cases, false) else {
        return;
    };

    // transcendentals (tolerance < 1e-12, exact FP_TOP)
    let r = case_by(&res, &cases, "fpatan");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert!(close(st(r, 0), 2.0f64.atan2(1.0), 1e-12));
    let r = case_by(&res, &cases, "fptan");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert_eq!(st(r, 0), 1.0);
    assert!(close(st(r, 1), 0.5f64.tan(), 1e-12));
    let r = case_by(&res, &cases, "fyl2x");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert!(close(st(r, 0), 6.0, 1e-12)); // 2.0 * log2(8.0)
    let r = case_by(&res, &cases, "f2xm1");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert!(close(
        st(r, 0),
        (0.5 * std::f64::consts::LN_2).exp_m1(),
        1e-12
    ));
    let r = case_by(&res, &cases, "fyl2xp1");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert!(close(st(r, 0), 3.0 * 1.5f64.log2(), 1e-12));
    let r = case_by(&res, &cases, "fsin");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert!(close(st(r, 0), 0.7f64.sin(), 1e-12));
    let r = case_by(&res, &cases, "fcos");
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert!(close(st(r, 0), 0.7f64.cos(), 1e-12));
    let r = case_by(&res, &cases, "fsincos");
    assert_eq!(r.regs[abi::FP_TOP as usize], 7);
    assert!(close(st(r, 0), 0.7f64.cos(), 1e-12));
    assert!(close(st(r, 1), 0.7f64.sin(), 1e-12));

    // fscale
    let r = case_by(&res, &cases, "fscale_1_5_3");
    assert_eq!(st(r, 0), 12.0); // 1.5 * 2^3
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    let r = case_by(&res, &cases, "fscale_12_n2_9");
    assert_eq!(st(r, 0), 3.0); // 12.0 * 2^trunc(-2.9)
    let r = case_by(&res, &cases, "fscale_nan_exp");
    assert!(st(r, 0).is_nan());
    let r = case_by(&res, &cases, "fscale_overflow");
    assert!(st(r, 0).is_infinite() && st(r, 0) > 0.0);
    let r = case_by(&res, &cases, "fscale_underflow");
    assert_eq!(st(r, 0), 0.0);
    assert!(st(r, 0).is_sign_negative());

    // fprem / fprem1
    for &(name, _, _, _, expected) in &fprem_cases {
        let r = case_by(&res, &cases, name);
        assert_eq!(st(r, 0), expected, "{name}");
        assert_eq!(r.regs[abi::FP_TOP as usize], 0, "{name} top");
        assert_eq!(r.regs[abi::FP_STATUS as usize], 0, "{name} exact remainder");
    }

    // m80 roundtrips
    let r = case_by(&res, &cases, "m80_roundtrip_neg42_25");
    assert_eq!(r.mem[0], m80_neg42_25.to_vec());
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    let r = case_by(&res, &cases, "m80_load_neg42_25_to_f64");
    assert_eq!(r.mem[0], f64b(-42.25));
    let r = case_by(&res, &cases, "m80_roundtrip_pos_zero");
    assert_eq!(r.mem[0], m80_pos_zero.to_vec());
    let r = case_by(&res, &cases, "m80_roundtrip_pos_inf");
    assert_eq!(r.mem[0], m80_pos_inf.to_vec());
    let r = case_by(&res, &cases, "m80_roundtrip_neg_inf");
    assert_eq!(r.mem[0], m80_neg_inf.to_vec());
    let r = case_by(&res, &cases, "m80_subnormal_1e_310_roundtrip");
    // 1e-310 (binary64 subnormal) in 80-bit extended: normal, exponent 0x3BF9.
    assert_eq!(
        r.mem[0],
        vec![0x00, 0x00, 0x58, 0x31, 0x87, 0x5B, 0x44, 0x93, 0xF9, 0x3B]
    );
    assert_eq!(r.mem[1], f64b(sub));

    // fnstenv / fldenv
    let r = case_by(&res, &cases, "fnstenv_fldenv");
    assert_eq!(r.fp_control, 0x1B3F);
    assert_eq!(r.regs[abi::FP_TOP as usize], 2);
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0500);
    assert_eq!(&r.mem[0][4..6], &0x1500u16.to_le_bytes()[..]); // (status | TOP<<11)

    // fnsave resets
    let r = case_by(&res, &cases, "fnsave_resets_state");
    assert_eq!(r.mem[0].len(), 108);
    assert_eq!(r.regs[abi::FP_TOP as usize], 0);
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0);
    assert_eq!(r.fp_control, 0x027F);
    assert_eq!(&r.mem[0][0..2], &0x0A7Fu16.to_le_bytes()[..]); // control word
    assert_eq!(&r.mem[0][4..6], &0x1D00u16.to_le_bytes()[..]); // status | TOP<<11

    // fnsave / frstor
    let r = case_by(&res, &cases, "fnsave_frstor_roundtrip");
    assert_eq!(r.mem[0].len(), 108);
    assert_eq!(r.fp_control, 0x0A7F);
    assert_eq!(r.regs[abi::FP_TOP as usize], 3);
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0500);
    assert_eq!(r.fp_regs, saved_fp_regs);
    // 80-bit image slot 0 always holds ST(0) == 10.0
    assert_eq!(
        &r.mem[0][28..38],
        &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA0, 0x02, 0x40][..]
    );
}

// ---------------------------------------------------------------------------------------------
// Test 5: all-ISA gate -- host differential run + Cortex-A35 `-flto=thin` binary gate.
// ---------------------------------------------------------------------------------------------
#[test]
fn diff_x87_all_isa_thinlto_cortex_a35_gate() {
    // One case per x87 family, all ending in `ret`.
    let mut cases: Vec<DiffCase> = vec![
        mem_data_case("gate_f32_fadd", vec![0xD8, 0x02, 0xC3], 10.0, f32b(4.0)),
        mem_data_case("gate_f64_fdivr", vec![0xDC, 0x3A, 0xC3], 10.0, f64b(4.0)),
        mem_data_case("gate_i32_fisubr", vec![0xDA, 0x2A, 0xC3], 10.0, i32b(-7)),
        mem_data_case("gate_i16_fidiv", vec![0xDE, 0x32, 0xC3], 10.0, i16b(-1000)),
        mem_data_case(
            "gate_fild_m64",
            vec![0xDF, 0x2A, 0xC3],
            0.0,
            i64b(-1_234_567_890_123),
        ),
        store_data_case("gate_fistp_m32", vec![0xDB, 0x1A, 0xC3], 3000.0, 4),
        store_data_case("gate_fistp_m16_sat", vec![0xDF, 0x1A, 0xC3], 40000.0, 2),
        store_data_case("gate_fistp_m64_sat", vec![0xDF, 0x3A, 0xC3], 1.0e20, 8),
    ];

    let mut c = case_st(
        "gate_m80_roundtrip",
        vec![0xDB, 0x29, 0xDB, 0x3A, 0xC3],
        0,
        &[],
    );
    c.regs[abi::ECX as usize] = MEM0;
    c.regs[abi::EDX as usize] = MEM1;
    c.mem_writes.push((
        MEM0,
        vec![0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA9, 0x04, 0xC0],
    ));
    c.check_mem.push((MEM1, 10));
    cases.push(c);

    cases.push(case_st("gate_fsin", vec![0xD9, 0xFE, 0xC3], 0, &[(0, 0.7)]));
    cases.push(case_st(
        "gate_fpatan",
        vec![0xD9, 0xF3, 0xC3],
        0,
        &[(0, 1.0), (1, 2.0)],
    ));
    cases.push(case_st(
        "gate_fsincos",
        vec![0xD9, 0xFB, 0xC3],
        0,
        &[(0, 0.7)],
    ));
    cases.push(case_st(
        "gate_fscale",
        vec![0xD9, 0xFD, 0xC3],
        0,
        &[(0, 1.5), (1, 3.0)],
    ));
    cases.push(case_st(
        "gate_fprem",
        vec![0xD9, 0xF8, 0xC3],
        0,
        &[(0, 5.5), (1, 2.0)],
    ));
    cases.push(case_st(
        "gate_fprem1",
        vec![0xD9, 0xF5, 0xC3],
        0,
        &[(0, 5.5), (1, 2.0)],
    ));
    cases.push(case_st(
        "gate_reversed_de",
        vec![0xDE, 0xF1, 0xC3],
        0,
        &[(0, 10.0), (1, 3.0)],
    ));
    cases.push(case_st("gate_fldpi", vec![0xD9, 0xEB, 0xC3], 0, &[]));
    cases.push(case_st(
        "gate_fxam_neg_zero",
        vec![0xD9, 0xE5, 0xC3],
        0,
        &[(0, -0.0)],
    ));
    let mut c = case_st("gate_fnclex", vec![0xDB, 0xE2, 0xC3], 0, &[]);
    c.regs[abi::FP_STATUS as usize] = 0xFFFF;
    cases.push(c);
    cases.push(case_st(
        "gate_sahf_eq",
        vec![
            0xD8, 0xD1, // fcom st(1)
            0xDF, 0xE0, 0x9E, 0x74, 0x06, 0xB8, 0x00, 0x00, 0x00, 0x00, 0xC3, 0xB8, 0x01, 0x00,
            0x00, 0x00, 0xC3,
        ],
        0,
        &[(0, 2.0), (1, 2.0)],
    ));

    let mut c = case_st(
        "gate_fnsave_frstor",
        vec![0xDD, 0x32, 0xDB, 0xE3, 0xDD, 0x22, 0xC3],
        3,
        &[
            (0, 1.0),
            (1, -2.0),
            (2, 3.5),
            (3, -4.25),
            (4, 5.0),
            (5, -6.0),
            (6, 7.25),
            (7, -8.5),
        ],
    );
    c.regs[abi::EDX as usize] = MEM0;
    c.fp_control = 0x0B3F;
    c.regs[abi::FP_STATUS as usize] = 0x0500;
    c.check_mem.push((MEM0, 108));
    let gate_saved = c.fp_regs;
    cases.push(c);

    let mut c = case_st(
        "gate_fnstenv_fldenv",
        vec![0xD9, 0x32, 0xDB, 0xE3, 0xD9, 0x22, 0xC3],
        2,
        &[(0, 1.5), (1, 2.5)],
    );
    c.regs[abi::EDX as usize] = MEM0;
    c.fp_control = 0x1B3F;
    c.regs[abi::FP_STATUS as usize] = 0x0500;
    c.check_mem.push((MEM0, 28));
    cases.push(c);

    // frndint under the floor rounding control (fp_control & 0x0C00 == 0x0400).
    cases.push(rnd_case(
        "gate_frndint_floor",
        vec![0xD9, 0xFC, 0xC3],
        RC_FLOOR,
        2.3,
        0,
    ));

    let Some(res) = run_llvm_diff_cases("x87_gate", &cases, false) else {
        return;
    };

    // Host differential spot-checks across every family.
    let r = case_by(&res, &cases, "gate_f32_fadd");
    assert_eq!(st(r, 0), 14.0);
    let r = case_by(&res, &cases, "gate_f64_fdivr");
    assert_eq!(st(r, 0), 4.0 / 10.0);
    let r = case_by(&res, &cases, "gate_i32_fisubr");
    assert_eq!(st(r, 0), -17.0);
    let r = case_by(&res, &cases, "gate_i16_fidiv");
    assert_eq!(st(r, 0), 10.0 / -1000.0);
    let r = case_by(&res, &cases, "gate_fistp_m16_sat");
    assert_eq!(r.mem[0], i16b(i16::MIN));
    assert_ne!(r.regs[abi::FP_STATUS as usize] & 1, 0);
    let r = case_by(&res, &cases, "gate_fistp_m64_sat");
    assert_eq!(r.mem[0], i64b(i64::MIN));
    let r = case_by(&res, &cases, "gate_m80_roundtrip");
    assert_eq!(
        r.mem[0],
        vec![0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xA9, 0x04, 0xC0]
    );
    let r = case_by(&res, &cases, "gate_fprem");
    assert_eq!(st(r, 0), 1.5);
    let r = case_by(&res, &cases, "gate_fprem1");
    assert_eq!(st(r, 0), -0.5);
    let r = case_by(&res, &cases, "gate_frndint_floor");
    assert_eq!(st(r, 0), 2.0);
    let r = case_by(&res, &cases, "gate_reversed_de");
    assert_eq!(r.regs[abi::FP_TOP as usize], 1);
    assert_eq!(st(r, 0), 10.0 / 3.0);
    let r = case_by(&res, &cases, "gate_fxam_neg_zero");
    assert_eq!(r.regs[abi::FP_STATUS as usize] & 0x4700, 0x4200);
    let r = case_by(&res, &cases, "gate_sahf_eq");
    assert_eq!(r.regs[abi::EAX as usize], 1);
    let r = case_by(&res, &cases, "gate_fnsave_frstor");
    assert_eq!(r.fp_regs, gate_saved);
    assert_eq!(r.fp_control, 0x0B3F);
    assert_eq!(r.regs[abi::FP_TOP as usize], 3);
    assert_eq!(r.regs[abi::FP_STATUS as usize], 0x0500);
    let r = case_by(&res, &cases, "gate_fnstenv_fldenv");
    assert_eq!(r.fp_control, 0x1B3F);
    assert_eq!(r.regs[abi::FP_TOP as usize], 2);

    // --- Cortex-A35 ThinLTO binary gate -------------------------------------------------------
    let funcs = decode_gate_funcs(&cases);
    let config = LlvmBackendConfig {
        shard_count: 2,
        target_arch: TargetArch::Aarch64CortexA35,
        enable_thin_lto: true,
        pgo_generate: false,
        pgo_profile_path: None,
        pgo_hot_funcs: None,
        opt_level: None,
        checked_memory: false,
        sync_flags_at_boundary: true,
    };
    let project = emit_from_discovered(
        0x0040_1000,
        &funcs,
        &HashMap::new(),
        0,
        r#"{"suite":"x87_gate"}"#,
        vec![],
        &config,
    )
    .expect("emit Cortex-A35 x87 gate project");
    assert_eq!(project.functions_emitted, cases.len());

    let dir = std::env::temp_dir().join(format!("sims_x87_gate_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create x87 gate dir");
    project.write_to_dir(&dir).expect("write x87 gate project");

    // Every shard must assemble as strict LLVM 16 IR and lower to LSE-free ARMv8.0-A.
    let mut saw_entry = false;
    for (name, _) in &project.files {
        if !name.starts_with("shard_") {
            continue;
        }
        let ll = dir.join(name);
        let bc = dir.join(format!("{name}.bc"));
        let out = Command::new("llvm-as-16")
            .arg(&ll)
            .arg("-o")
            .arg(&bc)
            .output()
            .expect("run llvm-as-16");
        assert!(
            out.status.success(),
            "llvm-as-16 failed on {name}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let asm = dir.join(format!("{name}.s"));
        let mut clang = Command::new("clang-16");
        clang.args([
            "-O3",
            "-S",
            "-mcpu=cortex-a35",
            "-march=armv8-a",
            "-mno-outline-atomics",
        ]);
        if std::env::consts::ARCH != "aarch64" {
            // Cross codegen on non-ARM hosts: pin the AArch64 driver target so `-mcpu=cortex-a35`
            // is validated against the IR triple instead of the x86 host triple.
            clang.arg("--target=aarch64-linux-gnu");
        }
        let out = clang
            .arg(&ll)
            .arg("-o")
            .arg(&asm)
            .output()
            .expect("clang-16 -S");
        assert!(
            out.status.success(),
            "clang-16 -S (cortex-a35) failed on {name}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = std::fs::read_to_string(&asm).expect("read gate .s");
        let lse_hits: Vec<&str> = text
            .lines()
            .filter(|line| {
                let t = line.trim_start();
                LSE_MNEMONICS.iter().any(|m| t.starts_with(m))
            })
            .collect();
        assert!(
            lse_hits.is_empty(),
            "LSE instruction(s) in Cortex-A35 gate shard {name}:\n{}",
            lse_hits.join("\n")
        );
        saw_entry |= text.contains("fn_00401000");
        let _ = std::fs::remove_file(&bc);
    }
    assert!(
        saw_entry,
        "entry x87 gate function fn_00401000 missing from all Cortex-A35 shards"
    );

    if std::env::consts::ARCH != "aarch64" {
        // No native aarch64 sysroot on this host: IR verification + Cortex-A35 codegen above
        // already validate the all-ISA lowering path; the ELF gates need a native link.
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    if !has_tool("ninja") || !has_tool("nm") {
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    // ThinLTO cross-link into libsims_guest.so.
    let out = Command::new("ninja")
        .current_dir(&dir)
        .output()
        .expect("run ninja");
    assert!(
        out.status.success(),
        "ninja (cortex-a35 ThinLTO) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let so_path = dir.join("libsims_guest.so");

    // Gate A: strictly 5 exported `sims_guest_*` symbols.
    let out = Command::new("nm")
        .args(["-D", "--defined-only"])
        .arg(&so_path)
        .output()
        .expect("run nm");
    assert!(out.status.success(), "nm failed");
    let nm_txt = String::from_utf8_lossy(&out.stdout);
    let mut exports: Vec<&str> = nm_txt
        .lines()
        .filter_map(|l| l.split_whitespace().nth(2))
        .collect();
    exports.sort_unstable();
    assert_eq!(
        exports,
        vec![
            "sims_guest_abi_version",
            "sims_guest_info",
            "sims_guest_init",
            "sims_guest_run",
            "sims_guest_run_at",
        ],
        "expected strictly 5 sims_guest_* exports, got:\n{nm_txt}"
    );

    // Gate B: zero ARMv8.1+ LSE instructions in the final linked binary.
    if has_tool("llvm-objdump-16") {
        let out = Command::new("llvm-objdump-16")
            .arg("-d")
            .arg(&so_path)
            .output()
            .expect("run llvm-objdump-16");
        assert!(out.status.success(), "llvm-objdump-16 failed");
        let disasm = String::from_utf8_lossy(&out.stdout);
        let lse_hits: Vec<&str> = disasm
            .lines()
            .filter(|line| {
                let mut parts = line.split('\t');
                let Some(mnemonic) = parts.nth(2) else {
                    return false;
                };
                let m = mnemonic.split_whitespace().next().unwrap_or("");
                LSE_MNEMONICS.iter().any(|p| m.starts_with(p))
            })
            .collect();
        assert!(
            lse_hits.is_empty(),
            "LSE instructions in Cortex-A35 x87 gate .so:\n{}",
            lse_hits.join("\n")
        );
    }

    // Gate C: GLIBC <= 2.36.
    if has_tool("objdump") {
        let out = Command::new("objdump")
            .arg("-T")
            .arg(&so_path)
            .output()
            .expect("run objdump -T");
        assert!(out.status.success(), "objdump -T failed");
        let sym_txt = String::from_utf8_lossy(&out.stdout);
        for line in sym_txt.lines() {
            if let Some(pos) = line.find("GLIBC_") {
                let ver_str: String = line[pos + 6..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                let parts: Vec<u32> = ver_str.split('.').filter_map(|p| p.parse().ok()).collect();
                if parts.len() >= 2 {
                    assert!(
                        (parts[0], parts[1]) <= (2, 36),
                        "GLIBC version > 2.36 found: {ver_str} in line: {line}"
                    );
                }
            }
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Decode every gate case into a `DiscoveredFunctions` map for IR emission.
fn decode_gate_funcs(cases: &[DiffCase]) -> DiscoveredFunctions {
    let mut mem = GuestMem::new();
    let mut ranges = Vec::with_capacity(cases.len());
    let mut entries = Vec::with_capacity(cases.len());
    for (idx, case) in cases.iter().enumerate() {
        let va = 0x0040_1000u32 + (idx as u32) * 0x100;
        mem.write(va as usize, case.code.as_slice());
        ranges.push((va, va + case.code.len() as u32));
        entries.push(va);
    }
    let mut funcs = DiscoveredFunctions::new();
    let mut diags = Vec::new();
    for va in entries {
        let (blocks, index) = split_blocks(&mem, 0, va, None, &ranges, &mut diags)
            .unwrap_or_else(|e| panic!("split_blocks({va:#x}) failed: {e}"));
        funcs.insert(va, (blocks, index));
    }
    funcs
}
