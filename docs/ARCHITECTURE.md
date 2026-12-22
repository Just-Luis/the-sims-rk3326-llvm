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

### Internal Calling Convention (Register-Pinned — `M1` Assembly Shootout Required)
Every recompiled guest function passes and returns the hot guest state **by value in ARM64 hardware registers** rather than spilling through `GuestCpu`:

```llvm
%Regs = type { i32, i32, i32, i32, i32, i32, i32, i32 } ; eax, ecx, edx, ebx, esp, ebp, esi, edi

define internal fastcc %Regs @fn_00401000(
    ptr noalias %cpu,
    ptr noalias %mem,
    i32 %eax, i32 %ecx, i32 %edx, i32 %ebx,
    i32 %esp, i32 %ebp, i32 %esi, i32 %edi
)
```

> **`M1` Prerequisite Shootout:** Because `%cpu`, `%mem`, and `eax..edi` total **10 hot values** while standard AArch64 `x0..x7` holds 8, run a 30-second assembly shootout on `sims-arm64` (`clang -O3 -S -mcpu=cortex-a35 -march=armv8-a`) comparing **`fastcc`** vs **`ghccc`** (`12+` pinned AArch64 regs, zero callee-save prologue/epilogue) vs **`preserve_most`** before writing any instruction lowerers. Inspect the emitted ARM64 `.s` to pick the convention with **zero stack spills** on calls/returns, and record the winner in `docs/DECISIONS.md` and `docs/FINDINGS.md`.

- On AArch64, LLVM's `fastcc` keeps the hot GPRs in `w0..w7` / `x0..x7` across both calls and returns — **zero `cpu->regs[]` memory traffic on internal calls**.
- Direct calls emit a single LLVM `call fastcc %Regs @fn_XXXXXXXX(...)` (compiling to one ARM64 `bl` instruction, or fully inlined across shards under ThinLTO!).
- Only external boundaries (Win32 IAT calls, traps, mid-function warm-boot resume, or indirect dispatch misses) materialize/reload `GuestCpu`.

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

---

## 3. Hard RK3326 Binary Gates (Never Relax)
- `libsims_guest.so`: `.text <= 25.00 MiB`, **`0` LSE instructions** (`llvm-objdump -d`), `GLIBC <= 2.36`, strictly 5 `sims_guest_*` exports.
- `sims-host.aarch64`: **`0` LSE**, `GLIBC <= 2.36`, `WASMTIME_REFS = 0`.
- Bit-exact differential & headless `frame_0001.png` parity against reference `Sims.exe` semantics.
