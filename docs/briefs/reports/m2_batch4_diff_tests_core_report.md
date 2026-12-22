# M2 Batch 4 Report — Core x86-32 ISA Differential Test Suite

**Drop-in file:** `crates/compiler/src/llvm_backend/diff_tests_core.rs`
**Wiring:** `crates/compiler/src/llvm_backend/mod.rs` → `#[cfg(test)] mod diff_tests_core;` (declared next to `#[cfg(test)] mod tests;`)
**Harness reused unchanged:** `tests.rs::{DiffCase, CaseResult, run_llvm_diff_cases}` (no redefinition, no private helpers touched, no direct `clang`/`ninja` invocation).

---

## 1. Test Matrix & Counts

| `#[test]` function | `DiffCase` count | `checked_memory` | What it pins down |
|---|---:|---|---|
| `diff_alu_data_movsx_movzx_xchg_adc_sbb_neg_not_cwde_cdq_bswap` | 47 | `false` | `movsx`/`movzx` (dst 32/16 ← r8/r16/m8/m16), `xchg` (32/16/8/`m32`), `adc`/`sbb` (8/16/32, imm/reg/mem, CF=0/1), `neg` (32/8), `not` (32/16/8, flags-proof), `cwde`, `cdq`, `bswap` |
| `diff_xadd_cmpxchg_xlat_pushad_popad_pushf_popf` | 15 | `false` | `xadd` (8/16/32/`m32`), `cmpxchg` (8/16/32/`m32`, equal+unequal), `xlat` (32-bit, 16-bit address size, `fs:`), `pushad`/`popad`, full `pushfd`/`pushw`/`popfw`/`lahf`/`sahf`/`popfd` chain |
| `diff_mul_imul_div_idiv_and_de_traps` | 26 | `false` | 1-op `mul`/`imul` (8/16/32/`m32`), 2-op & 3-op `imul`, `div`/`idiv` (8/16/32) normal + 5 `#DE` traps |
| `diff_shifts_rotates_shld_shrd_bt_bsf_bsr_setcc_jcxz` | 91 | `false` | `shl`/`shr`/`sar` (8/16/32, counts 0/1/7/8/15/31/32), `rol`/`ror`/`rcl`/`rcr` (8/16/32, CF∈{0,1}, counts 0/1/7/8/9/17/31/32/33), `shld`/`shrd` (imm + CL, 0/1/15/31/32), `bt`/`bts`/`btr`/`btc` (reg+imm, reg+reg, `m32` bit-string walk, negative bit offset), `bsf`/`bsr` (32/16, zero source), `sete/setne/setl/setge/setb/setae` (r8 + m8), `jecxz` |
| `diff_strings_rep_oob_cpuid_rdtsc` | 30 | `true` | `movs/stos/lods` (b/w/d, DF=0 and DF=1), `REP`/`REPE`/`REPNE` with `ECX=0`, bulk `rep movsd/stosd/lodsd`, `repe scasb` + `repne cmpsb` early exits, mid-`REP` OOB fault at `0xFFFC`, 1-byte read at `0xFFFF`, `cpuid` leaves 0/1/99, `rdtsc` |
| **Total** | **209** | | |

### Mnemonic × width coverage (exhaustive for the brief's list)

