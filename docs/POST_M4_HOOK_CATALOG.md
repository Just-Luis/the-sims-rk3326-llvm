# Post-`M4` Selective Hook Catalog (`docs/POST_M4_HOOK_CATALOG.md`)

> Reference inventory of previously verified `Sims.exe` C+NEON hooks from the legacy C-backend reference (`the-sims-rk3326-port/crates/compiler/src/c_backend/`).
>
> **Integration Rule (`ADR-002`):** Do **NOT** port pixel/sprite hooks during `M0`–`M4`. Complete the pure register-pinned LLVM IR + ThinLTO + PGO build (`M4`) first so we measure the true global compiler baseline. After `M4`, inspect the profile and **cherry-pick only Bucket #1 entries** that still matter — never re-enter a per-function micro-hook treadmill.

---

## 1. Bucket #1 — High-Value Hooks Worth Reusing (Wins LLVM Cannot Synthesize)

Even optimal ARM64 machine code from LLVM IR + ThinLTO + PGO cannot change an algorithm from O(4096) bit-shifts to 64× `uint64_t` XORs, auto-vectorize complex sprite state machines into 16-px NEON skips, or replace 1998 software MP3 decoding with `symphonia`.

All entries below are already FNV-1a fingerprinted and bit-exact A/B verified in read-only `the-sims-rk3326-port/crates/compiler/src/c_backend/{hooks.rs, diff_tests_wave3.rs}` and compile with `0` LSE at `-O3 -Werror`.

### 1A. Architectural Host & Zero-FFI System Bridges (Safe to Wire Early in `M2`–`M3`)
These are host/ABI bridges rather than micro-hooks and connect directly to `crates/native-host`:

| `Sims.exe` VA | Kind | Legacy Helper Symbol | Legacy Source | Purpose & Preserved Invariants |
| :--- | :---: | :--- | :--- | :--- |
| `0x0062f56b` | Whole | `rt_hook_mp3_decode_0062f56b` (`HELPER_MP3_DECODE = 100`) | `kernels_audio.c` | Offloads guest `LBMPEG` MP3 decoding to native Rust `symphonia` (`0.02–0.09 ms/frame`). **Invariant:** preserve `[this+0x4a58] > 0` `skip_samples` decoder reset (`audio_mp3.rs`). |
| `0x004a8d7c` | Mid | `rt_hook_smooth_pan_004a8d7c` (`helper_id = 101`) | `kernels_containers.c` | Feeds handheld Right Stick analog SmoothPan deltas directly into `HouseViewer` camera. |
| `0x004ad3ba`, `0x005a0457` | Mid | `rt_hook_pass0_skip_004ad3ba`, `rt_hook_cache_gc_005a0457` (`helper_id = 102`) | `kernels_containers.c` | Dynamic Pan-LOD: skips shadow pass & defers cache GC only while actively panning (`smooth_pan.rs`). |
| 16 Win32 IAT slots | IAT Shim | Inline `9× Rect*`, `5× Interlocked*`, `2× CriticalSection` | `runtime_c.rs` | Eliminates millions of host FFI crossings (`0` LSE, `CS_MIRROR_MAGIC = 0x4353_4D31` mirror coherence). |

