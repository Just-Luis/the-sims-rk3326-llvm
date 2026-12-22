//! FNV-1a verified Bucket #1 selective hooks (`docs/POST_M4_HOOK_CATALOG.md`, `M6`).
//!
//! Strictly excludes Bucket #2 scalar/SPR2 hooks (`ADR-002`). Every hook is fingerprinted
//! against real `Sims.exe` bytes and gated behind `cpu->hook_mask` so `--hooks off` vs
//! `--hooks all` bit-exact A/B parity always works.

use crate::guestmem::GuestMem;
use crate::llvm_backend::abi;

/// Whole-function hook checked at function entry (when `resume_id == 0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WholeHook {
    pub bit: u32,
    pub helper: &'static str,
}

/// Mid-function hook checked right before lowering the instruction at `hook_va`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidHook {
    pub hook_va: u32,
    pub bit: u32,
    pub helper: &'static str,
    pub target: u32,
    pub writes_flags: bool,
}

/// Complete hook plan for a recognized `Sims.exe` function.
#[derive(Clone, Copy, Debug)]
pub struct HookPlan {
    pub bit_mask: u32,
    pub whole_func: Option<WholeHook>,
    pub mid_hooks: &'static [MidHook],
}

impl HookPlan {
    pub fn mid_at(&self, va: u32) -> Option<&'static MidHook> {
        self.mid_hooks.iter().find(|m| m.hook_va == va)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bucket1Kernel {
    // Bucket 1A — Architectural Host Bridges
    Mp3DecodeFrame,
    HouseViewerSmoothPan,
    Pass0DrawSkip,
    CacheGcSweep,
    // Bucket 1B — Algorithmic & Single-Instruction Hardware Rewrites
    VisMask004abb9e,
    BitScanCtz,
    Aulldvrm,
    CrtStrlen,
    StringHash,
    IsoSortCmp,
    IsoSortPart,
    IsoSortIns,
    Ftol,
    // Bucket 1C — ARM64 NEON SIMD Pixel, Mask, Audio & Geometry Kernels
    Compositor499b54,
    Compositor49911a,
    Compositor498830,
    AlphaMaskBlit,
    Rle8Blit,
    IsoZMaskPalSpan,
    IsoZMaskLitLe1,
    IsoZMaskLitLt,
    IsoZMaskAlpha,
    IsoZMaskLt,
    Mp3Deinterleave,
    Mp3Reinterleave,
    EaXaDecodeMono,
    Aabb8CornerProject,
}

fn recognize_fnv1a(image: &GuestMem, base: u32, address: u32) -> Option<Bucket1Kernel> {
    let (length, fingerprint, kernel) = match address {
        // Bucket 1A
        0x0062_f56b => (970, 0x01d4_6282_129c_3e24u64, Bucket1Kernel::Mp3DecodeFrame),
        0x004a_8b45 => (2336, 0x3260_22d2_9d03_d24du64, Bucket1Kernel::HouseViewerSmoothPan),
        0x004a_d0c7 => (1492, 0x68c3_f5e8_edda_d9aeu64, Bucket1Kernel::Pass0DrawSkip),
        0x005a_042b => (83, 0xacc0_3501_ef45_1223u64, Bucket1Kernel::CacheGcSweep),
        // Bucket 1B
        0x004a_bb9e => (1769, 0x86fb_4497_9ae8_5f67u64, Bucket1Kernel::VisMask004abb9e),
        0x0043_5221 => (35, 0xb453_894c_a719_7cf7u64, Bucket1Kernel::BitScanCtz),
        0x0060_c6e4 => (223, 0x212d_3e1b_e7d8_ac8cu64, Bucket1Kernel::Aulldvrm),
        0x0063_47d0 => (123, 0x6125_975d_9efb_eab7u64, Bucket1Kernel::CrtStrlen),
        0x005b_8dba => (57, 0x4a45_7b25_4a26_e704u64, Bucket1Kernel::StringHash),
        0x0044_04c9 => (195, 0x0ceb_c277_2561_77b0u64, Bucket1Kernel::IsoSortCmp),
        0x0044_a347 => (165, 0x0417_eb63_5af1_7899u64, Bucket1Kernel::IsoSortPart),
        0x0044_a7a2 => (119, 0x86bf_1bb7_7712_c9e4u64, Bucket1Kernel::IsoSortIns),
        0x0063_604c => (39, 0xab94_bdad_58fb_995au64, Bucket1Kernel::Ftol),
        // Bucket 1C
        0x0049_9b54 => (1137, 0x5f0a_95f0_fb3c_f705u64, Bucket1Kernel::Compositor499b54),
        0x0049_911a => (525, 0xfa60_34a0_0e3d_c52eu64, Bucket1Kernel::Compositor49911a),
        0x0049_8830 => (1147, 0xe576_7f46_00a5_2773u64, Bucket1Kernel::Compositor498830),
        0x004b_a37c => (560, 0x7ed6_b979_c648_4f9fu64, Bucket1Kernel::AlphaMaskBlit),
        0x0060_6395 => (1409, 0x1c99_6989_41b5_0ffbu64, Bucket1Kernel::Rle8Blit),
        0x0049_f41c => (394, 0x39c0_359c_4a60_9416u64, Bucket1Kernel::IsoZMaskPalSpan),
        0x004b_7808 => (477, 0x0010_cb81_2346_9726u64, Bucket1Kernel::IsoZMaskLitLe1),
        0x004b_79e5 => (476, 0x0073_c3e1_b36a_ad88u64, Bucket1Kernel::IsoZMaskLitLt),
        0x0049_a58d => (432, 0x19bb_b95e_84f0_ad87u64, Bucket1Kernel::IsoZMaskAlpha),
        0x004c_4c5e => (367, 0x2d45_71c5_5ba9_bcc4u64, Bucket1Kernel::IsoZMaskLt),
        0x005f_7b85 => (463, 0x66e4_2817_3f3c_e06fu64, Bucket1Kernel::Mp3Deinterleave),
        0x005f_8eaa => (541, 0x0344_7870_755b_b2e5u64, Bucket1Kernel::Mp3Reinterleave),
        0x005f_bf2e => (229, 0xfdf9_35ee_8a10_282eu64, Bucket1Kernel::EaXaDecodeMono),
        0x0059_a1ce => (608, 0xb81e_a063_f8bd_511au64, Bucket1Kernel::Aabb8CornerProject),
        _ => return None,
    };
    let offset = address.checked_sub(base)? as usize;
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for i in 0..length {
        hash = (hash ^ u64::from(image.get(offset + i)?)).wrapping_mul(0x0100_0000_01b3);
    }
    (hash == fingerprint).then_some(kernel)
}

fn matches_ftol_signature(image: &GuestMem, base: u32, entry_va: u32) -> bool {
    let Some(offset) = entry_va.checked_sub(base).map(|v| v as usize) else {
        return false;
    };
    let prefix = [0x55u8, 0x8b, 0xec, 0x83, 0xc4, 0xf4, 0x9b, 0xd9];
    prefix
        .iter()
        .enumerate()
        .all(|(i, expected)| image.get(offset + i) == Some(*expected))
}

const COMP_499B54_MID: &[MidHook] = &[MidHook {
    hook_va: 0x0049_9c44,
    bit: abi::SIMS_HOOK_COMPOSITOR_565,
    helper: "rt_hook_compositor_00499c44",
    target: 0x0049_9cd9,
    writes_flags: true,
}];

const COMP_498830_MID: &[MidHook] = &[
    MidHook {
        hook_va: 0x0049_892f,
        bit: abi::SIMS_HOOK_COMPOSITOR_565,
        helper: "rt_hook_compositor_0049892f",
        target: 0x0049_89c4,
        writes_flags: true,
    },
    MidHook {
        hook_va: 0x0049_89ff,
        bit: abi::SIMS_HOOK_COMPOSITOR_565,
        helper: "rt_hook_compositor_004989ff",
        target: 0x0049_8aa3,
        writes_flags: true,
    },
];

const ALPHA_BLIT_MID: &[MidHook] = &[MidHook {
    hook_va: 0x004b_a492,
    bit: abi::SIMS_HOOK_COMPOSITOR_565,
    helper: "rt_hook_alpha_blit_004ba492",
    target: 0x004b_a589,
    writes_flags: false,
}];

const RLE8_MID: &[MidHook] = &[
    MidHook {
        hook_va: 0x0060_64b8,
        bit: abi::SIMS_HOOK_2D_BLIT,
        helper: "rt_hook_rle8_00606395",
        target: 0x0060_68ff,
        writes_flags: false,
    },
    MidHook {
        hook_va: 0x0060_64c2,
        bit: abi::SIMS_HOOK_2D_BLIT,
        helper: "rt_hook_rle8_00606395",
        target: 0x0060_68ff,
        writes_flags: false,
    },
    MidHook {
        hook_va: 0x0060_6649,
        bit: abi::SIMS_HOOK_2D_BLIT,
        helper: "rt_hook_rle8_00606395",
        target: 0x0060_68ff,
        writes_flags: false,
    },
];

const SMOOTH_PAN_MID: &[MidHook] = &[MidHook {
    hook_va: 0x004a_8d7c,
    bit: abi::SIMS_HOOK_PAN,
    helper: "rt_hook_smooth_pan_004a8d7c",
    target: 0x004a_8d72,
    writes_flags: false,
}];

const PASS0_SKIP_MID: &[MidHook] = &[MidHook {
    hook_va: 0x004a_d3ba,
    bit: abi::SIMS_HOOK_PAN,
    helper: "rt_hook_pass0_skip_004ad3ba",
    target: 0x004a_d59c,
    writes_flags: false,
}];

const CACHE_GC_MID: &[MidHook] = &[MidHook {
    hook_va: 0x005a_0457,
    bit: abi::SIMS_HOOK_CONTAINERS,
    helper: "rt_hook_cache_gc_005a0457",
    target: 0x005a_0479,
    writes_flags: false,
}];

const VIS_MASK_MID: &[MidHook] = &[MidHook {
    hook_va: 0x004a_c1c2,
    bit: abi::SIMS_HOOK_CONTAINERS,
    helper: "rt_hook_vis_mask_004ac1c2",
    target: 0x004a_c254,
    writes_flags: false,
}];

const ISO_ZMASK_PAL_MID: &[MidHook] = &[MidHook {
    hook_va: 0x0049_f502,
    bit: abi::SIMS_HOOK_ISO_RENDER,
    helper: "rt_hook_iso_zmask_pal_0049f502",
    target: 0x0049_f538,
    writes_flags: false,
}];

const ISO_ZMASK_LIT_LE1_MID: &[MidHook] = &[MidHook {
    hook_va: 0x004b_78f7,
    bit: abi::SIMS_HOOK_ISO_RENDER,
    helper: "rt_hook_iso_zmask_lit_le1_004b78f7",
    target: 0x004b_7973,
    writes_flags: false,
}];

const ISO_ZMASK_LIT_LT_MID: &[MidHook] = &[MidHook {
    hook_va: 0x004b_7ad4,
    bit: abi::SIMS_HOOK_ISO_RENDER,
    helper: "rt_hook_iso_zmask_lit_lt_004b7ad4",
    target: 0x004b_7b4f,
    writes_flags: false,
}];

const ISO_ZMASK_ALPHA_MID: &[MidHook] = &[MidHook {
    hook_va: 0x0049_a658,
    bit: abi::SIMS_HOOK_ISO_RENDER,
    helper: "rt_hook_iso_zmask_alpha_0049a658",
    target: 0x0049_a6d1,
    writes_flags: false,
}];

const ISO_ZMASK_LT_MID: &[MidHook] = &[MidHook {
    hook_va: 0x004c_4d2f,
    bit: abi::SIMS_HOOK_ISO_RENDER,
    helper: "rt_hook_iso_zmask_lt_004c4d2f",
    target: 0x004c_4d65,
    writes_flags: false,
}];

const MP3_DEINT_MID: &[MidHook] = &[MidHook {
    hook_va: 0x005f_7cc6,
    bit: abi::SIMS_HOOK_AUDIO,
    helper: "rt_hook_mp3_deint_005f7cc6",
    target: 0x005f_7d20,
    writes_flags: false,
}];

const MP3_REINT_MID: &[MidHook] = &[MidHook {
    hook_va: 0x005f_8ff7,
    bit: abi::SIMS_HOOK_AUDIO,
    helper: "rt_hook_mp3_reint_005f8ff7",
    target: 0x005f_904e,
    writes_flags: false,
}];

const EAXA_DECODE_MID: &[MidHook] = &[MidHook {
    hook_va: 0x005f_bf78,
    bit: abi::SIMS_HOOK_AUDIO,
    helper: "rt_hook_eaxa_decode_005fbf78",
    target: 0x005f_bf8e,
    writes_flags: false,
}];

const AABB8_MID: &[MidHook] = &[MidHook {
    hook_va: 0x0059_a2f5,
    bit: abi::SIMS_HOOK_ISO_RENDER,
    helper: "rt_hook_aabb8_0059a2f5",
    target: 0x0059_a3a4,
    writes_flags: false,
}];

const fn whole(bit: u32, helper: &'static str) -> HookPlan {
    HookPlan {
        bit_mask: bit,
        whole_func: Some(WholeHook { bit, helper }),
        mid_hooks: &[],
    }
}

const fn mid(mid_hooks: &'static [MidHook]) -> HookPlan {
    HookPlan {
        bit_mask: mid_hooks[0].bit,
        whole_func: None,
        mid_hooks,
    }
}

/// Detect FNV-1a-verified Bucket #1 hooks for `entry_va`.
pub fn detect_hook_plan(image: &GuestMem, base: u32, entry_va: u32) -> Option<HookPlan> {
    if let Some(kernel) = recognize_fnv1a(image, base, entry_va) {
        return Some(match kernel {
            // Bucket 1A
            Bucket1Kernel::Mp3DecodeFrame => {
                whole(abi::SIMS_HOOK_AUDIO, "rt_hook_mp3_decode_0062f56b")
            }
            Bucket1Kernel::HouseViewerSmoothPan => mid(SMOOTH_PAN_MID),
            Bucket1Kernel::Pass0DrawSkip => mid(PASS0_SKIP_MID),
            Bucket1Kernel::CacheGcSweep => mid(CACHE_GC_MID),
            // Bucket 1B
            Bucket1Kernel::VisMask004abb9e => mid(VIS_MASK_MID),
            Bucket1Kernel::BitScanCtz => {
                whole(abi::SIMS_HOOK_CONTAINERS, "rt_hook_ctz_00435221")
            }
            Bucket1Kernel::Aulldvrm => {
                whole(abi::SIMS_HOOK_CONTAINERS, "rt_hook_aulldvrm_0060c6e4")
            }
            Bucket1Kernel::CrtStrlen => {
                whole(abi::SIMS_HOOK_CONTAINERS, "rt_hook_strlen_006347d0")
            }
            Bucket1Kernel::StringHash => {
                whole(abi::SIMS_HOOK_STRING_HASH, "rt_hook_string_hash_005b8dba")
            }
            Bucket1Kernel::IsoSortCmp => {
                whole(abi::SIMS_HOOK_CONTAINERS, "rt_hook_iso_sort_cmp_004404c9")
            }
            Bucket1Kernel::IsoSortPart => {
                whole(abi::SIMS_HOOK_CONTAINERS, "rt_hook_iso_sort_part_0044a347")
            }
            Bucket1Kernel::IsoSortIns => {
                whole(abi::SIMS_HOOK_CONTAINERS, "rt_hook_iso_sort_ins_0044a7a2")
            }
            Bucket1Kernel::Ftol => {
                whole(abi::SIMS_HOOK_STATIC_FTOL, "rt_hook_ftol_0063604c")
            }
            // Bucket 1C
            Bucket1Kernel::Compositor499b54 => HookPlan {
                bit_mask: abi::SIMS_HOOK_COMPOSITOR_565,
                whole_func: Some(WholeHook {
                    bit: abi::SIMS_HOOK_COMPOSITOR_565,
                    helper: "rt_hook_compositor_00499b54",
                }),
                mid_hooks: COMP_499B54_MID,
            },
            Bucket1Kernel::Compositor49911a => {
                whole(abi::SIMS_HOOK_COMPOSITOR_565, "rt_hook_compositor_0049911a")
            }
            Bucket1Kernel::Compositor498830 => HookPlan {
                bit_mask: abi::SIMS_HOOK_COMPOSITOR_565,
                whole_func: Some(WholeHook {
                    bit: abi::SIMS_HOOK_COMPOSITOR_565,
                    helper: "rt_hook_compositor_00498830",
                }),
                mid_hooks: COMP_498830_MID,
            },
            Bucket1Kernel::AlphaMaskBlit => mid(ALPHA_BLIT_MID),
            Bucket1Kernel::Rle8Blit => mid(RLE8_MID),
            Bucket1Kernel::IsoZMaskPalSpan => mid(ISO_ZMASK_PAL_MID),
            Bucket1Kernel::IsoZMaskLitLe1 => mid(ISO_ZMASK_LIT_LE1_MID),
            Bucket1Kernel::IsoZMaskLitLt => mid(ISO_ZMASK_LIT_LT_MID),
            Bucket1Kernel::IsoZMaskAlpha => mid(ISO_ZMASK_ALPHA_MID),
            Bucket1Kernel::IsoZMaskLt => mid(ISO_ZMASK_LT_MID),
            Bucket1Kernel::Mp3Deinterleave => mid(MP3_DEINT_MID),
            Bucket1Kernel::Mp3Reinterleave => mid(MP3_REINT_MID),
            Bucket1Kernel::EaXaDecodeMono => mid(EAXA_DECODE_MID),
            Bucket1Kernel::Aabb8CornerProject => mid(AABB8_MID),
        });
    }
    if entry_va == 0x0063_604c && matches_ftol_signature(image, base, entry_va) {
        return Some(whole(abi::SIMS_HOOK_STATIC_FTOL, "rt_hook_ftol_0063604c"));
    }
    None
}