* **Data movement / extend:** `movsx r32←r8` (`0F BE /r`), `movsx r32←r16` (`0F BF /r`), `movsx r32←m8`, `movsx r32←m16`, `movsx r16←r8` (`66 0F BE /r`), `movsx r16←m8`, `movzx r32←r8` (`0F B6`), `movzx r32←r16` (`0F B7`), `movzx r32←m8`, `movzx r32←m16`, `movzx r16←r8`, `movzx r16←m8` (high 16 bits of the destination preserved).
* **Exchange / atomic:** `xchg eax,ecx` (`0x91`), `xchg ax,cx` (`66 87 C8`), `xchg ah,al` (`86 E0`), `xchg [ebx],ecx` (`87 0B`), `xadd r/m32,r32` (`0F C1 /r`), `xadd [ebx],edx` (`0F C1 13`), `xadd ax,cx` (`66 0F C1 C8`), `xadd dl,dh` (`0F C0 F2`), `cmpxchg r/m32,r32` (`0F B1 /r`), `cmpxchg [ebx],edx` (`0F B1 13`), `cmpxchg r/m16` (`66 0F B1`), `cmpxchg r/m8` (`0F B0`).
* **Arithmetic:** `adc`/`sbb` in the `0x14/0x15`, `0x1C/0x1D`, `0x10/0x11`, `0x18/0x19`, `66 11/66 19`, `66 15/66 1D`, `80 /2`, `80 /3` forms; `neg r/m32`, `neg r/m8`; `not r/m32/16/8`; `mul` `F6 E3`/`66 F7 E3`/`F7 23`; `imul` `F6 EB`/`66 F7 EB`/`F7 E9`/`0F AF`/`6B`/`69`; `div` `F6 F1`/`66 F7 F1`/`F7 F1`; `idiv` `F6 F9`/`66 F7 F9`/`F7 F9`.
* **Shifts/rotates:** `D0/D1/D2/D3` and `C0/C1` `/0..//7` across 8/16/32-bit (`shr /5`, `sar /7`, `shl /4`, `rol /0`, `ror /1`, `rcl /2`, `rcr /3`), `shld` `0F A4 /r ib`, `0F A5 /r`, `shrd` `0F AC /r ib`, `0F AD /r`.
* **Bit ops:** `bt` `0F A3 /r`, `0F BA /4 ib`; `bts` `0F AB /r` (+ `66 0F AB`); `btr` `0F B3 /r`; `btc` `0F BB /r`, `0F BA /7 ib`; `bsf` `0F BC /r` (32/16); `bsr` `0F BD /r` (32/16).
* **Conditional/control:** `sete/ne/l/ge/b/ae` (`0F 94/95/9C/9D/92/93`) to `r8` and `m8`; `jecxz` `E3 cb`.
* **Strings:** `movsb A4`, `movsw 66 A5`, `movsd A5`, `stosb AA`, `stosw 66 AB`, `stosd AB`, `lodsb AC`, `lodsw 66 AD`, `lodsd AD`, `scasb AE`, `cmpsb A6`, with `F3` (`REP`/`REPE`) and `F2` (`REPNE`), `FC`/`FD` (`CLD`/`STD`).
* **Misc:** `pushad 60`, `popad 61`, `pushfd 9C`, `push iw 66 68`, `popfw 66 9D`, `lahf 9F`, `sahf 9E`, `popfd 9D`, `cpuid 0F A2`, `rdtsc 0F 31`.

### Flag masks asserted

| Const | Value | Meaning | Used by |
|---|---:|---|---|
| `ARITH` | `0x08D5` | `OF\|SF\|ZF\|AF\|PF\|CF` | `adc`,`sbb`,`neg`,`not`,`xchg`,`movsx/movzx`,`cwde/cdq/bswap`,`xadd`,`cmpxchg`,`bt*`,`setcc` |
| `ARITH_DF` | `0x0CD5` | `ARITH + DF` | `not`, rotate count-0/`0x20`, `bt*`, `setcc` (also proves `DF` untouched) |
| `CF_OF` | `0x0801` | only the defined `MUL`/`IMUL` flags | `mul`, `imul` |
| `ZF_ONLY` | `0x0040` | only the defined `BSF`/`BSR` flag | `bsf`, `bsr` |
| `SHIFT_1` | `0x08C5` | `CF\|PF\|ZF\|SF\|OF` (`AF` undefined) | `shl/shr/sar/shlD/shrD` count 1 |
| `SHIFT_N` | `0x00C5` | `CF\|PF\|ZF\|SF` (`AF`,`OF` undefined) | shifts/double-shifts count > 1 |
| `PRESET` | `0x04D4` | `ZF\|SF\|PF\|AF\|DF` (flags rotates must not touch) | input of every rotate case |
| `ROTATE_1` | `0x0CD5` | `ARITH_DF` (only `CF`/`OF` may change) | rotates count 1 |
| `ROTATE_N` | `0x04D5` | `ARITH_DF & ~OF` (`OF` undefined for count > 1) | rotates count > 1 |
| full | `0xFFFF_FFFF` | exact EFLAGS image | `pushf/popf` chain only |

---

## 2. Design Decisions

