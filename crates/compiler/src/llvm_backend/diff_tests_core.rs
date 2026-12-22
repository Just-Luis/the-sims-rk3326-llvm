//! `M2` Batch 4: x86-32 core ISA differential test suite.
//!
//! Every case is a self-contained x86-32 function (ending in `ret`) that is decoded by the
//! frontend, lowered to LLVM 16 IR, compiled with `clang-16`/`ld.lld-16` + ThinLTO, and executed
//! through `dlopen` by the shared harness in [`super::tests`]. Observed register/memory state is
//! compared against hand-verified x86-32 architectural results.
//!
//! Coverage: ALU/data moves (`movsx`/`movzx`/`xchg`/`adc`/`sbb`/`neg`/`not`/`cwde`/`cdq`/
//! `bswap`), atomic exchange/compare (`xadd`/`cmpxchg`), `xlat`, bulk stack/flags
//! (`pushad`/`popad`/`pushf`/`popf`), multiply/divide incl. `#DE` traps, shifts/rotates/
//! double-shifts, bit test/scan, `setcc`, `jcxz`, string ops (`REP`/`REPE`/`REPNE`) including
//! mid-`REP` out-of-bounds faults, `CPUID`, and `RDTSC`.

use super::abi;
use super::tests::{run_llvm_diff_cases, CaseResult, DiffCase};

// --- EFLAGS masks (see `abi::EFLAG_*`) ------------------------------------------------------
/// Standard arithmetic mask: `OF|SF|ZF|AF|PF|CF` (`0x08D5`).
const ARITH: u32 = abi::EFLAG_CF
    | abi::EFLAG_PF
    | abi::EFLAG_AF
    | abi::EFLAG_ZF
    | abi::EFLAG_SF
    | abi::EFLAG_OF;
/// Arithmetic mask plus `DF` (`0x0CD5`).
const ARITH_DF: u32 = ARITH | abi::EFLAG_DF;
/// `CF|OF` only, for `MUL`/`IMUL` (all other flags are undefined).
const CF_OF: u32 = abi::EFLAG_CF | abi::EFLAG_OF;
/// `ZF` only, for `BSF`/`BSR` (all other flags are undefined).
const ZF_ONLY: u32 = abi::EFLAG_ZF;
/// Flags set by a single-bit shift (`AF` is undefined): `CF|PF|ZF|SF|OF` (`0x08C5`).
const SHIFT_1: u32 = (ARITH & !abi::EFLAG_AF) | abi::EFLAG_OF;
/// Flags set by a multi-bit shift (`AF`/`OF` undefined): `CF|PF|ZF|SF` (`0x00C5`).
const SHIFT_N: u32 = SHIFT_1 & !abi::EFLAG_OF;
/// Flags that rotates never touch: `ZF|SF|PF|AF|DF` (`0x04D4`).
const PRESET: u32 = abi::EFLAG_ZF | abi::EFLAG_SF | abi::EFLAG_PF | abi::EFLAG_AF | abi::EFLAG_DF;
/// Rotate by 1: `CF`/`OF` defined, everything else preserved (`0x0CD5`).
const ROTATE_1: u32 = ARITH_DF;
/// Rotate by n > 1: `OF` undefined, everything else preserved.
const ROTATE_N: u32 = ARITH_DF & !abi::EFLAG_OF;

/// One differential case: machine-code body plus pre/post architectural state to assert.
struct Kase {
    name: &'static str,
    code: Vec<u8>,
    /// Guest registers preseeded before execution (indices per [`abi`]).
    regs: Vec<(u8, u32)>,
    /// Guest RAM preseeded before execution.
    mem: Vec<(u32, Vec<u8>)>,
    /// Slices requested back from `CaseResult::mem`, in order.
    check: Vec<(u32, u32)>,
    /// Final register values to assert.
    expect: Vec<(u8, u32)>,
    /// `(slot, expected bytes)` for each requested memory slice.
    want_mem: Vec<(usize, Vec<u8>)>,
    /// `(mask, expected)` for `FLAGS`.
    flags: Option<(u32, u32)>,
    /// Expected trap code, if the case must fault.
    trap: Option<u32>,
}

impl Kase {
    fn new(name: &'static str, code: &[u8]) -> Self {
        Self {
            name,
            code: code.to_vec(),
            regs: Vec::new(),
            mem: Vec::new(),
            check: Vec::new(),
            expect: Vec::new(),
            want_mem: Vec::new(),
            flags: None,
            trap: None,
        }
    }

    /// Preseed a guest register.
    fn set(mut self, reg: u8, value: u32) -> Self {
        self.regs.push((reg, value));
        self
    }

    /// Preseed guest RAM at `addr`.
    fn load(mut self, addr: u32, bytes: &[u8]) -> Self {
        self.mem.push((addr, bytes.to_vec()));
        self
    }

    /// Read guest RAM back after execution and assert it equals `want`.
    fn peek(mut self, addr: u32, want: &[u8]) -> Self {
        let slot = self.check.len();
        self.check.push((addr, want.len() as u32));
        self.want_mem.push((slot, want.to_vec()));
        self
    }

    /// Assert a final register value.
    fn want(mut self, reg: u8, value: u32) -> Self {
        self.expect.push((reg, value));
        self
    }

    /// Assert `FLAGS & mask == want & mask` on the final state.
    fn flags(mut self, mask: u32, want: u32) -> Self {
        self.flags = Some((mask, want));
        self
    }

    /// Assert the guest trapped with `code`.
    fn traps(mut self, code: u32) -> Self {
        self.trap = Some(code);
        self
    }

    fn to_diff_case(&self) -> DiffCase {
        let mut d = DiffCase::new(self.name, self.code.clone());
        for &(reg, value) in &self.regs {
            d.regs[reg as usize] = value;
        }
        for (addr, bytes) in &self.mem {
            d.mem_writes.push((*addr, bytes.clone()));
        }
        d.check_mem = self.check.clone();
        d
    }
}

fn kase(name: &'static str, code: &[u8]) -> Kase {
    Kase::new(name, code)
}

fn verify(res: &[CaseResult], cases: &[Kase]) {
    assert_eq!(res.len(), cases.len(), "result count mismatch");
    for (r, c) in res.iter().zip(cases.iter()) {
        if let Some(code) = c.trap {
            assert!(r.trapped, "case '{}': expected trap {code}", c.name);
            assert_eq!(r.trap_code, code, "case '{}': trap code", c.name);
        } else {
            assert!(
                !r.trapped,
                "case '{}': unexpected trap {}",
                c.name, r.trap_code
            );
            if let Some((mask, want)) = c.flags {
                let got = r.regs[abi::FLAGS as usize];
                assert_eq!(
                    got & mask,
                    want & mask,
                    "case '{}': FLAGS {got:#010x}, want {want:#010x} (mask {mask:#010x})",
                    c.name
                );
            }
        }
        for &(reg, want) in &c.expect {
            let got = r.regs[reg as usize];
            assert_eq!(
                got, want,
                "case '{}': gpr{reg} = {got:#010x}, want {want:#010x}",
                c.name
            );
        }
        for (slot, want) in &c.want_mem {
            let got = &r.mem[*slot];
            assert_eq!(
                got.as_slice(),
                want.as_slice(),
                "case '{}': memory slot {slot} = {got:02x?}, want {want:02x?}",
                c.name
            );
        }
        // Any register seeded by the case but not asserted must be architecturally preserved.
        for &(reg, seed) in &c.regs {
            if reg == abi::ESP || reg == abi::FLAGS {
                continue;
            }
            if c.expect.iter().any(|&(r, _)| r == reg) {
                continue;
            }
            assert_eq!(
                r.regs[reg as usize], seed,
                "case '{}': gpr{reg} should be preserved as {seed:#010x}, got {:#010x}",
                c.name, r.regs[reg as usize]
            );
        }
    }
}

// ============================================================================================
// Test 1: sign/zero extension, exchange, add/subtract-with-carry, negate, not, widen, byteswap.
// ============================================================================================

