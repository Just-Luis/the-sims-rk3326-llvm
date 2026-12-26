# Architecture — Register-Pinned LLVM IR Static Recompiler (`the-sims-rk3326-llvm`)

## 1. Why Replace the C-Struct Backend?

The previous C-backend inherited the browser WebAssembly architecture:
- Every function took `(GuestCpu *cpu, uint8_t *mem)`, forcing register spills/reloads to `cpu->regs[0..7]` around every call.
- 99.7% of the 25,617 functions compiled at `-Oz` in 64 isolated C shards (`--no-lto`) with out-of-line `rt_call_direct()` wrappers and per-loop `--cpu->checkpoint_budget` decrements.
- Optimizing performance required hand-disassembling and hooking individual functions scenario by scenario (Amdahl's Law long tail).

This new backend keeps the proven frontend (`x86` decoder + `frontend` PE/CFG/EH discovery) and native host (`sims-runtime` + `sims-host`), while replacing code generation globally across all 25,617 functions.

---

## 2. Core LLVM IR Design

### External Boundary (Unchanged 5-Symbol ABI)
`libsims_guest.so` continues to export strictly 5 C symbols compatible with `crates/native-host/src/guest_abi.rs`:
- `sims_guest_abi_version` (`SIMS_GUEST_ABI_VERSION = 1`)
- `sims_guest_info`
- `sims_guest_init`
- `sims_guest_run`
- `sims_guest_run_at`

### Internal Calling Convention (Locked by `M1` Shootout — `ADR-006`)
Every recompiled guest function passes and returns the hot guest state **by value in ARM64 hardware registers `x0..x7`** with **zero stack spills and zero call-site register shuffles**:

```llvm
; w0=eax, w1=ecx, w2=edx, w3=ebx, x4=esp|(ebp<<32), x5=esi|(edi<<32), x6=%cpu, x7=%mem
%GuestState = type { i32, i32, i32, i32, i64, i64, ptr, ptr }

define dso_local fastcc %GuestState @fn_00401000(
    i32 %eax, i32 %ecx, i32 %edx, i32 %ebx,
    i64 %sp_bp, i64 %si_di,
    ptr noalias %cpu, ptr noalias %mem
)
```

- **Why this layout won the `M1` Cortex-A35 shootout (`ADR-006`):**
  - All 10 hot values (`eax..edi`, `%cpu`, `%mem`) fit inside AArch64's 8 argument/return registers (`x0..x7`) — **0 stack argument spills** (`fastcc10` and `preserve_mostcc` spilled `esi`/`edi` to stack on every call; `ghccc` corrupted `x30` LR across `bl`).
  - Input and output register assignments are **1:1 identical** (`x0..x7` -> `x0..x7`), eliminating register-to-register `mov` storms at call sites.
  - Returning `%cpu` (`x6`) and `%mem` (`x7`) in `%GuestState` eliminates `x19`/`x20` callee-save spills in callers; a 2-call caller compiles to just `str x30; bl; add; ldr x30; b` (5 instructions total).
  - The 4 hottest x86 GPRs (`eax`, `ecx`, `edx`, `ebx`) plus `esp`/`esi` (low 32 bits of `x4`/`x5`) incur zero unpack cost; LLVM folds `ebp`/`edi` updates directly into 64-bit register ops.
- Direct calls emit a single LLVM `call fastcc %GuestState @fn_XXXXXXXX(...)` (compiling to one ARM64 `bl`, sibling tail-call `b`, or full cross-shard inlining under ThinLTO).
- Only external boundaries (Win32 IAT calls, traps, mid-function warm-boot resume, or indirect dispatch misses) materialize/reload `GuestCpu` via `guest_trampoline.ll`.

### Native Flags & SSA Memory
- x86 arithmetic and comparisons lower directly to SSA LLVM values and overflow intrinsics (`@llvm.uadd.with.overflow.i32`, `@llvm.ssub.with.overflow.i32`, `icmp`) so LLVM lowers them directly to ARM64 `adds` / `subs` / `cmp` + `b.cond` / `csel` without software EFLAGS bit-packing.
- Guest memory accesses emit `getelementptr inbounds i8, ptr %mem, i64 (zext i32 %va)` with `align 1` loads/stores (natural ARMv8.0-A unaligned access, `SIMS_MEM_CHECKED=0` in release builds).

### Zero-Cost Loop Checkpoints
- Inner loops do not decrement `cpu->checkpoint_budget`.
- Cooperative scheduling and quiescent `warmboot.snap` capture synchronize at Win32 API boundaries and an optional lightweight host preemption flag checked only on outer/long boundaries.

### Whole-Program ThinLTO + Clang PGO
- Emit sharded LLVM IR (`.ll`) modules compiled with `-mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics -flto=thin`.
- **Pass 1 (Profile):** Build an instrumented `.so` (`-fprofile-generate`), run a representative workload (boot + Neighborhood + Lot + panning), merge with `llvm-profdata merge`.
- **Pass 2 (Optimized Release):** Rebuild with `-fprofile-use=sims.profdata -flto=thin` so LLVM automatically promotes every genuinely hot function across the entire binary to `-O3` with cross-shard inlining and hot/cold splitting, while leaving dead/cold functions at `-Oz` within the `25.00 MiB` `.text` budget.
- **Post-`M4` Selective Hooks (Optional Bonus):** Only after `M4` is profiled, selectively cherry-pick algorithmic/NEON/audio hooks from `docs/POST_M4_HOOK_CATALOG.md` (Bucket #1) while permanently dropping obsolete scalar hooks (Bucket #2).

---

## 3. Hard RK3326 Binary Gates (Never Relax)
- `libsims_guest.so`: `.text <= 25.00 MiB`, **`0` LSE instructions** (`llvm-objdump -d`), `GLIBC <= 2.36`, strictly 5 `sims_guest_*` exports.
- `sims-host.aarch64`: **`0` LSE**, `GLIBC <= 2.36`, `WASMTIME_REFS = 0`.
- Bit-exact differential & headless `frame_0001.png` parity against reference `Sims.exe` semantics.