1. **Table-driven cases, one library per suite.** A local `Kase` builder collects, per case, the machine-code body, pre-seeded registers/RAM, requested read-back slices, expected registers/`FLAGS`/memory, and an optional expected trap code. `Kase::to_diff_case()` produces the `tests::DiffCase` the shared harness consumes, so all 47/15/26/91/30 cases of a suite are compiled into **one** 2-shard ThinLTO `libsims_guest.so` (≈1 s each) instead of one build per case. Total: **5 builds / 209 executions**.
2. **Single assertion pass with a generic verifier.** `verify()` walks `(CaseResult, Kase)` pairs and checks: trap/no-trap + `trap_code`; `FLAGS & mask == want & mask`; every expected GPR; every `check_mem` slot; and — because the x86 ISA is explicit about *unmodified* registers — asserts that **every register seeded by the case but not listed as expected still holds its seeded value** (except `ESP`, whose `ret` pop the harness models, and `FLAGS`).
3. **Trap assertions.** `#DE` cases expect `trapped == true && trap_code == abi::TRAP_DIV_ERROR (4)`; the mid-`REP` case expects `abi::TRAP_MEM_OOB (7)`. Because "fault means no architectural write", the trap cases additionally assert the destination state (`EAX`, `EDX`, `ECX`, target memory) is **bit-identical to the pre-fault state**, which is how a mis-ordered "compute then trap" lowering gets caught.
4. **Flag masks instead of full EFLAGS everywhere.** Only `pushf/popf` compares the full 32-bit image. Every other case compares inside an explicit mask that names the x86-defined flags: undefined flags (`AF` for shifts, `OF` for multi-bit shifts/rotates/`SHLD`/`SHRD`, all of `MUL`/`IMUL` except `CF|OF`, all of `DIV`/`IDIV`, all of `BSF`/`BSR` except `ZF`) are deliberately excluded so the suite tests the ISA contract, not one lowering's arbitrary choice.
5. **Register seeding via `DiffCase::regs[]`.** `FLAGS` is preset through `regs[abi::FLAGS]` (the harness runs with `sync_flags_at_boundary = true`, so entry-state flags are unpacked), which lets each case start from an exact documented flag image (`PRESET = 0x04D4`, `ARITH = 0x08D5`, `0x0024_0401`) instead of relying on a prologue instruction chain.
6. **Memory layout.** All RAM references stay inside the harness' 64 KiB window and clear of `ESP=0x1000`/`TEB=0x2000`: source strings `0x3000..0x3010`, `xlat` tables `0x3305/0x3320`, `fs:` table `0x2012`, bit-string `[ebx]` walks `0x2FFC/0x3004/0x3008`, destinations `0x3FF8..0x4204`, `pushad` frame `0x0FE0..0x1000`, boundary byte `0xFFFF`.
7. **Multi-instruction sequences** are used only where x86 requires them: carry chains (`mov`+`add`+`adc`), `stc`/`clc` to select carry-in, rotate `CF` injection, the `pushf/popf` chain, `pushad` → clobber saved-ESP slot → clobber 7 GPRs → `popad`, `cld`/`std` for `DF`, and `jecxz` fall-through/jump shapes.
8. **Case codes stay < 0x100 bytes** (max 46 bytes) so the harness' `0x0040_1000 + idx * 0x100` placement never overlaps two cases; every body ends in `0xC3` (`ret`).

---

## 3. Findings & Edge-Case Verification Data

### 3.1 `adc`/`sbb` with `-1` and `CF = 1`

| Bytes | Instruction | Operands | Result / flags |
|---|---|---|---|
| `F9 15 FF FF FF FF` | `stc; adc eax,-1` | `EAX=0` | `0 + 0xFFFFFFFF + 1 = 0x1_0000_0000` → `EAX=0`, `CF=1`, `AF=1` (nibble 0+F+1), `ZF=1`, `PF=1`, `SF=0`, `OF=0` → `0x055` |
| `F8 15 FF FF FF FF` | `clc; adc eax,-1` | `EAX=0` | `EAX=0xFFFFFFFF`, `PF=1`, `SF=1`, `CF=0`, `AF=0` → `0x084` |
| `F9 14 FF` | `stc; adc al,0xFF` | `EAX=0x12345600` | `AL=0` (0+0xFF+1), high 24 bits preserved → `0x12345600`, `0x055` |
| `F9 1D FF FF FF FF` | `stc; sbb eax,-1` | `EAX=0` | `0 - 0xFFFFFFFF - 1 = 0` with a borrow into bit 32 → `EAX=0`, `CF=1`, `AF=1`, `ZF=1`, `PF=1` → `0x055` |
| `F8 1D FF FF FF FF` | `clc; sbb eax,-1` | `EAX=0` | `0 - 0xFFFFFFFF = 1`, borrow `CF=1`, nibble borrow `AF=1` → `0x011` |
| `F9 19 C0` | `stc; sbb eax,eax` | `EAX=0` | `0 - 0 - 1 = 0xFFFFFFFF`, `CF=1`, `AF=1`, `SF=1`, `PF=1` (32 one-bits) → `0x095` |
| `F9 18 C8` | `stc; sbb al,cl` | `EAX=0x12345600, ECX=1` | `0 - 1 - 1 = 0xFE` → `0x123456FE`, `CF|AF|SF` = `0x091` |

`adc8_reg_cf1` (`F9 10 C8`, `AL=0x7F`, `CL=1`) is the signed-overflow probe: `0x7F+1+1 = 0x81` with `OF=1`, `SF=1`, `AF=1`, `PF=1` → `0x894`.