#[test]
fn diff_alu_data_movsx_movzx_xchg_adc_sbb_neg_not_cwde_cdq_bswap() {
    let cases = &[
        // --- MOVSX: sign-extending loads (r32/r16 from r8/r16/m8/m16) ---
        kase("movsx_r32_r8", &[0x0F, 0xBE, 0xC1, 0xC3])
            .set(abi::ECX, 0x80)
            .want(abi::EAX, 0xFFFF_FF80)
            .flags(ARITH, 0),
        kase("movsx_r32_r16", &[0x0F, 0xBF, 0xC1, 0xC3])
            .set(abi::ECX, 0x8000)
            .want(abi::EAX, 0xFFFF_8000)
            .flags(ARITH, 0),
        kase("movsx_r32_m8", &[0x0F, 0xBE, 0x03, 0xC3])
            .set(abi::EBX, 0x3000)
            .load(0x3000, &[0x80])
            .want(abi::EAX, 0xFFFF_FF80),
        kase("movsx_r32_m16", &[0x0F, 0xBF, 0x03, 0xC3])
            .set(abi::EBX, 0x3000)
            .load(0x3000, &[0x00, 0x80])
            .want(abi::EAX, 0xFFFF_8000),
        kase("movsx_r16_r8", &[0x66, 0x0F, 0xBE, 0xC1, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::ECX, 0x80)
            .want(abi::EAX, 0x1234_FF80),
        kase("movsx_r16_m8", &[0x66, 0x0F, 0xBE, 0x03, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EBX, 0x3000)
            .load(0x3000, &[0x80])
            .want(abi::EAX, 0x1234_FF80),
        kase("movsx_r16_r8_pos", &[0x66, 0x0F, 0xBE, 0xC1, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::ECX, 0x7F)
            .want(abi::EAX, 0x1234_007F),
        // --- MOVZX: zero-extending loads (high 16 bits of a 16-bit destination survive) ---
        kase("movzx_r32_r8", &[0x0F, 0xB6, 0xC1, 0xC3])
            .set(abi::EAX, 0xFFFF_FFFF)
            .set(abi::ECX, 0x80)
            .want(abi::EAX, 0x0000_0080)
            .flags(ARITH, 0),
        kase("movzx_r32_r16", &[0x0F, 0xB7, 0xC1, 0xC3])
            .set(abi::EAX, 0xFFFF_FFFF)
            .set(abi::ECX, 0x8000)
            .want(abi::EAX, 0x0000_8000),
        kase("movzx_r32_m8", &[0x0F, 0xB6, 0x03, 0xC3])
            .set(abi::EAX, 0xFFFF_FFFF)
            .set(abi::EBX, 0x3000)
            .load(0x3000, &[0x80])
            .want(abi::EAX, 0x0000_0080),
        kase("movzx_r32_m16", &[0x0F, 0xB7, 0x03, 0xC3])
            .set(abi::EAX, 0xFFFF_FFFF)
            .set(abi::EBX, 0x3000)
            .load(0x3000, &[0x00, 0x80])
            .want(abi::EAX, 0x0000_8000),
        kase("movzx_r16_r8_hi", &[0x66, 0x0F, 0xB6, 0xC1, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::ECX, 0x80)
            .want(abi::EAX, 0x1234_0080),
        kase("movzx_r16_m8_hi", &[0x66, 0x0F, 0xB6, 0x03, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EBX, 0x3000)
            .load(0x3000, &[0x7F])
            .want(abi::EAX, 0x1234_007F),
        // --- XCHG ---
        kase("xchg_eax_ecx_short", &[0x91, 0xC3])
            .set(abi::EAX, 0x1111_1111)
            .set(abi::ECX, 0x2222_2222)
            .want(abi::EAX, 0x2222_2222)
            .want(abi::ECX, 0x1111_1111)
            .flags(ARITH, 0),
        kase("xchg_ax_cx", &[0x66, 0x87, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_0011)
            .set(abi::ECX, 0x5678_0022)
            .want(abi::EAX, 0x1234_0022)
            .want(abi::ECX, 0x5678_0011),
        kase("xchg_ah_al", &[0x86, 0xE0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .want(abi::EAX, 0x1234_7856),
        kase("xchg_mem32_ecx", &[0x87, 0x0B, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::ECX, 0xCAFE_F00D)
            .load(0x3000, &[0xEF, 0xBE, 0xAD, 0xDE])
            .peek(0x3000, &[0x0D, 0xF0, 0xFE, 0xCA])
            .want(abi::ECX, 0xDEAD_BEEF),
        // --- ADC: 32/16/8-bit carry chains, CF = 0 and CF = 1 ---
        kase("adc32_cf1_neg1", &[0xF9, 0x15, 0xFF, 0xFF, 0xFF, 0xFF, 0xC3])
            .want(abi::EAX, 0x0000_0000)
            .flags(ARITH, 0x0000_0055),
        kase("adc32_cf0_neg1", &[0xF8, 0x15, 0xFF, 0xFF, 0xFF, 0xFF, 0xC3])
            .want(abi::EAX, 0xFFFF_FFFF)
            .flags(ARITH, 0x0000_0084),
        kase(
            "adc32_reg_chain",
            &[0xB8, 0xFF, 0xFF, 0xFF, 0xFF, 0x83, 0xC0, 0x01, 0x11, 0xCB, 0xC3],
        )
        .set(abi::EBX, 0x0000_0010)
        .set(abi::ECX, 0x0000_0020)
        .want(abi::EAX, 0x0000_0000)
        .want(abi::EBX, 0x0000_0031)
        .flags(ARITH, 0),
        kase("adc32_mem_cf1", &[0xF9, 0x13, 0x03, 0xC3])
            .set(abi::EBX, 0x3000)
            .load(0x3000, &[0xFF, 0xFF, 0xFF, 0xFF])
            .want(abi::EAX, 0x0000_0000)
            .flags(ARITH, 0x0000_0055),
        kase("adc16_cf1_neg1", &[0xF9, 0x66, 0x15, 0xFF, 0xFF, 0xC3])
            .set(abi::EAX, 0x1234_0000)
            .want(abi::EAX, 0x1234_0000)
            .flags(ARITH, 0x0000_0055),
        kase("adc16_reg_cf0", &[0xF8, 0x66, 0x11, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_0005)
            .set(abi::ECX, 0x0000_0006)
            .want(abi::EAX, 0x1234_000B)
            .flags(ARITH, 0),
        kase("adc8_cf1_max", &[0xF9, 0x14, 0xFF, 0xC3])
            .set(abi::EAX, 0x1234_5600)
            .want(abi::EAX, 0x1234_5600)
            .flags(ARITH, 0x0000_0055),
        kase("adc8_reg_cf1", &[0xF9, 0x10, 0xC8, 0xC3])
            .set(abi::EAX, 0x0000_007F)
            .set(abi::ECX, 0x0000_0001)
            .want(abi::EAX, 0x0000_0081)
            .flags(ARITH, 0x0000_0894),
        // --- SBB: 32/16/8-bit borrow chains, CF = 0 and CF = 1 ---
        kase("sbb32_cf1_neg1", &[0xF9, 0x1D, 0xFF, 0xFF, 0xFF, 0xFF, 0xC3])
            .want(abi::EAX, 0x0000_0000)
            .flags(ARITH, 0x0000_0055),
        kase("sbb32_cf0_neg1", &[0xF8, 0x1D, 0xFF, 0xFF, 0xFF, 0xFF, 0xC3])
            .want(abi::EAX, 0x0000_0001)
            .flags(ARITH, 0x0000_0011),
        kase(
            "sbb32_reg_cf1",
            &[0xF9, 0xB8, 0x05, 0x00, 0x00, 0x00, 0x19, 0xC8, 0xC3],
        )
        .set(abi::ECX, 0x0000_0003)
        .want(abi::EAX, 0x0000_0001)
        .flags(ARITH, 0),
        kase("sbb32_cf1_self", &[0xF9, 0x19, 0xC0, 0xC3])
            .want(abi::EAX, 0xFFFF_FFFF)
            .flags(ARITH, 0x0000_0095),
        kase("sbb16_cf1", &[0xF9, 0x66, 0x19, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_0000)
            .set(abi::ECX, 0x0000_0000)
            .want(abi::EAX, 0x1234_FFFF)
            .flags(ARITH, 0x0000_0095),
        kase("sbb16_cf0", &[0xF8, 0x66, 0x19, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_0005)
            .set(abi::ECX, 0x0000_0002)
            .want(abi::EAX, 0x1234_0003)
            .flags(ARITH, 0x0000_0004),
        kase("sbb8_cf1", &[0xF9, 0x18, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_5600)
            .set(abi::ECX, 0x0000_0001)
            .want(abi::EAX, 0x1234_56FE)
            .flags(ARITH, 0x0000_0091),
        kase("sbb8_cf0_borrow", &[0xF8, 0x18, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_5610)
            .set(abi::ECX, 0x0000_0020)
            .want(abi::EAX, 0x1234_56F0)
            .flags(ARITH, 0x0000_0085),
        // --- NEG ---
        kase("neg_eax_zero", &[0xF7, 0xD8, 0xC3])
            .want(abi::EAX, 0x0000_0000)
            .flags(ARITH, 0x0000_0044),
        kase("neg_eax_int_min", &[0xF7, 0xD8, 0xC3])
            .set(abi::EAX, 0x8000_0000)
            .want(abi::EAX, 0x8000_0000)
            .flags(ARITH, 0x0000_0885),
        kase("neg_eax_five", &[0xF7, 0xD8, 0xC3])
            .set(abi::EAX, 0x0000_0005)
            .want(abi::EAX, 0xFFFF_FFFB)
            .flags(ARITH, 0x0000_0091),
        kase("neg_al_0x80", &[0xF6, 0xD8, 0xC3])
            .set(abi::EAX, 0x1234_5680)
            .want(abi::EAX, 0x1234_5680)
            .flags(ARITH, 0x0000_0881),
        kase("neg_al_0x01", &[0xF6, 0xD8, 0xC3])
            .set(abi::EAX, 0x1234_5601)
            .want(abi::EAX, 0x1234_56FF)
            .flags(ARITH, 0x0000_0095),
        // --- NOT: flags must be completely untouched ---
        kase("not_eax", &[0xF7, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0xEDCB_A987)
            .flags(ARITH_DF, ARITH),
        kase("not_ax", &[0x66, 0xF7, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0x1234_A987)
            .flags(ARITH_DF, ARITH),
        kase("not_al", &[0xF6, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0x1234_5687)
            .flags(ARITH_DF, ARITH),
        // --- CWDE / CDQ / BSWAP ---
        kase("cwde_neg", &[0x98, 0xC3])
            .set(abi::EAX, 0x1234_8001)
            .want(abi::EAX, 0xFFFF_8001)
            .flags(ARITH, 0),
        kase("cwde_pos", &[0x98, 0xC3])
            .set(abi::EAX, 0x1234_7FFF)
            .want(abi::EAX, 0x0000_7FFF),
        kase("cdq_neg", &[0x99, 0xC3])
            .set(abi::EAX, 0x8000_0000)
            .set(abi::EDX, 0x1234_5678)
            .want(abi::EDX, 0xFFFF_FFFF),
        kase("cdq_pos", &[0x99, 0xC3])
            .set(abi::EAX, 0x7FFF_FFFF)
            .set(abi::EDX, 0x1234_5678)
            .want(abi::EDX, 0x0000_0000),
        kase("bswap_eax", &[0x0F, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .want(abi::EAX, 0x7856_3412),
        kase("bswap_ecx", &[0x0F, 0xC9, 0xC3])
            .set(abi::ECX, 0xAABB_CCDD)
            .want(abi::ECX, 0xDDCC_BBAA),
    ];
    let diff: Vec<DiffCase> = cases.iter().map(Kase::to_diff_case).collect();
    let Some(res) = run_llvm_diff_cases("core_alu_data", &diff, false) else {
        return;
    };
    verify(&res, cases);
}

// ============================================================================================
// Test 2: XADD, CMPXCHG, XLAT, PUSHAD/POPAD, PUSHF/POPF.
// ============================================================================================

#[test]
fn diff_xadd_cmpxchg_xlat_pushad_popad_pushf_popf() {
    let cases = &[
        // --- XADD (dest = sum, src = original dest) ---
        kase("xadd32_ovf", &[0x0F, 0xC1, 0xC8, 0xC3])
            .set(abi::EAX, 0x8000_0005)
            .set(abi::ECX, 0x8000_0003)
            .want(abi::EAX, 0x0000_0008)
            .want(abi::ECX, 0x8000_0005)
            .flags(ARITH, 0x0000_0801),
        kase("xadd_mem32", &[0x0F, 0xC1, 0x13, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::EDX, 0x0000_0005)
            .load(0x3000, &[0x07, 0x00, 0x00, 0x00])
            .peek(0x3000, &[0x0C, 0x00, 0x00, 0x00])
            .want(abi::EDX, 0x0000_0007)
            .flags(ARITH, 0x0000_0004),
        kase("xadd16_ovf", &[0x66, 0x0F, 0xC1, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_7FFF)
            .set(abi::ECX, 0x0000_0001)
            .want(abi::EAX, 0x1234_8000)
            .want(abi::ECX, 0x0000_7FFF)
            .flags(ARITH, 0x0000_0894),
        kase("xadd8_af", &[0x0F, 0xC0, 0xF2, 0xC3])
            .set(abi::EDX, 0x0000_0F0F)
            .want(abi::EDX, 0x0000_0F1E)
            .flags(ARITH, 0x0000_0014),
        // --- CMPXCHG (compare EAX/AX/AL with dest; ZF, dest, accumulator) ---
        kase("cmpxchg32_equal", &[0x0F, 0xB1, 0xD1, 0xC3])
            .set(abi::EAX, 0x1111_1111)
            .set(abi::ECX, 0x1111_1111)
            .set(abi::EDX, 0x2222_2222)
            .want(abi::ECX, 0x2222_2222)
            .want(abi::EAX, 0x1111_1111)
            .flags(ARITH, 0x0000_0044),
        kase("cmpxchg32_unequal", &[0x0F, 0xB1, 0xD1, 0xC3])
            .set(abi::EAX, 0x1111_1111)
            .set(abi::ECX, 0x3333_3333)
            .set(abi::EDX, 0x2222_2222)
            .want(abi::EAX, 0x3333_3333)
            .want(abi::ECX, 0x3333_3333)
            .flags(ARITH, 0x0000_0095),
        kase("cmpxchg16_equal", &[0x66, 0x0F, 0xB1, 0xD1, 0xC3])
            .set(abi::EAX, 0x1234_1111)
            .set(abi::ECX, 0x1234_1111)
            .set(abi::EDX, 0x0000_2222)
            .want(abi::ECX, 0x1234_2222)
            .flags(ARITH, 0x0000_0044),
        kase("cmpxchg8_equal", &[0x0F, 0xB0, 0xD1, 0xC3])
            .set(abi::EAX, 0x1234_5611)
            .set(abi::ECX, 0x0000_0011)
            .set(abi::EDX, 0x0000_0022)
            .want(abi::ECX, 0x0000_0022)
            .want(abi::EAX, 0x1234_5611)
            .flags(ARITH, 0x0000_0044),
        kase("cmpxchg_mem_equal", &[0x0F, 0xB1, 0x13, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::EAX, 0x1122_3344)
            .set(abi::EDX, 0xAABB_CCDD)
            .load(0x3000, &[0x44, 0x33, 0x22, 0x11])
            .peek(0x3000, &[0xDD, 0xCC, 0xBB, 0xAA])
            .flags(ARITH, 0x0000_0044),
        kase("cmpxchg_mem_unequal", &[0x0F, 0xB1, 0x13, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::EAX, 0x1122_3344)
            .set(abi::EDX, 0xAABB_CCDD)
            .load(0x3000, &[0x88, 0x77, 0x66, 0x55])
            .peek(0x3000, &[0x88, 0x77, 0x66, 0x55])
            .want(abi::EAX, 0x5566_7788)
            .flags(ARITH, 0x0000_0091),
        // --- XLAT (AL-indexed table lookup; 16-bit address-size wrap, 32-bit, fs:) ---
        kase("xlat_16bit_addr", &[0x67, 0xD7, 0xC3])
            .set(abi::EBX, 0x0002_3300)
            .set(abi::EAX, 0x0000_0005)
            .load(0x3305, &[0xAB])
            .want(abi::EAX, 0x0000_00AB),
        kase("xlat_32bit_addr", &[0xD7, 0xC3])
            .set(abi::EBX, 0x0000_3300)
            .set(abi::EAX, 0x0000_0020)
            .load(0x3320, &[0xCD])
            .want(abi::EAX, 0x0000_00CD),
        kase("xlat_fs", &[0x64, 0xD7, 0xC3])
            .set(abi::EBX, 0x0000_0010)
            .set(abi::EAX, 0x0000_0002)
            .load(0x2012, &[0xEF])
            .want(abi::EAX, 0x0000_00EF),
        // --- PUSHAD / POPAD: saved ESP slot clobbered, all other GPRs restored ---
        kase(
            "pushad_popad",
            &[
                0x60, // pushad
                0xC7, 0x44, 0x24, 0x0C, 0xEF, 0xBE, 0xAD, 0xDE, // mov dword [esp+12], 0xDEADBEEF
                0xB8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1
                0xB9, 0x02, 0x00, 0x00, 0x00, // mov ecx, 2
                0xBA, 0x03, 0x00, 0x00, 0x00, // mov edx, 3
                0xBB, 0x04, 0x00, 0x00, 0x00, // mov ebx, 4
                0xBD, 0x05, 0x00, 0x00, 0x00, // mov ebp, 5
                0xBE, 0x06, 0x00, 0x00, 0x00, // mov esi, 6
                0xBF, 0x07, 0x00, 0x00, 0x00, // mov edi, 7
                0x61, // popad
                0xC3, // ret
            ],
        )
        .set(abi::EAX, 0x1111_1111)
        .set(abi::ECX, 0x2222_2222)
        .set(abi::EDX, 0x3333_3333)
        .set(abi::EBX, 0x4444_4444)
        .set(abi::EBP, 0x5555_5555)
        .set(abi::ESI, 0x6666_6666)
        .set(abi::EDI, 0x7777_7777)
        .want(abi::EAX, 0x1111_1111)
        .want(abi::ECX, 0x2222_2222)
        .want(abi::EDX, 0x3333_3333)
        .want(abi::EBX, 0x4444_4444)
        .want(abi::EBP, 0x5555_5555)
        .want(abi::ESI, 0x6666_6666)
        .want(abi::EDI, 0x7777_7777)
        .want(abi::ESP, 0x0000_1004)
        .peek(
            0x0FE0,
            &[
                0x77, 0x77, 0x77, 0x77, // [0x0FE0] = EDI
                0x66, 0x66, 0x66, 0x66, // [0x0FE4] = ESI
                0x55, 0x55, 0x55, 0x55, // [0x0FE8] = EBP
                0xEF, 0xBE, 0xAD, 0xDE, // [0x0FEC] = saved ESP (overwritten)
                0x44, 0x44, 0x44, 0x44, // [0x0FF0] = EBX
                0x33, 0x33, 0x33, 0x33, // [0x0FF4] = EDX
                0x22, 0x22, 0x22, 0x22, // [0x0FF8] = ECX
                0x11, 0x11, 0x11, 0x11, // [0x0FFC] = EAX
            ],
        ),
        // --- PUSHF/POPF: POPFw preserves EFLAGS[31:16], SAHF updates SF:ZF:AF:PF:CF ---
        kase(
            "pushf_popf_upper",
            &[
                0x9C, // pushfd
                0x66, 0x68, 0xD5, 0x08, // push word 0x08D5
                0x66, 0x9D, // popfw
                0x9F, // lahf
                0xB4, 0x45, // mov ah, 0x45
                0x9E, // sahf
                0x9C, // pushfd
                0x5A, // pop edx
                0x9D, // popfd
                0xC3, // ret
            ],
        )
        .set(abi::FLAGS, 0x0024_0401)
        .want(abi::EDX, 0x0024_0847)
        .want(abi::FLAGS, 0x0024_0403)
        .flags(0xFFFF_FFFF, 0x0024_0403),
    ];
    let diff: Vec<DiffCase> = cases.iter().map(Kase::to_diff_case).collect();
    let Some(res) = run_llvm_diff_cases("core_xadd_cmpxchg_stack", &diff, false) else {
        return;
    };
    verify(&res, cases);
}

// ============================================================================================
// Test 3: MUL / IMUL / DIV / IDIV (1-op, 2-op, 3-op) and #DE traps.
// ============================================================================================

#[test]
fn diff_mul_imul_div_idiv_and_de_traps() {
    let cases = &[
        // --- 1-op 8-bit MUL/IMUL: AX result, EDX and EAX[31:16] untouched ---
        kase("mul_bl_noovf", &[0xF6, 0xE3, 0xC3])
            .set(abi::EAX, 0x1234_0010)
            .set(abi::EBX, 0x0000_0005)
            .set(abi::EDX, 0xDEAD_BEEF)
            .want(abi::EAX, 0x1234_0050)
            .want(abi::EDX, 0xDEAD_BEEF)
            .flags(CF_OF, 0),
        kase("mul_bl_ovf", &[0xF6, 0xE3, 0xC3])
            .set(abi::EAX, 0x1234_0020)
            .set(abi::EBX, 0x0000_0010)
            .set(abi::EDX, 0xDEAD_BEEF)
            .want(abi::EAX, 0x1234_0200)
            .want(abi::EDX, 0xDEAD_BEEF)
            .flags(CF_OF, CF_OF),
        kase("imul_bl_noovf", &[0xF6, 0xEB, 0xC3])
            .set(abi::EAX, 0x1234_FFF6)
            .set(abi::EBX, 0x0000_00FB)
            .set(abi::EDX, 0xDEAD_BEEF)
            .want(abi::EAX, 0x1234_0032)
            .want(abi::EDX, 0xDEAD_BEEF)
            .flags(CF_OF, 0),
        kase("imul_bl_ovf", &[0xF6, 0xEB, 0xC3])
            .set(abi::EAX, 0x1234_FF80)
            .set(abi::EBX, 0x0000_0080)
            .want(abi::EAX, 0x1234_4000)
            .flags(CF_OF, CF_OF),
        // --- 1-op 16-bit MUL/IMUL: DX:AX result, EAX/EDX[31:16] untouched ---
        kase("mul_bx_noovf", &[0x66, 0xF7, 0xE3, 0xC3])
            .set(abi::EAX, 0x1234_0003)
            .set(abi::EBX, 0x0000_0004)
            .set(abi::EDX, 0xDEAD_BEEF)
            .want(abi::EAX, 0x1234_000C)
            .want(abi::EDX, 0xDEAD_0000)
            .flags(CF_OF, 0),
        kase("mul_bx_ovf", &[0x66, 0xF7, 0xE3, 0xC3])
            .set(abi::EAX, 0x1234_1000)
            .set(abi::EBX, 0x0000_0010)
            .set(abi::EDX, 0xDEAD_BEEF)
            .want(abi::EAX, 0x1234_0000)
            .want(abi::EDX, 0xDEAD_0001)
            .flags(CF_OF, CF_OF),
        kase("imul_bx_ovf", &[0x66, 0xF7, 0xEB, 0xC3])
            .set(abi::EAX, 0x1234_0100)
            .set(abi::EBX, 0x0000_0100)
            .set(abi::EDX, 0xDEAD_BEEF)
            .want(abi::EAX, 0x1234_0000)
            .want(abi::EDX, 0xDEAD_0001)
            .flags(CF_OF, CF_OF),
        // --- 1-op 32-bit MUL/IMUL: EDX:EAX ---
        kase("mul_dword_mem", &[0xF7, 0x23, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::EAX, 0x8000_0001)
            .load(0x3000, &[0x04, 0x00, 0x00, 0x00])
            .want(abi::EAX, 0x0000_0004)
            .want(abi::EDX, 0x0000_0002)
            .flags(CF_OF, CF_OF),
        kase("imul_ecx_fit", &[0xF7, 0xE9, 0xC3])
            .set(abi::EAX, 0xFFFF_FFF6)
            .set(abi::ECX, 0x0000_0005)
            .want(abi::EAX, 0xFFFF_FFCE)
            .want(abi::EDX, 0xFFFF_FFFF)
            .flags(CF_OF, 0),
        kase("imul_ecx_ovf", &[0xF7, 0xE9, 0xC3])
            .set(abi::EAX, 0xFFFF_FF00)
            .set(abi::ECX, 0x0100_0000)
            .want(abi::EAX, 0x0000_0000)
            .want(abi::EDX, 0xFFFF_FFFF)
            .flags(CF_OF, CF_OF),
        // --- 2-op / 3-op IMUL ---
        kase("imul_2op_ax_cx", &[0x66, 0x0F, 0xAF, 0xC1, 0xC3])
            .set(abi::EAX, 0x1234_0003)
            .set(abi::ECX, 0x0000_0004)
            .want(abi::EAX, 0x1234_000C)
            .flags(CF_OF, 0),
        kase("imul_3op_dx_cx_7", &[0x66, 0x6B, 0xD1, 0x07, 0xC3])
            .set(abi::ECX, 0x0000_0005)
            .set(abi::EDX, 0xDEAD_0000)
            .want(abi::EDX, 0xDEAD_0023)
            .flags(CF_OF, 0),
        kase("imul_2op_esi_ecx", &[0x0F, 0xAF, 0xF1, 0xC3])
            .set(abi::ESI, 0x0000_0007)
            .set(abi::ECX, 0xFFFF_FFFA)
            .want(abi::ESI, 0xFFFF_FFD6)
            .flags(CF_OF, 0),
        kase("imul_3op_edi_esi_2000", &[0x69, 0xFE, 0xD0, 0x07, 0x00, 0x00, 0xC3])
            .set(abi::ESI, 0x0020_0000)
            .want(abi::EDI, 0xFA00_0000)
            .flags(CF_OF, CF_OF),
        // --- DIV / IDIV, 8-bit ---
        kase("div_cl_ok", &[0xF6, 0xF1, 0xC3])
            .set(abi::EAX, 0x1234_0067)
            .set(abi::ECX, 0x0000_000A)
            .set(abi::EDX, 0xDEAD_BEEF)
            .want(abi::EAX, 0x1234_030A)
            .want(abi::EDX, 0xDEAD_BEEF),
        kase("idiv_cl_ok", &[0xF6, 0xF9, 0xC3])
            .set(abi::EAX, 0x1234_FF9C)
            .set(abi::ECX, 0x0000_0007)
            .set(abi::EDX, 0xDEAD_BEEF)
            .want(abi::EAX, 0x1234_FEF2)
            .want(abi::EDX, 0xDEAD_BEEF),
        kase("div_cl_ovf_trap", &[0xF6, 0xF1, 0xC3])
            .set(abi::EAX, 0x1234_0200)
            .set(abi::ECX, 0x0000_0001)
            .set(abi::EDX, 0xDEAD_BEEF)
            .want(abi::EAX, 0x1234_0200)
            .traps(abi::TRAP_DIV_ERROR),
        // --- DIV / IDIV, 16-bit ---
        kase("div_cx_ok", &[0x66, 0xF7, 0xF1, 0xC3])
            .set(abi::EAX, 0x1234_0005)
            .set(abi::EDX, 0xDEAD_0001)
            .set(abi::ECX, 0x0000_0003)
            .want(abi::EAX, 0x1234_5557)
            .want(abi::EDX, 0xDEAD_0000),
        kase("idiv_cx_ok", &[0x66, 0xF7, 0xF9, 0xC3])
            .set(abi::EAX, 0x1234_FF9C)
            .set(abi::EDX, 0xDEAD_FFFF)
            .set(abi::ECX, 0x0000_FFF9)
            .want(abi::EAX, 0x1234_000E)
            .want(abi::EDX, 0xDEAD_FFFE),
        kase("idiv_cx_int_min_trap", &[0x66, 0xF7, 0xF9, 0xC3])
            .set(abi::EAX, 0x1234_0000)
            .set(abi::EDX, 0xDEAD_8000)
            .set(abi::ECX, 0xFFFF_FFFF)
            .want(abi::EAX, 0x1234_0000)
            .traps(abi::TRAP_DIV_ERROR),
        // --- DIV / IDIV, 32-bit ---
        kase("div_ecx_ok", &[0xF7, 0xF1, 0xC3])
            .set(abi::EAX, 0x8000_0005)
            .set(abi::EDX, 0x0000_0001)
            .set(abi::ECX, 0x0000_0003)
            .want(abi::EAX, 0x8000_0001)
            .want(abi::EDX, 0x0000_0002),
        kase("idiv_ecx_ok", &[0xF7, 0xF9, 0xC3])
            .set(abi::EAX, 0x0000_0064)
            .set(abi::ECX, 0xFFFF_FFF9)
            .want(abi::EAX, 0xFFFF_FFF2)
            .want(abi::EDX, 0x0000_0002),
        kase("idiv_ecx_high_bit", &[0xF7, 0xF9, 0xC3])
            .set(abi::EAX, 0x8000_0000)
            .set(abi::EDX, 0x0000_0001)
            .set(abi::ECX, 0xFFFF_FFFC)
            .want(abi::EAX, 0xA000_0000)
            .want(abi::EDX, 0x0000_0000),
        kase("div_ecx_zero_trap", &[0xF7, 0xF1, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::ECX, 0x0000_0000)
            .want(abi::EAX, 0x1234_5678)
            .traps(abi::TRAP_DIV_ERROR),
        kase("div_ecx_ovf_trap", &[0xF7, 0xF1, 0xC3])
            .set(abi::EAX, 0x0000_0000)
            .set(abi::EDX, 0x0000_0001)
            .set(abi::ECX, 0x0000_0001)
            .want(abi::EAX, 0x0000_0000)
            .traps(abi::TRAP_DIV_ERROR),
        kase("idiv_ecx_int64_min_trap", &[0xF7, 0xF9, 0xC3])
            .set(abi::EAX, 0x0000_0000)
            .set(abi::EDX, 0x8000_0000)
            .set(abi::ECX, 0xFFFF_FFFF)
            .want(abi::EAX, 0x0000_0000)
            .traps(abi::TRAP_DIV_ERROR),
    ];
    let diff: Vec<DiffCase> = cases.iter().map(Kase::to_diff_case).collect();
    let Some(res) = run_llvm_diff_cases("core_mul_div", &diff, false) else {
        return;
    };
    verify(&res, cases);
}

// ============================================================================================
// Test 4: shifts, rotates, double shifts, bit test/scan, SETcc, JCXZ.
// ============================================================================================

#[test]
fn diff_shifts_rotates_shld_shrd_bt_bsf_bsr_setcc_jcxz() {
    let cases = &[
        // --- SHR/SAR/SHL: count 0 and count 32 (masked to 0) preserve every flag ---
        kase("shr32_cnt0_preserve", &[0xC1, 0xE8, 0x00, 0xC3])
            .set(abi::EAX, 0x8000_0001)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0x8000_0001)
            .flags(ARITH_DF, ARITH),
        kase("sar32_cnt0_preserve", &[0xC1, 0xF8, 0x00, 0xC3])
            .set(abi::EAX, 0x8000_0001)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0x8000_0001)
            .flags(ARITH_DF, ARITH),
        kase("shl32_cnt0_preserve", &[0xC1, 0xE0, 0x00, 0xC3])
            .set(abi::EAX, 0x8000_0001)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0x8000_0001)
            .flags(ARITH_DF, ARITH),
        kase("shr32_cnt32_preserve", &[0xC1, 0xE8, 0x20, 0xC3])
            .set(abi::EAX, 0x8000_0001)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0x8000_0001)
            .flags(ARITH_DF, ARITH),
        kase("sar32_cnt32_preserve", &[0xC1, 0xF8, 0x20, 0xC3])
            .set(abi::EAX, 0x8000_0001)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0x8000_0001)
            .flags(ARITH_DF, ARITH),
        kase("shr16_cnt0_preserve", &[0x66, 0xC1, 0xE8, 0x00, 0xC3])
            .set(abi::EAX, 0x8000_0001)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0x8000_0001)
            .flags(ARITH_DF, ARITH),
        kase("shr8_cnt0_preserve", &[0xC0, 0xE8, 0x00, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0x1234_5681)
            .flags(ARITH_DF, ARITH),
        kase("sar8_cnt32_preserve", &[0xC0, 0xF8, 0x20, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, ARITH)
            .want(abi::EAX, 0x1234_5681)
            .flags(ARITH_DF, ARITH),
        // --- SHR / SAR, counts 1, 7, 8, 15, 31 ---
        kase("sar_al_1", &[0xD0, 0xF8, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .want(abi::EAX, 0x1234_56C0)
            .flags(SHIFT_1, 0x0000_0085),
        kase("shr_al_1", &[0xD0, 0xE8, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .want(abi::EAX, 0x1234_5640)
            .flags(SHIFT_1, 0x0000_0801),
        kase("sar_eax_31", &[0xC1, 0xF8, 0x1F, 0xC3])
            .set(abi::EAX, 0x8000_0000)
            .want(abi::EAX, 0xFFFF_FFFF)
            .flags(SHIFT_N, 0x0000_0084),
        kase("shr_eax_31", &[0xC1, 0xE8, 0x1F, 0xC3])
            .set(abi::EAX, 0x8000_0000)
            .want(abi::EAX, 0x0000_0001)
            .flags(SHIFT_N, 0),
        kase("shr_eax_1", &[0xD1, 0xE8, 0xC3])
            .set(abi::EAX, 0x8000_0001)
            .want(abi::EAX, 0x4000_0000)
            .flags(SHIFT_1, 0x0000_0805),
        kase("sar_eax_1", &[0xD1, 0xF8, 0xC3])
            .set(abi::EAX, 0x8000_0001)
            .want(abi::EAX, 0xC000_0000)
            .flags(SHIFT_1, 0x0000_0085),
        kase("sar_ax_1", &[0x66, 0xD1, 0xF8, 0xC3])
            .set(abi::EAX, 0x1234_8001)
            .want(abi::EAX, 0x1234_C000)
            .flags(SHIFT_1, 0x0000_0085),
        kase("shr_ax_1", &[0x66, 0xD1, 0xE8, 0xC3])
            .set(abi::EAX, 0x1234_8001)
            .want(abi::EAX, 0x1234_4000)
            .flags(SHIFT_1, 0x0000_0805),
        kase("shr_eax_8", &[0xC1, 0xE8, 0x08, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .want(abi::EAX, 0x0012_3456)
            .flags(SHIFT_N, 0x0000_0004),
        kase("sar_eax_15", &[0xC1, 0xF8, 0x0F, 0xC3])
            .set(abi::EAX, 0x0000_8000)
            .want(abi::EAX, 0x0000_0001)
            .flags(SHIFT_N, 0),
        kase("shr_ax_15", &[0x66, 0xC1, 0xE8, 0x0F, 0xC3])
            .set(abi::EAX, 0x1234_8000)
            .want(abi::EAX, 0x1234_0001)
            .flags(SHIFT_N, 0),
        kase("sar_ax_15", &[0x66, 0xC1, 0xF8, 0x0F, 0xC3])
            .set(abi::EAX, 0x1234_8000)
            .want(abi::EAX, 0x1234_FFFF)
            .flags(SHIFT_N, 0x0000_0084),
        kase("shr_al_7", &[0xC0, 0xE8, 0x07, 0xC3])
            .set(abi::EAX, 0x1234_56C3)
            .want(abi::EAX, 0x1234_5601)
            .flags(SHIFT_N, 0x0000_0001),
        kase("shl_eax_1", &[0xD1, 0xE0, 0xC3])
            .set(abi::EAX, 0x4000_0001)
            .want(abi::EAX, 0x8000_0002)
            .flags(SHIFT_1, 0x0000_0880),
        // --- ROL / ROR / RCL / RCR: CF/OF updated, all other flags preserved ---
        kase("rol_al_1", &[0xD0, 0xC0, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5603)
            .flags(ROTATE_1, PRESET | 0x0000_0801),
        kase("rol_al_0", &[0xC0, 0xC0, 0x00, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5681)
            .flags(ARITH_DF, PRESET),
        kase("ror_al_1", &[0xD0, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_56C0)
            .flags(ROTATE_1, PRESET | 0x0000_0001),
        kase("rcl_al_1_cf0", &[0xF8, 0xD0, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5602)
            .flags(ROTATE_1, PRESET | 0x0000_0801),
        kase("rcl_al_1_cf1", &[0xF9, 0xD0, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5640)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5681)
            .flags(ROTATE_1, PRESET | 0x0000_0800),
        kase("rcr_al_1_cf0", &[0xF8, 0xD0, 0xD8, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5640)
            .flags(ROTATE_1, PRESET | 0x0000_0801),
        kase("rcr_al_1_cf1", &[0xF9, 0xD0, 0xD8, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_56C0)
            .flags(ROTATE_1, PRESET | 0x0000_0001),
        kase("rol_eax_1", &[0xD1, 0xC0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x2468_ACF0)
            .flags(ROTATE_1, PRESET),
        kase("ror_eax_1", &[0xD1, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x091A_2B3C)
            .flags(ROTATE_1, PRESET),
        kase("rol_eax_7", &[0xC1, 0xC0, 0x07, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1A2B_3C09)
            .flags(ROTATE_N, PRESET | 0x0000_0001),
        kase("ror_eax_7", &[0xC1, 0xC8, 0x07, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0xF024_68AC)
            .flags(ROTATE_N, PRESET | 0x0000_0001),
        kase("rol_eax_9", &[0xC1, 0xC0, 0x09, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x68AC_F024)
            .flags(ROTATE_N, PRESET),
        kase("ror_eax_9", &[0xC1, 0xC8, 0x09, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x3C09_1A2B)
            .flags(ROTATE_N, PRESET),
        kase("rol_eax_31", &[0xC1, 0xC0, 0x1F, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x091A_2B3C)
            .flags(ROTATE_N, PRESET),
        kase("ror_eax_31", &[0xC1, 0xC8, 0x1F, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x2468_ACF0)
            .flags(ROTATE_N, PRESET),
        kase("rol_eax_32", &[0xC1, 0xC0, 0x20, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5678)
            .flags(ARITH_DF, PRESET),
        kase("ror_eax_32", &[0xC1, 0xC8, 0x20, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5678)
            .flags(ARITH_DF, PRESET),
        kase("rol_ax_9", &[0x66, 0xC1, 0xC0, 0x09, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_F0AC)
            .flags(ROTATE_N, PRESET),
        kase("ror_al_7", &[0xC0, 0xC8, 0x07, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5603)
            .flags(ROTATE_N, PRESET),
        kase("rcl_al_9_wrap", &[0xF9, 0xC0, 0xD0, 0x09, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5681)
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("rcl_ax_17_wrap", &[0xF9, 0x66, 0xC1, 0xD0, 0x11, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5681)
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("rcl_eax_33_masked_one", &[0xF9, 0xC1, 0xD0, 0x21, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x2468_ACF1)
            .flags(ROTATE_1, PRESET),
        kase("rcl_al_8", &[0xF9, 0xC0, 0xD0, 0x08, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_56C0)
            .flags(ROTATE_N, PRESET | 0x0000_0001),
        kase("rcr_al_8", &[0xF9, 0xC0, 0xD8, 0x08, 0xC3])
            .set(abi::EAX, 0x1234_5681)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5603)
            .flags(ROTATE_N, PRESET | 0x0000_0001),
        kase("rcl_eax_1_cf1", &[0xF9, 0xD1, 0xD0, 0xC3])
            .set(abi::EAX, 0x8000_0000)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x0000_0001)
            .flags(ROTATE_1, PRESET | 0x0000_0801),
        kase("rcr_eax_1_cf1", &[0xF8, 0xD1, 0xD8, 0xC3])
            .set(abi::EAX, 0x1234_5679)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x091A_2B3C)
            .flags(ROTATE_1, PRESET | 0x0000_0001),
        // --- SHLD / SHRD ---
        kase("shld_imm12", &[0x0F, 0xA4, 0xD0, 0x0C, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .want(abi::EAX, 0x4567_89AB)
            .flags(SHIFT_N, 0x0000_0001),
        kase("shld_cl_0", &[0x0F, 0xA5, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5678)
            .flags(ARITH_DF, PRESET),
        kase("shld_cl_1", &[0x0F, 0xA5, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .set(abi::ECX, 0x0000_0001)
            .want(abi::EAX, 0x2468_ACF1)
            .flags(SHIFT_1, 0),
        kase("shld_cl_15", &[0x0F, 0xA5, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .set(abi::ECX, 0x0000_000F)
            .want(abi::EAX, 0x2B3C_4D5E)
            .flags(SHIFT_N, 0),
        kase("shld_cl_31", &[0x0F, 0xA5, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .set(abi::ECX, 0x0000_001F)
            .want(abi::EAX, 0x4D5E_6F78)
            .flags(SHIFT_N, 0x0000_0004),
        kase("shld_cl_32", &[0x0F, 0xA5, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .set(abi::ECX, 0x0000_0020)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5678)
            .flags(ARITH_DF, PRESET),
        kase("shrd_imm7", &[0x0F, 0xAC, 0xC2, 0x07, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .want(abi::EDX, 0xF135_79BD)
            .flags(SHIFT_N, 0x0000_0085),
        kase("shrd_cl_1", &[0x0F, 0xAD, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .set(abi::ECX, 0x0000_0001)
            .want(abi::EAX, 0x091A_2B3C)
            .flags(SHIFT_1, 0x0000_0004),
        kase("shrd_cl_15", &[0x0F, 0xAD, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .set(abi::ECX, 0x0000_000F)
            .want(abi::EAX, 0xBDE0_2468)
            .flags(SHIFT_N, 0x0000_0081),
        kase("shrd_cl_31", &[0x0F, 0xAD, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .set(abi::ECX, 0x0000_001F)
            .want(abi::EAX, 0x3579_BDE0)
            .flags(SHIFT_N, 0),
        kase("shrd_cl_32", &[0x0F, 0xAD, 0xD0, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDX, 0x9ABC_DEF0)
            .set(abi::ECX, 0x0000_0020)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5678)
            .flags(ARITH_DF, PRESET),
        // --- BT / BTS / BTR / BTC: only CF changes (bit-string walks into adjacent dwords) ---
        kase("bt_eax_ecx_bit7", &[0x0F, 0xA3, 0xC8, 0xC3])
            .set(abi::EAX, 0x0400_1080)
            .set(abi::ECX, 0x0000_0007)
            .set(abi::FLAGS, PRESET)
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("bt_eax_imm26", &[0x0F, 0xBA, 0xE0, 0x1A, 0xC3])
            .set(abi::EAX, 0x0400_1080)
            .set(abi::FLAGS, PRESET)
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("bt_eax_imm5_clear", &[0x0F, 0xBA, 0xE0, 0x05, 0xC3])
            .set(abi::EAX, 0x0400_1080)
            .set(abi::FLAGS, PRESET)
            .flags(ARITH_DF, PRESET),
        kase("bt_mem_bit37", &[0x0F, 0xA3, 0x0B, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::ECX, 0x0000_0025)
            .set(abi::FLAGS, PRESET)
            .load(0x3004, &[0x20, 0x00, 0x00, 0x00])
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("bt_mem_bit33", &[0x0F, 0xA3, 0x0B, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::ECX, 0x0000_0021)
            .set(abi::FLAGS, PRESET)
            .load(0x3004, &[0x02, 0x00, 0x00, 0x00])
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("bt_mem_bit65", &[0x0F, 0xA3, 0x0B, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::ECX, 0x0000_0041)
            .set(abi::FLAGS, PRESET)
            .load(0x3008, &[0x02, 0x00, 0x00, 0x00])
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("bt_mem_neg3", &[0x0F, 0xA3, 0x0B, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::ECX, 0xFFFF_FFFD)
            .set(abi::FLAGS, PRESET)
            .load(0x2FFC, &[0x00, 0x00, 0x00, 0x20])
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("bts_eax_ecx_bit3", &[0x0F, 0xAB, 0xC8, 0xC3])
            .set(abi::ECX, 0x0000_0003)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x0000_0008)
            .flags(ARITH_DF, PRESET),
        kase("bts_mem_bit37", &[0x0F, 0xAB, 0x0B, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::ECX, 0x0000_0025)
            .set(abi::FLAGS, PRESET)
            .load(0x3004, &[0x00, 0x00, 0x00, 0x00])
            .peek(0x3004, &[0x20, 0x00, 0x00, 0x00])
            .flags(ARITH_DF, PRESET),
        kase("btr_eax_ecx", &[0x0F, 0xB3, 0xC8, 0xC3])
            .set(abi::EAX, 0xFFFF_FFFF)
            .set(abi::ECX, 0x0000_0003)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0xFFFF_FFF7)
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("btc_eax_imm0", &[0x0F, 0xBA, 0xF8, 0x00, 0xC3])
            .set(abi::EAX, 0x0000_0001)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x0000_0000)
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("btc_mem_bit33", &[0x0F, 0xBB, 0x13, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::EDX, 0x0000_0021)
            .set(abi::FLAGS, PRESET)
            .load(0x3004, &[0x02, 0x00, 0x00, 0x00])
            .peek(0x3004, &[0x00, 0x00, 0x00, 0x00])
            .flags(ARITH_DF, PRESET | 0x0000_0001),
        kase("bts_ax_ecx_bit3", &[0x66, 0x0F, 0xAB, 0xC8, 0xC3])
            .set(abi::EAX, 0x1234_0000)
            .set(abi::ECX, 0x0000_0003)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_0008)
            .flags(ARITH_DF, PRESET),
        // --- BSF / BSR: zero source preserves the destination and sets ZF ---
        kase("bsf_eax_ecx", &[0x0F, 0xBC, 0xC1, 0xC3])
            .set(abi::ECX, 0x0400_1080)
            .want(abi::EAX, 0x0000_0007)
            .flags(ZF_ONLY, 0),
        kase("bsr_eax_ecx", &[0x0F, 0xBD, 0xC1, 0xC3])
            .set(abi::ECX, 0x0400_1080)
            .want(abi::EAX, 0x0000_001A)
            .flags(ZF_ONLY, 0),
        kase("bsf_ax_cx", &[0x66, 0x0F, 0xBC, 0xC1, 0xC3])
            .set(abi::EAX, 0x1234_0000)
            .set(abi::ECX, 0x0000_1080)
            .want(abi::EAX, 0x1234_0007)
            .flags(ZF_ONLY, 0),
        kase("bsr_ax_cx", &[0x66, 0x0F, 0xBD, 0xC1, 0xC3])
            .set(abi::EAX, 0x1234_0000)
            .set(abi::ECX, 0x0000_1080)
            .want(abi::EAX, 0x1234_000C)
            .flags(ZF_ONLY, 0),
        kase("bsf_zero", &[0x0F, 0xBC, 0xC1, 0xC3])
            .set(abi::EAX, 0xCAFE_BABE)
            .set(abi::ECX, 0x0000_0000)
            .want(abi::EAX, 0xCAFE_BABE)
            .flags(ZF_ONLY, ZF_ONLY),
        kase("bsr_zero", &[0x0F, 0xBD, 0xC1, 0xC3])
            .set(abi::EAX, 0xFEED_FACE)
            .set(abi::ECX, 0x0000_0000)
            .want(abi::EAX, 0xFEED_FACE)
            .flags(ZF_ONLY, ZF_ONLY),
        // --- SETcc: register and memory destinations ---
        kase("sete_al_zf1", &[0x0F, 0x94, 0xC0, 0xC3])
            .set(abi::EAX, 0x1234_5600)
            .set(abi::FLAGS, PRESET)
            .want(abi::EAX, 0x1234_5601)
            .flags(ARITH_DF, PRESET),
        kase("sete_al_zf0", &[0x0F, 0x94, 0xC0, 0xC3])
            .set(abi::EAX, 0x1234_56FF)
            .want(abi::EAX, 0x1234_5600)
            .flags(ARITH_DF, 0),
        kase("setne_al_zf0", &[0x0F, 0x95, 0xC0, 0xC3])
            .set(abi::EAX, 0x1234_5600)
            .want(abi::EAX, 0x1234_5601)
            .flags(ARITH_DF, 0),
        kase("setl_al_sf1", &[0x0F, 0x9C, 0xC0, 0xC3])
            .set(abi::FLAGS, abi::EFLAG_SF)
            .want(abi::EAX, 0x0000_0001)
            .flags(ARITH_DF, abi::EFLAG_SF),
        kase("setl_al_sf1_of1", &[0x0F, 0x9C, 0xC0, 0xC3])
            .set(abi::EAX, 0x1234_5600)
            .set(abi::FLAGS, abi::EFLAG_SF | abi::EFLAG_OF)
            .want(abi::EAX, 0x1234_5600)
            .flags(ARITH_DF, abi::EFLAG_SF | abi::EFLAG_OF),
        kase("setge_al_sf1_of1", &[0x0F, 0x9D, 0xC0, 0xC3])
            .set(abi::FLAGS, abi::EFLAG_SF | abi::EFLAG_OF)
            .want(abi::EAX, 0x0000_0001)
            .flags(ARITH_DF, abi::EFLAG_SF | abi::EFLAG_OF),
        kase("setb_al_cf1", &[0x0F, 0x92, 0xC0, 0xC3])
            .set(abi::FLAGS, abi::EFLAG_CF)
            .want(abi::EAX, 0x0000_0001)
            .flags(ARITH_DF, abi::EFLAG_CF),
        kase("setae_al_cf0", &[0x0F, 0x93, 0xC0, 0xC3])
            .want(abi::EAX, 0x0000_0001)
            .flags(ARITH_DF, 0),
        kase("sete_mem8", &[0x0F, 0x94, 0x03, 0xC3])
            .set(abi::EBX, 0x3000)
            .set(abi::FLAGS, abi::EFLAG_ZF)
            .peek(0x3000, &[0x01])
            .flags(ARITH_DF, abi::EFLAG_ZF),
        kase("setne_mem8", &[0x0F, 0x95, 0x03, 0xC3])
            .set(abi::EBX, 0x3000)
            .peek(0x3000, &[0x01])
            .flags(ARITH_DF, 0),
        // --- JECXZ (`E3` with the default 32-bit address size): taken when ECX == 0 ---
        kase(
            "jecxz_taken_ecx0",
            &[
                0xE3, 0x07, // jcxz +7 -> 0x0009
                0xB8, 0x22, 0x00, 0x00, 0x00, // mov eax, 0x22 (not taken)
                0xEB, 0x05, // jmp +5 -> 0x000E (skip taken body)
                0xB8, 0x11, 0x00, 0x00, 0x00, // mov eax, 0x11 (taken)
                0xC3,
            ],
        )
        .want(abi::EAX, 0x0000_0011),
        kase(
            "jecxz_not_taken_ecx1",
            &[
                0xE3, 0x07, // jcxz +7 -> 0x0009
                0xB8, 0x22, 0x00, 0x00, 0x00, // mov eax, 0x22 (not taken)
                0xEB, 0x05, // jmp +5 -> 0x000E (skip taken body)
                0xB8, 0x11, 0x00, 0x00, 0x00, // mov eax, 0x11 (taken)
                0xC3,
            ],
        )
        .set(abi::ECX, 0x0000_0001)
        .want(abi::EAX, 0x0000_0022),
        kase(
            "jecxz_not_taken_ecx_10000",
            &[
                0xE3, 0x07, // jcxz +7 -> 0x0009
                0xB8, 0x22, 0x00, 0x00, 0x00, // mov eax, 0x22 (not taken)
                0xEB, 0x05, // jmp +5 -> 0x000E (skip taken body)
                0xB8, 0x11, 0x00, 0x00, 0x00, // mov eax, 0x11 (taken)
                0xC3,
            ],
        )
        .set(abi::ECX, 0x0001_0000)
        .want(abi::EAX, 0x0000_0022),
    ];
    let diff: Vec<DiffCase> = cases.iter().map(Kase::to_diff_case).collect();
    let Some(res) = run_llvm_diff_cases("core_shifts_bits", &diff, false) else {
        return;
    };
    verify(&res, cases);
}

// ============================================================================================
// Test 5: string ops (REP/REPE/REPNE), mid-REP OOB faults, CPUID, RDTSC.
// ============================================================================================

#[test]
fn diff_strings_rep_oob_cpuid_rdtsc() {
    let cases = &[
        // --- single non-REP string ops, DF = 0 and DF = 1 ---
        kase("movsb_cld", &[0xFC, 0xA4, 0xC3])
            .set(abi::ESI, 0x3000)
            .set(abi::EDI, 0x4000)
            .load(0x3000, &[0x11, 0x22, 0x33, 0x44])
            .peek(0x4000, &[0x11])
            .want(abi::ESI, 0x3001)
            .want(abi::EDI, 0x4001),
        kase("movsb_std", &[0xFD, 0xA4, 0xC3])
            .set(abi::ESI, 0x3000)
            .set(abi::EDI, 0x4000)
            .load(0x3000, &[0x11, 0x22, 0x33, 0x44])
            .peek(0x4000, &[0x11])
            .want(abi::ESI, 0x2FFF)
            .want(abi::EDI, 0x3FFF),
        kase("movsw_cld", &[0xFC, 0x66, 0xA5, 0xC3])
            .set(abi::ESI, 0x3000)
            .set(abi::EDI, 0x4000)
            .load(0x3000, &[0x11, 0x22, 0x33, 0x44])
            .peek(0x4000, &[0x11, 0x22])
            .want(abi::ESI, 0x3002)
            .want(abi::EDI, 0x4002),
        kase("movsw_std", &[0xFD, 0x66, 0xA5, 0xC3])
            .set(abi::ESI, 0x3000)
            .set(abi::EDI, 0x4000)
            .load(0x3000, &[0x11, 0x22, 0x33, 0x44])
            .peek(0x4000, &[0x11, 0x22])
            .want(abi::ESI, 0x2FFE)
            .want(abi::EDI, 0x3FFE),
        kase("movsd_cld", &[0xFC, 0xA5, 0xC3])
            .set(abi::ESI, 0x3000)
            .set(abi::EDI, 0x4000)
            .load(0x3000, &[0x11, 0x22, 0x33, 0x44])
            .peek(0x4000, &[0x11, 0x22, 0x33, 0x44])
            .want(abi::ESI, 0x3004)
            .want(abi::EDI, 0x4004),
        kase("movsd_std", &[0xFD, 0xA5, 0xC3])
            .set(abi::ESI, 0x3000)
            .set(abi::EDI, 0x4000)
            .load(0x3000, &[0x11, 0x22, 0x33, 0x44])
            .peek(0x4000, &[0x11, 0x22, 0x33, 0x44])
            .want(abi::ESI, 0x2FFC)
            .want(abi::EDI, 0x3FFC),
        kase("stosb_cld", &[0xFC, 0xAA, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDI, 0x4000)
            .peek(0x4000, &[0x78])
            .want(abi::EDI, 0x4001),
        kase("stosb_std", &[0xFD, 0xAA, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDI, 0x4000)
            .peek(0x4000, &[0x78])
            .want(abi::EDI, 0x3FFF),
        kase("stosw_std", &[0xFD, 0x66, 0xAB, 0xC3])
            .set(abi::EAX, 0x1234_5678)
            .set(abi::EDI, 0x4000)
            .peek(0x4000, &[0x78, 0x56])
            .want(abi::EDI, 0x3FFE),
        kase("stosd_cld", &[0xFC, 0xAB, 0xC3])
            .set(abi::EAX, 0xCAFE_BABE)
            .set(abi::EDI, 0x4000)
            .peek(0x4000, &[0xBE, 0xBA, 0xFE, 0xCA])
            .want(abi::EDI, 0x4004),
        kase("lodsb_cld", &[0xFC, 0xAC, 0xC3])
            .set(abi::EAX, 0x1234_5600)
            .set(abi::ESI, 0x3000)
            .load(0x3000, &[0x7E])
            .want(abi::EAX, 0x1234_567E)
            .want(abi::ESI, 0x3001),
        kase("lodsb_std", &[0xFD, 0xAC, 0xC3])
            .set(abi::EAX, 0x1234_5600)
            .set(abi::ESI, 0x3000)
            .load(0x3000, &[0x7E])
            .want(abi::EAX, 0x1234_567E)
            .want(abi::ESI, 0x2FFF),
        kase("lodsw_cld", &[0xFC, 0x66, 0xAD, 0xC3])
            .set(abi::EAX, 0xAAAA_5678)
            .set(abi::ESI, 0x3000)
            .load(0x3000, &[0x34, 0x12])
            .want(abi::EAX, 0xAAAA_1234)
            .want(abi::ESI, 0x3002),
        kase("lodsd_std", &[0xFD, 0xAD, 0xC3])
            .set(abi::ESI, 0x3000)
            .load(0x3000, &[0xEF, 0xBE, 0xAD, 0xDE])
            .want(abi::EAX, 0xDEAD_BEEF)
            .want(abi::ESI, 0x2FFC),
        // --- REP with ECX == 0: no memory/pointer/flag changes at all ---
        kase("rep_movsb_ecx0", &[0xF3, 0xA4, 0xC3])
            .set(abi::ECX, 0x0000_0000)
            .set(abi::ESI, 0x3000)
            .set(abi::EDI, 0x4000)
            .set(abi::FLAGS, PRESET)
            .load(0x3000, &[0xAA])
            .peek(0x4000, &[0x00])
            .want(abi::ESI, 0x3000)
            .want(abi::EDI, 0x4000)
            .want(abi::ECX, 0x0000_0000)
            .flags(ARITH_DF, PRESET),
        kase("rep_stosb_ecx0", &[0xF3, 0xAA, 0xC3])
            .set(abi::ECX, 0x0000_0000)
            .set(abi::EAX, 0x0000_00AB)
            .set(abi::EDI, 0x4000)
            .set(abi::FLAGS, PRESET)
            .peek(0x4000, &[0x00])
            .want(abi::EDI, 0x4000)
            .want(abi::ECX, 0x0000_0000)
            .flags(ARITH_DF, PRESET),
        kase("rep_lodsb_ecx0", &[0xF3, 0xAC, 0xC3])
            .set(abi::ECX, 0x0000_0000)
            .set(abi::EAX, 0x1122_3344)
            .set(abi::ESI, 0x3000)
            .set(abi::FLAGS, PRESET)
            .load(0x3000, &[0xAA])
            .want(abi::EAX, 0x1122_3344)
            .want(abi::ESI, 0x3000)
            .want(abi::ECX, 0x0000_0000)
            .flags(ARITH_DF, PRESET),
        kase("repe_scasb_ecx0", &[0xF3, 0xAE, 0xC3])
            .set(abi::ECX, 0x0000_0000)
            .set(abi::EAX, 0x0000_00AA)
            .set(abi::EDI, 0x3000)
            .set(abi::FLAGS, PRESET)
            .want(abi::EDI, 0x3000)
            .want(abi::ECX, 0x0000_0000)
            .flags(ARITH_DF, PRESET),
        kase("repne_cmpsb_ecx0", &[0xF2, 0xA6, 0xC3])
            .set(abi::ECX, 0x0000_0000)
            .set(abi::ESI, 0x3000)
            .set(abi::EDI, 0x4000)
            .set(abi::FLAGS, PRESET)
            .want(abi::ESI, 0x3000)
            .want(abi::EDI, 0x4000)
            .want(abi::ECX, 0x0000_0000)
            .flags(ARITH_DF, PRESET),
        // --- bulk REP with DF = 0 / DF = 1 ---
        kase("rep_movsd_cld", &[0xFC, 0xF3, 0xA5, 0xC3])
            .set(abi::ECX, 0x0000_0003)
            .set(abi::ESI, 0x3000)
            .set(abi::EDI, 0x4000)
            .load(
                0x3000,
                &[
                    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C,
                ],
            )
            .peek(
                0x4000,
                &[
                    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C,
                ],
            )
            .want(abi::ESI, 0x300C)
            .want(abi::EDI, 0x400C)
            .want(abi::ECX, 0x0000_0000),
        kase("rep_stosd_std", &[0xFD, 0xF3, 0xAB, 0xC3])
            .set(abi::ECX, 0x0000_0003)
            .set(abi::EAX, 0xCAFE_BABE)
            .set(abi::EDI, 0x4000)
            .peek(
                0x3FF8,
                &[
                    0xBE, 0xBA, 0xFE, 0xCA, 0xBE, 0xBA, 0xFE, 0xCA, 0xBE, 0xBA, 0xFE, 0xCA,
                ],
            )
            .want(abi::EDI, 0x3FF4)
            .want(abi::ECX, 0x0000_0000),
        kase("rep_lodsd_std", &[0xFD, 0xF3, 0xAD, 0xC3])
            .set(abi::ECX, 0x0000_0003)
            .set(abi::ESI, 0x3008)
            .load(
                0x3000,
                &[
                    0xEF, 0xBE, 0xAD, 0xDE, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
                ],
            )
            .want(abi::EAX, 0xDEAD_BEEF)
            .want(abi::ESI, 0x2FFC)
            .want(abi::ECX, 0x0000_0000),
        // --- REPE / REPNE early exits ---
        kase("repe_scasb_early_exit", &[0xF3, 0xAE, 0xC3])
            .set(abi::ECX, 0x0000_0005)
            .set(abi::EAX, 0x0000_00AA)
            .set(abi::EDI, 0x3000)
            .load(0x3000, &[0xAA, 0xAA, 0xBB, 0xAA, 0xAA])
            .want(abi::EDI, 0x3003)
            .want(abi::ECX, 0x0000_0002)
            .flags(ZF_ONLY, 0),
        kase("repne_cmpsb_early_exit", &[0xF2, 0xA6, 0xC3])
            .set(abi::ECX, 0x0000_0005)
            .set(abi::ESI, 0x3000)
            .set(abi::EDI, 0x4000)
            .load(0x3000, &[0x11, 0x33, 0x55])
            .load(0x4000, &[0x22, 0x33, 0x55])
            .want(abi::ESI, 0x3002)
            .want(abi::EDI, 0x4002)
            .want(abi::ECX, 0x0000_0003)
            .flags(ZF_ONLY, ZF_ONLY),
        // --- mid-REP out-of-bounds fault (checked_memory = true, 64 KiB guest RAM) ---
        kase("rep_movsd_mid_oob", &[0xFC, 0xF3, 0xA5, 0xC3])
            .set(abi::ECX, 0x0000_0003)
            .set(abi::ESI, 0x0000_FFFC)
            .set(abi::EDI, 0x0000_4200)
            .load(0xFFFC, &[0xDE, 0xAD, 0xBE, 0xEF])
            .peek(0x4200, &[0xDE, 0xAD, 0xBE, 0xEF])
            .want(abi::ESI, 0x0001_0000)
            .want(abi::EDI, 0x0000_4204)
            .want(abi::ECX, 0x0000_0002)
            .traps(abi::TRAP_MEM_OOB),
        // --- boundary sanity: a 1-byte read at 0xFFFF is still in range ---
        kase("movsb_boundary_ok", &[0xFC, 0xA4, 0xC3])
            .set(abi::ESI, 0x0000_FFFF)
            .set(abi::EDI, 0x0000_4000)
            .load(0xFFFF, &[0x5A])
            .peek(0x4000, &[0x5A])
            .want(abi::ESI, 0x0001_0000)
            .want(abi::EDI, 0x0000_4001),
        // --- CPUID (mock helper): leaves 0, 1 and an unsupported leaf ---
        kase("cpuid_leaf0", &[0xB8, 0x00, 0x00, 0x00, 0x00, 0x0F, 0xA2, 0xC3])
            .want(abi::EAX, 0x0000_0001)
            .want(abi::EBX, 0x6874_7541)
            .want(abi::ECX, 0x444D_4163)
            .want(abi::EDX, 0x6974_6E65),
        kase("cpuid_leaf1", &[0xB8, 0x01, 0x00, 0x00, 0x00, 0x0F, 0xA2, 0xC3])
            .want(abi::EAX, 0x0000_0633)
            .want(abi::EBX, 0x0000_0000)
            .want(abi::ECX, 0x0000_0000)
            .want(abi::EDX, 0x0000_0011),
        kase("cpuid_leaf99", &[0xB8, 0x63, 0x00, 0x00, 0x00, 0x0F, 0xA2, 0xC3])
            .set(abi::EBX, 0xDEAD_BEEF)
            .set(abi::ECX, 0xCAFE_F00D)
            .set(abi::EDX, 0x1234_5678)
            .want(abi::EAX, 0x0000_0000)
            .want(abi::EBX, 0x0000_0000)
            .want(abi::ECX, 0x0000_0000)
            .want(abi::EDX, 0x0000_0000),
        // --- RDTSC (mock helper) ---
        kase("rdtsc_mock", &[0x0F, 0x31, 0xC3])
            .set(abi::EBX, 0xDEAD_BEEF)
            .set(abi::ECX, 0xCAFE_F00D)
            .want(abi::EAX, 0x1234_5678)
            .want(abi::EDX, 0x9ABC_DEF0),
    ];
    let diff: Vec<DiffCase> = cases.iter().map(Kase::to_diff_case).collect();
    let Some(res) = run_llvm_diff_cases("core_strings_cpuid", &diff, true) else {
        return;
    };
    verify(&res, cases);
}