### 1B. Algorithmic & Single-Instruction Hardware Rewrites (Cherry-Pick Post-`M4`)
| `Sims.exe` VA | Kind | Legacy Helper Symbol | Legacy Source | Why LLVM Alone Cannot Match It |
| :--- | :---: | :--- | :--- | :--- |
| `0x004abb9e` (`0x004ac1c2`) | Mid | `rt_hook_vis_mask_004ac1c2` | `kernels_containers.c` | `Sims.exe` loops 64×64 bits calling `_allshl` one bit at a time (`7.49%` of Build #4 warm-boot); hook does 64× `uint64_t` XOR + single-word bitmask test. |
| `0x00435221` | Whole | `rt_hook_ctz_00435221` | `kernels_containers.c` | Replaces scalar `test cl, 1; sar` bit-scan loop with 1 ARM64 `rbit + clz` (`__builtin_ctz`). |
| `0x0060c6e4` | Whole | `rt_hook_aulldvrm_0060c6e4` | `kernels_containers.c` | Replaces 64-iteration bit-by-bit software 64-bit unsigned division (`__aulldvrm`) with 1 ARM64 `udiv`. |
| `0x006347d0` | Whole | `rt_hook_strlen_006347d0` | `kernels_containers.c` | Replaces byte-by-byte MSVC CRT `strlen` loop with glibc ARM64 NEON `strlen`. |
| `0x005b8dba` | Whole | `rt_hook_string_hash_005b8dba` | `runtime_c.rs` | Hot FNV/resource string hash loop used across boot & asset lookups. |
| `0x004404c9`, `0x0044a347`, `0x0044a7a2` | Whole | `rt_hook_iso_sort_{cmp,part,ins}_*` | `kernels_containers.c` | Removes per-comparison `fs:[0]` MSVC SEH frame setup inside isometric `std::sort` (exact fallback when comparator `!= 0x004404c9`). |
| `0x0063604c` | Whole | `rt_hook_ftol_0063604c` | `runtime_c.rs` | Single ARM64 `fcvtzs` instead of x87 control-word save/round/restore (`_ftol`). |

### 1C. ARM64 NEON SIMD Pixel, Mask, Audio & Geometry Kernels (Cherry-Pick Post-`M4`)
| `Sims.exe` VA | Kind | Legacy Helper Symbol | Legacy Source | Why LLVM Alone Cannot Match It |
| :--- | :---: | :--- | :--- | :--- |
| `0x00499b54` & `0x0049911a` | Whole | `rt_hook_compositor_00499b54`, `rt_hook_compositor_0049911a` | `kernels_2d.c` | Primary RGB565 alpha compositors (~50% of Guest C pre-T7.3): 8-px SWAR transparent/opaque fast skips + L1 LUT blend. |
| `0x00498830` & `0x004ba37c` (`0x004ba492`) | Whole / Mid | `rt_hook_compositor_00498830`, `rt_hook_alpha_blit_004ba492` | `kernels_2d.c` | 16-px ARM64 NEON transparent-skip / opaque-copy + inlined `0x49a775`/`0x49a996` RGB565 blend LUT. |
| `0x00606395` (`0x006064b8`/`c2`/`649`) | Mid | `rt_hook_rle8_00606395` | `kernels_2d.c` | Eliminates ~98% of Neighborhood RLE8 background decode CPU. |
| `0x0049f41c` (`0x0049f502`), `0x004b7808` (`0x004b78f7`), `0x004b79e5` (`0x004b7ad4`), `0x0049a58d` (`0x0049a658`), `0x004c4c5e` (`0x004c4d2f`) | Mid (5) | `rt_hook_iso_zmask_pal_0049f502`, `rt_hook_iso_zmask_lit_le1_004b78f7`, `rt_hook_iso_zmask_lit_lt_004b7ad4`, `rt_hook_iso_zmask_alpha_0049a658`, `rt_hook_iso_zmask_lt_004c4d2f` | `kernels_iso_spans.c` | ARM64 NEON `vminvq_u8 == 0xff` 16-px empty-mask fast skip + inlined lighting (`0x438f12`) / alpha (`0x49a775`) LUTs. |
| `0x005f7cc6`, `0x005f8ff7`, `0x005fbf78` | Mid (3) | `rt_hook_mp3_deint_005f7cc6`, `rt_hook_mp3_reint_005f8ff7`, `rt_hook_eaxa_decode_005fbf78` | `kernels_audio.c` | ARM64 NEON stereo deinterleave/reinterleave + exact EA XA ADPCM decoder (`#pragma STDC FP_CONTRACT OFF` required for bit-exact parity). |
| `0x0059a2f5` | Mid | `rt_hook_aabb8_0059a2f5` | `kernels_iso_geom.c` | ARM64 NEON `vld3q_f32` vectorized 3D vertex AABB min/max. |

---

## 2. Bucket #2 — Obsolete / Not Recommended Hooks (Let LLVM IR + ThinLTO + PGO Handle Them)

The hooks below were only written in the legacy C-backend because `99.7%` of `Sims.exe` compiled at `-Oz` with `cpu->regs[]` memory spills and no cross-shard inlining. **Do NOT port these** unless a post-`M4` profile unexpectedly proves one is still a top bottleneck:

| Category | Legacy VAs & Helpers | Why Not Recommended in `the-sims-rk3326-llvm` |
| :--- | :--- | :--- |
| **Small scalar helpers & getters** | `0x0049a73d` (`IsoRowZ`), `0x00425769` (`ObjFind`), `0x00438f12` (`LitRgb`), `0x005ca4e5` (`Rgb24Pack`), `0x00434ffd`/`0x00435007` (`Geometry`), `0x00469792`/`0x004697dd` (`RectScan`), `0x004ad80f` (`IsoBounds`) | Tiny scalar functions that ThinLTO + PGO will inline directly into callers with pinned ARM64 registers and native `adds`/`cmp` flags. Porting them adds maintenance risk for near-zero gain. |
| **Small palette / tint loops** | `0x00493b0f` (`PalTint8`), `0x004633e3` (`PalTint6`), `0x004b95fd` (`PalBuild`), `0x0049bd68` (`YiqColor`) | Short 6–8 iteration scalar loops; `-O3` + PGO unrolls and schedules them natively without manual C rewrites. |
| **Generic container / hash / tree traversals** | `0x00601485` (`RBTreeFind`), `0x005da3c9` (`VecScan`), `0x005824c8` (`HashClear`), `0x005c10f4` (`Entry32Find`), `0x00472945` (`TrieMatch`) | Pointer-chasing loops bottlenecked on L1/L2 memory latency, not x86 instruction count; register-pinned LLVM IR already runs them at memory-bound speed. |
| **Scalar SPR2 / Iso span decoders (non-NEON)** | `0x004ba5c5`, `0x004ba71b`, `0x004ba7cf`, `0x004ba845`, `0x004bcef1`, `0x004bd781`, `0x004bcc17`, `0x004c6841`, `0x0049f7a1`, `0x0049fac2`, `0x0049ef5f`, `0x004b14c7`, `0x0049d914`, `0x004b6f85`, `0x004b6def`, `0x004b738d`, `0x004b7118`, `0x0060a98a` (`BitmapFont`) | Large, complex branching sprite decoders with high subtle-bug risk (e.g., unused stack args like `0x0049d914` `[ebp+0x18]`, flipped right-to-left addressing, static scratch buffers `0x6f0678..0x6f0a50`). Register-pinned LLVM IR + PGO accelerates all of them globally with 100% bit-exact safety; only reconsider a specific one if post-`M4` profiling shows it >5% of wall time AND amenable to NEON vectorization. |
| **Scalar x87 / matrix helpers** | `0x0046755a`, `0x006369f9`, `0x00665540` (`PacodeMat3x3`) | Native LLVM `double`/`float` SSA lowering + PGO handles these cleanly without fragile `cpu->fp_regs` manual stack manipulation. |

---

## 3. How to Plug In Selected Bucket #1 Hooks Post-`M4`

1. Keep every imported hook **FNV-1a verified** against real `Sims.exe` bytes and gated behind `cpu->hook_mask` so `--hooks off` vs `--hooks all` bit-exact A/B parity (`frame_0001.png` = `e848c17f...`) always works.
2. Compile selected C11+NEON hooks into a single `guest_kernels.o` (`clang -O3 -mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics -Werror`), gated by `0` LSE (`llvm-objdump -d`).
3. At the entry (or mid-hook VA) of the matched LLVM IR function, spill only the live registers to `GuestCpu`, invoke `call i32 @rt_hook_...`, reload registers on hit (`!= 0`), and return/jump to the continuation block — zero overhead on the ~25,600 unhooked functions.