### 3.2 `neg` — `AF` is the easy one to get wrong

`neg eax` with `EAX=5` gives `0xFFFFFFFB` and `CF=1, SF=1, **AF=1**` (`0 - 5` borrows out of bit 3), `PF=0` (low byte `0xFB` has 7 one-bits) → `0x091`. Likewise `neg al` with `AL=1` → `0xFF` with `CF|AF|SF|PF = 0x095`. `neg 0` → `0x044` (`ZF|PF`), `neg 0x8000_0000` → `0x885` (`CF|OF|SF|PF`), `neg al,0x80` → `0x881` (`AF=0`).

### 3.3 `movzx`/`movsx` with a 16-bit destination

`66 0F B6 C1` with `EAX=0x1234_5678, CL=0x80` → `EAX=0x1234_0080` (upper 16 bits untouched, **not** zero-extended into `EAX`); `66 0F BE C1` with `CL=0x80` → `0x1234_FF80`.

### 3.4 `xadd`/`cmpxchg` operand direction and flags

* `0F C1 C8` = `xadd eax, ecx`: `dest = sum`, `src = original dest`. `0x8000_0005 + 0x8000_0003 = 0x1_0000_0008` → `EAX=8`, `ECX=0x8000_0005`, `CF=1` (carry out), `OF=1` (neg+neg→pos), `AF=0` (5+3=8) → `0x801`.
* `0F C0 F2` = `xadd dl, dh` (modrm `11 110 010`): `0x0F+0x0F = 0x1E` → `DL=0x1E`, `DH=0x0F`, `AF=1`, `PF=1` (4 one-bits), `CF=OF=0` → `0x014`.
* `66 0F C1 C8` = `xadd ax, cx`: `0x7FFF+1 = 0x8000` → `OF=1, SF=1, AF=1, PF=1` (low byte `0x00`) → `0x894`.
* `0F B1 D1` = `cmpxchg ecx, edx` (`reg=EDX`, `rm=ECX`): equal ⇒ `ZF=1` and `ECX ← EDX`; unequal ⇒ `ZF=0` and `EAX ← ECX` with CMP-style flags (`0x1111_1111 - 0x3333_3333 = 0xDDDD_DDDE`: `CF=1, AF=1, SF=1, PF=1` → `0x095`).
* `0F B1 13` = `cmpxchg [ebx], edx`: equal rewrites the dword, unequal leaves memory untouched and loads `EAX`.

### 3.5 `xlat` — address size and `fs:` base

| Bytes | Preset | Effective address | Result |
|---|---|---|---|
| `67 D7` | `EBX=0x0002_3300`, `AL=5` | `(BX + AL) & 0xFFFF = 0x3305` (the `0x2` in `EBX` is **not** used) | `AL=[0x3305]=0xAB` |
| `D7` | `EBX=0x3300`, `AL=0x20` | `0x3320` | `AL=0xCD` |
| `64 D7` | `FS=0x2000`, `EBX=0x10`, `AL=2` | `FS:0x12 = 0x2012` | `AL=0xEF` |

### 3.6 `pushad`/`popad` and `pushf`/`popf`

`pushad` pushes `EAX,ECX,EDX,EBX,ESP,EBP,ESI,EDI` in that order, so the frame at `0x0FE0` is
`[0x0FE0]=EDI, +4=ESI, +8=EBP, +0xC=orig ESP, +0x10=EBX, +0x14=EDX, +0x18=ECX, +0x1C=EAX`.
The case stores `0xDEADBEEF` into the saved-ESP slot (`C7 44 24 0C EF BE AD DE` while `ESP=0x0FE0` → `[0x0FEC]`), scrambles all seven other GPRs, then `popad` restores them, discards the (poisoned) ESP slot and leaves `ESP=0x1000`, so `ret` ends at `ESP=0x1004`. The 32-byte frame is read back byte-exactly.

`pushfd; push word 0x08D5; popfw; lahf; mov ah,0x45; sahf; pushfd; pop edx; popfd` starting from
`FLAGS = 0x0024_0401` (`AC|ID|DF|CF`):

| Step | EFLAGS | Notes |
|---|---|---|
| `pushfd` | `0x0024_0403` | `pack_eflags` forces reserved bit 1 to 1 (like real hardware) |
| `popfw` (2 bytes popped) | `0x0024_08D5` | only `[15:0]` replaced, `[31:16] = 0x0024_0000` **preserved** |
| `sahf` after `mov ah,0x45` | `0x0024_0845` | `CF=1, PF=1, AF=0, ZF=1, SF=0`, `OF=1`/`DF=0` untouched |
| `pushfd` → `pop edx` | `EDX = 0x0024_0847` | bit 1 forced, upper `0x0024_0000` survives → proves `POPFw` did not clear `AC/ID` |
| `popfd` | `0x0024_0403` | full-image restore |

### 3.7 `mul`/`imul`/`div`/`idiv`

* 8-bit `mul`/`imul` write **only `AX`**: `F6 E3` with `EAX=0x1234_0020`, `BL=0x10` → `0x200` ⇒ `EAX=0x1234_0200` and `EDX` untouched; `imul bl` with `AL=0x80, BL=0x80` → `AX=0x4000` (`CF=OF=1` because `-128·-128 = 16384` does not fit `i8`).
* 16-bit forms preserve the high halves: `66 F7 E3` with `AX=0x1000, BX=0x10` → `DX:AX=0x1_0000` ⇒ `DX=1, AX=0`, `EAX=0x1234_0000`, `EDX=0xDEAD_0001`.
* `mul dword [ebx]`: `0x8000_0001 × 4 = 0x2_0000_0004` ⇒ `EDX=2, EAX=4`, `CF=OF=1`.
* `imul ecx` fit/overflow: `-10 × 5 = -50` ⇒ `EAX=0xFFFF_FFCE`, `EDX=0xFFFF_FFFF` (sign extension, `CF=OF=0`); `-256 × 0x0100_0000 = -0x1_0000_0000` ⇒ `EDX:EAX = 0xFFFFFFFF_00000000`, `CF=OF=1`.
* 3-op `imul edi, esi, 2000` with `ESI=0x0020_0000`: `2 097 152 × 2000 = 4 194 304 000` overflows `i32` ⇒ `EDI=0xFA00_0000` (`4 194 304 000 mod 2^32 = 4 194 304 000 - 4 294 967 296 = -100 663 296`), `CF=OF=1`.
* `div cl`: `AX=103, CL=10` ⇒ `AL=10 (0x0A), AH=3` → `EAX=0x1234_030A`; `idiv cl`: `AX=-100, CL=7` ⇒ `AL=-14 (0xF2), AH=-2 (0xFE)` (truncating division, remainder takes the dividend's sign).
* `div cx`: `DX:AX=0x1_0005` (`65541`) `/3` ⇒ `AX=0x5557`, `DX=0`.
* `idiv cx`: `DX:AX=0xFFFF_FF9C` (`-100`) `/ -7` ⇒ `AX=14`, `DX=-2 (0xFFFE)`.
* 32-bit truths that force a **64-bit intermediate**: `div ecx` `0x1_8000_0005 / 3` ⇒ `EAX=0x8000_0001`, `EDX=2`; `idiv ecx` `0x0000_0001_8000_0000 / -4` ⇒ `EAX=0xA000_0000` (`-1 610 612 736`), `EDX=0`.
* `#DE` cases: divisor `0`; `AX=512, CL=1`; quotient `0x1_0000_0000` with divisor 1; `DX:AX=0x8000_0000, CX=-1`; `EDX:EAX=0x8000_0000_0000_0000, ECX=-1`. All five assert `TRAP_DIV_ERROR` **and** untouched accumulator registers.

### 3.8 Shifts — count masking, `PF` from the low byte, `OF` only for count 1

* `C1 E8 00` / `C1 F8 20` (`count = 0` / `32 & 31 = 0`): operand **and every flag** are preserved (`FLAGS` preloaded with `0x08D5` and re-checked, including `CF`/`OF`/`AF`).
* `D1 E8` (`shr eax,1`) with `EAX=0x8000_0001` → `0x4000_0000`, `CF=1` (bit 0), `OF=1` (= original MSB), and `PF=1` because parity is the parity of the **low byte `0x00`**, not of the whole result → `0x805`. Same trap for `66 D1 E8` (`AX=0x8001` → `0x4000`).
* `D0 F8` (`sar al,1`) `0x81 → 0xC0`: `CF=1`, `OF=0`, `SF=1`, `PF=1` (`0xC0` = 2 one-bits) → `0x085`; `C1 F8 1F` (`sar eax,31`) `0x8000_0000 → 0xFFFF_FFFF`, `CF=0` (bit 30), `SF=1`, `PF=1` → `0x084` (`OF` masked: undefined for count > 1).
* `C1 E8 08` `0x1234_5678 >> 8 = 0x0012_3456`, `CF=0` (bit 7 of `0x78`), `PF=1` (`0x56` = 4 bits) → `0x004`.
* `D1 E0` (`shl eax,1`) `0x4000_0001 → 0x8000_0002`: `CF=0`, `OF = MSB(result) XOR CF = 1`, `SF=1` → `0x880`.

### 3.9 Rotates — `mod 9/17/33` after 5-bit masking; `RCR` `OF` quirk

Count is masked to 5 bits **first**, then reduced mod `width+1` for `RCL`/`RCR`. Therefore
`C0 D0 09` (`rcl al,9`) and `66 C1 D0 11` (`rcl ax,17`) are **no-ops** (flag-preserving), while
`C1 D0 21` (`rcl eax,33`) is *not* a no-op: `33 & 31 = 1`, so it rotates one bit —
`EAX=0x1234_5678` with `CF=1` → `0x2468_ACF1`, `CF=0`, `OF = MSB(result) XOR CF = 0`.
`rcl al,8` / `rcr al,8` operate on the 9-bit `(CF:AL)` value: `CF=1, AL=0x81` → `AL=0xC0` / `AL=0x03`, both leaving `CF=1`.
`RCR` count 1 uses the Intel pseudocode order `OF := MSB(DEST) XOR CF` **before** the loop, i.e. the
pre-rotation destination and pre-rotation carry: `rcr eax,1` on `0x1234_5679` with `CF=0` gives
`EAX=0x091A_2B3C`, `CF=1`, `OF = 0 XOR 0 = 0`. `ROL`/`ROR` use the post-rotation forms
(`OF = MSB(result) XOR CF` and `OF = MSB(result) XOR MSB-1(result)`).
`SF/ZF/PF/AF/DF` are asserted **preserved** in every rotate case (`PRESET = 0x04D4` in, same bits out).

### 3.10 `shld`/`shrd`

`0F A4 D0 0C` = `shld eax, edx, 12`: `(0x1234_5678 << 12) | (0x9ABC_DEF0 >> 20) = 0x4567_89AB`, `CF = bit20(dest) = 1`, `PF=0` (`0xAB` = 5 bits), `SF=0` → `0x001`.
`0F AC C2 07` = `shrd edx, eax, 7`: `(0x9ABC_DEF0 >> 7) | (0x1234_5678 << 25) = 0xF135_79BD`, `CF = bit6(dest) = 1`, `SF=1`, `PF=1` (`0xBD` = 6 bits) → `0x085`.
`shrd eax, edx, 1` with `EDX=0x9ABC_DEF0` shifts in `EDX` bit 0 — which is **0** — so the result is `0x091A_2B3C` with no sign change (`OF=0`, `PF=1`) → `0x004`; `shld` by `CL=0`/`CL=32` is a flag-preserving no-op.

### 3.11 `bt`/`bts`/`btr`/`btc` bit-string addressing

For a memory operand the bit offset is signed: dword index `offset >> 5` (arithmetic), bit `offset & 31`.

| `[ebx]=0x3000`, offset | Access | Preset dword | `CF` |
|---|---|---|---|
| `37` (`0x25`) | `[0x3004]` bit 5 | `[0x3004]=0x20` | 1 |
| `33` (`0x21`) | `[0x3004]` bit 1 | `[0x3004]=0x02` | 1 |
| `65` (`0x41`) | `[0x3008]` bit 1 | `[0x3008]=0x02` | 1 |
| `-3` (`0xFFFF_FFFD`) | `[ebx-4]=0x2FFC` bit 29 | `[0x2FFC]=0x2000_0000` | 1 |

`bt eax,26` (`0F BA E0 1A`) probes `0x0400_1080` bit 26, `bt eax,5` the cleared bit 5; `bts [ebx],37`
sets `0x3004` bit 5 (`0x0000_0020` read back), `btc [ebx],33` clears bit 1, `btr eax,3` masks `0xFFFFFFF7`.
Every case asserts that **only `CF`** moved (everything else, including `AF`/`DF`, is preserved).

### 3.12 `bsf`/`bsr`, `setcc`, `jecxz`

* `0F BC C1` (`bsf eax,ecx`) with `ECX=0x0400_1080` → `EAX=7`; `0F BD C1` (`bsr`) → `EAX=26`; zero source leaves `EAX=0xCAFE_BABE`/`0xFEED_FACE` **untouched** and sets `ZF=1`.
* `setcc` writes exactly one byte: `sete al` with `ZF=1` on `EAX=0x1234_5600` → `0x1234_5601`; with `ZF=0` on `0x1234_56FF` → `0x1234_5600`; `setl al` with `SF=1,OF=0` → 1 but with `SF=1,OF=1` → 0; `setb al` needs `CF=1`, `setae al` needs `CF=0`; `sete/setne [ebx]` write `0x01` to `0x3000` and leave `FLAGS` unchanged.
* `E3 cb` without an address-size prefix is **`JECXZ`** (32-bit address size), so it tests `ECX`: `ECX=0` → taken (`EAX=0x11`), `ECX=1` → not taken (`EAX=0x22`), and `ECX=0x0001_0000` → **not taken** (`CX==0` but `ECX!=0`), which is the discriminator between a correct 32-bit `JECXZ` and a CX-based `JCXZ`.

### 3.13 Strings, `REP` and the mid-`REP` OOB fault

* Single non-`REP` forms are checked with `DF=0` **and** `DF=1`: `movsd` copies `[ESI] → [EDI]` then `ESI/EDI ± 4`; `stos*`/`lods*`/`scas*` follow the same direction rule; `lodsb` preserves `EAX[31:8]`.
* `REP` with `ECX=0` changes **nothing** — not `ESI`/`EDI`, not memory, not a single flag (`FLAGS` preloaded `0x04D4` and re-checked with `ARITH_DF`).
* Bulk: `rep movsd` (`ECX=3`, `DF=0`) copies 12 bytes and leaves `ESI=0x300C, EDI=0x400C, ECX=0`; `rep stosd` (`DF=1`) writes `0xCAFE_BABE` at `0x4000/0x3FFC/0x3FF8` and ends `EDI=0x3FF4`; `rep lodsd` (`DF=1`, `ESI=0x3008`) leaves `EAX=0xDEADBEEF` (last element read) and `ESI=0x2FFC`.
* `repe scasb` (`ECX=5`, `AL=0xAA`) stops on the first mismatch at `[0x3002]=0xBB` ⇒ `EDI=0x3003`, `ECX=2`, `ZF=0`; `repne cmpsb` (`ECX=5`) stops on the first **equal** pair ⇒ `ESI=0x3002`, `EDI=0x4002`, `ECX=3`, `ZF=1`. (Only `ZF` is asserted here: CMPS/SCAS flag *polarity* depends on the operand order convention, equality does not.)
* **Mid-`REP` OOB** with `checked_memory = true`, `ECX=3, ESI=0xFFFC, EDI=0x4200`:
  iteration 0 reads `[0xFFFC..0x10000]` (in range) and writes `[0x4200..0x4204]`, leaving
  `ESI=0x10000, EDI=0x4204, ECX=2`; iteration 1 then reads `[0x10000]` (first byte past the 64 KiB
  window) and must raise `TRAP_MEM_OOB`. The case asserts the trap **and** the partially committed
  state — including the bytes `DE AD BE EF` actually copied to `0x4200` — which is exactly the
  behaviour a per-iteration bounds check produces.
* A companion `movsb` with `ESI=0xFFFF` and `EDI=0x4000` proves the last in-range byte is **not**
  reported as OOB (`ESI` ends at `0x10000` without any access).

### 3.14 `CPUID` / `RDTSC`

Harness mock helper IDs: `10` = `CPUID`, `9` = `RDTSC`.

| Leaf | `EAX` | `EBX` | `ECX` | `EDX` |
|---|---|---|---|---|
| `0` | `1` | `0x6874_7541` (`"Auth"`) | `0x444D_4163` (`"cAMD"`) | `0x6974_6E65` (`"enti"`) |
| `1` | `0x633` | `0` | `(1<<0)\|(1<<4) = 0x11` | `0x633` |
| `99` | `0` | `0` | `0` | `0` |

The unsupported-leaf case pre-seeds `EBX/ECX/EDX` with sentinels to prove `CPUID` overwrites all four
outputs. `rdtsc` (`0F 31`) must land `EAX=0x1234_5678`, `EDX=0x9ABC_DEF0` while leaving `EBX`/`ECX`
untouched.

---

## 4. Known Risks / Review Focus

1. **`EFLAGS` upper bits in the `pushf/popf` chain.** The suite expects `POPFw` to keep
   `EFLAGS[31:16] = 0x0024_0000` (`AC`/`ID`) and `PUSHFD` to reflect that (`EDX = 0x0024_0847`), and
   the final `POPFD` to restore the packed image `0x0024_0403`. This requires the 16-bit `Popf`
   lowering to merge into the current packed value (as `lower_alu.rs` does) rather than rebuilding
   from an 8-bit/16-bit status mask. Also note bit 1: `pack_eflags` forces `EFLAG_RESERVED1`, so the
   expected image carries bit 1 set (`...03`, not the brief's literal `...01` — real hardware always
   reads bit 1 as 1).
2. **`#DE` ordering.** Trap cases assert the destination is untouched. A lowering that performs the
   host division first (or writes `EAX`/`EDX` before checking the quotient range) will fail these
   cases; `idiv ecx` with `EDX:EAX = 0x8000_0000_0000_0000` and `ECX = -1` additionally requires an
   explicit `INT64_MIN / -1` guard, otherwise the emitted `sdiv i64` is UB (and traps the host).
3. **Undefined flags deliberately masked out.** `AF` for all shifts/`SHLD`/`SHRD`, `OF` for
   multi-bit shifts and multi-bit rotates, all flags except `CF|OF` for `MUL`/`IMUL`, all flags for
   `DIV`/`IDIV`, and all flags except `ZF` for `BSF`/`BSR`. If a lowering *does* compute them, these
   masks simply ignore the extra work — they are not a source of flakes.
4. **Flags that must stay frozen:** `NOT` (`0x08D5` in → `0x08D5` out on `ARITH_DF`), rotate
   `ZF/SF/PF/AF/DF`, `BT*` (only `CF`), `SETcc`, `XLAT`, `MOVSX/MOVZX`, `XCHG`, `PUSHA/POPA`. These
   are the "flag-clobbering" regressions this suite is meant to catch.
5. **`xlat` with the `fs:` prefix (`64 D7`)** is the only case that depends on the harness' TEB base
   (`regs[abi::TEB_BASE] = 0x2000`) being used as the FS segment base for address formation; a
   lowerer that ignores segment prefixes will land at `0x0012` instead of `0x2012`.
6. **16-bit address size (`67`)** in `xlat` and the `66`-prefixed stack/string forms
   (`66 68 iw`, `66 9D`, `66 A5`, `66 F7 E3`, …) require genuinely size-aware lowering; these are
   the cases most likely to expose "always operate on 32 bits" shortcuts.
7. **`JECXZ` vs `JCXZ`.** `E3 cb` (no prefix) must test `ECX`. The `ECX=0x0001_0000` case fails on
   any implementation that masks to `CX`.
8. **Memory-endianness assumptions.** All `check_mem` expectations are little-endian byte strings
   (`0xDEADBEEF` ⇒ `EF BE AD DE`), and `bt`/`bts`/`btc`/`xadd`/`cmpxchg` memory cases depend on
   4-byte dword layout in guest RAM.
9. **Mock helpers.** `cpuid`/`rdtsc` expectations are pinned to helper IDs 10/9 of the shared
   harness; a lowerer that implements `CPUID` natively (or uses a different helper id) will diverge
   — that is intentional, so the choice is visible.

---

## 5. Verification Notes

* **Vector validation (independent of the backend):** all 209 cases were replayed with the Unicorn
  2.1.4 x86-32 emulator (QEMU TCG) using the *exact* harness entry state (64 KiB RAM, `ESP=0x1000`,
  `TEB=0x2000`, `ret` pop modelled). **203/209 reproduce the hand-written expectations bit-exactly**
  after fixing 9 wrong vectors this exercise caught (`sbb al,cl` opcode direction `1A`→`18`, `SBB`/`NEG`
  `PF`/`AF`, `ROL ax,9` half-word, `RCL eax,33` 5-bit count masking, `RCR` count-1 `OF`,
  `SHRD` shift-in bit and 15-bit result, `JCXZ` fall-through shape, copied-byte order).
  The 6 remaining cases are host-emulator limitations rather than unverified semantics:
  `xlat` with `fs:` (Unicorn's `FS_BASE` register is a no-op), `idiv` `INT64_MIN / -1` (kills the
  Unicorn process instead of returning an error), and the four `cpuid`/`rdtsc` cases whose values
  come from the harness' documented mock helpers (verified by inspection against `tests.rs`).
* **Compilation / lint:** `cargo +stable-x86_64-pc-windows-gnu check -p sims-compiler --all-targets`
  passes and `cargo +stable-x86_64-pc-windows-gnu clippy -p sims-compiler --lib --tests -- -D warnings`
  is clean (zero warnings; `--all-targets` additionally type-checks this batch's test modules and was
  clean before another batch's scratch example `crates/compiler/examples/emit_bits2_ir.rs` landed —
  that example (not this suite) currently trips `clippy::if_same_then_else`).
  (`cargo clippy --workspace` currently fails in `crates/native-host`, which is unrelated to this
  batch — `tm_gmtoff` is not available on the Windows-GNU host; the MSVC linker for the default
  toolchain is not installed on this dev box.)
* **Test execution:** `cargo test -p sims-compiler diff_tests_core` → `5 passed`; on this Windows
  host `clang-16`/`llvm-as-16`/`ninja` are absent, so each test returns through
  `let Some(res) = run_llvm_diff_cases(..) else { return; };` (graceful skip) as designed. On
  `sims-arm64` with LLVM 16 present, the same five tests compile the 209 cases into five 2-shard
  ThinLTO `libsims_guest.so` libraries, run them under `dlopen`, and assert the state described above.
