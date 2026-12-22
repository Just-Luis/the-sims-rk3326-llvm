# Orchestration & Engineering Discipline (`docs/ORCHESTRATION.md`)

> Operating protocol for the Lead Agent and any subagents/workers working on `the-sims-rk3326-llvm`.

---

## 1. Roles & Delegation Rules

- **Lead Agent (Orchestrator):**
  - Owns architecture, ABI boundaries (`llvm_backend/abi.rs`, `guest_abi.rs`), core prototype lowerers (1–2 reference examples per family), SEH unwind / warm-boot resume, ThinLTO/PGO pipeline, integration, differential/binary verification gates, cloud VM lifecycle (`sims-arm64`), SD-card staging, and all governance docs.
  - Presents a concise plan before starting each major milestone (`M0`–`M5`) or making any ABI/design change.
- **External Bulk Worker — DeepSeek via `.md` Instruction Briefs (Quota-Saving Protocol):**
  - **When to use:** Any **bulk, high-volume, mid-to-low reasoning task** where the pattern is already established — for example:
    - Implementing repetitive x86 instruction-group LLVM IR lowerers (ALU, bit/rotate/shift, string/`REP`, `Jcc`/`SETcc`/`CMOVcc`, bulk x87 forms) after the Lead Agent has written and verified the core framework + reference examples.
    - Writing large repetitive differential test tables / ISA coverage test suites.
    - Mechanical refactoring or boilerplate generation across many mnemonics/cases.
  - **When NOT to use (Lead Agent owns directly):** Core architecture, `fastcc` ABI & trampoline design, subtle SEH/unwind/resume/threading bugs, ThinLTO/PGO build integration, or final verification gates.
  - **How to delegate:**
    1. Write self-contained, copy-paste-ready Markdown instruction files under `docs/briefs/<milestone>_batch<N>.md` (one focused batch per file so DeepSeek stays sharp and within output limits).
    2. Every brief MUST contain:
       - **Goal & exact owned file path(s)** (and explicitly forbidden files).
       - **Exact Rust signatures, helper APIs, and LLVM IR invariants** (`%Regs`, `fastcc`, `ptr noalias %cpu, ptr noalias %mem`, SSA naming, native overflow/cmp intrinsics, `0` LSE).
       - **1–2 complete reference implementations** copied directly from the working Lead-Agent codebase so style and semantics match 100%.
       - **Known x86/x87 edge cases** for that batch (e.g., partial 8/16-bit register preservation, zero-count shift flag no-op, signed/unsigned division traps, x87 stack wrap & indefinite results). When drafting `M2` differential test briefs, reuse/adapt the battle-tested x86/x87 edge-case vectors from read-only `C:\Users\luisd\Documents\The Sims - rk3326\the-sims-rk3326-port\crates\compiler\src\c_backend\diff_tests*.rs` (`fprem`, `m80`, `ftol`, 8/16-bit `cmpxchg`, zero-count shifts, `rep` overlaps, `idiv` traps, mid-function resume) instead of reinventing them from scratch.
       - **Strict output format** (complete drop-in Rust file(s) ready to paste/apply, `clippy -D warnings` clean, zero TODOs).
    3. Give the user the clickable path(s) to the generated `.md` brief(s) and **stop** so the user can run them through DeepSeek without burning Lead-Agent usage quota.
    4. When the user returns DeepSeek's output, the Lead Agent audits, integrates, fixes any minor edge cases, and runs all verification gates on `sims-arm64`.
- **Internal Subagents (only for quick targeted research or isolated tasks when external batching isn't appropriate):**
  - Never delegate concurrent edits to the same file without isolated workspaces.

---

## 2. Mandatory Verification Gates (Before Closing Any Milestone)

1. **Workspace Quality:**
   - `cargo clippy --workspace --all-targets -- -D warnings` (`0` warnings)
   - `cargo test --workspace` (all compiler, runtime, and host tests pass)
2. **RK3326 ARM64 Binary Gates (`libsims_guest.so` & `sims-host.aarch64`):**
   - `.text <= 25.00 MiB` (`26,214,400` B)
   - **`0` LSE instructions** (`llvm-objdump -d` grep `ldadd|ldclr|ldeor|ldset|ldsmax|ldsmin|ldumax|ldumin|swp|cas`)
   - **`GLIBC <= 2.36`** (`objdump -T` / `readelf --version-info`)
   - Strictly **5** `sims_guest_*` exports (`nm -D --defined-only`) and `SIMS_GUEST_ABI_VERSION = 1`
   - `WASMTIME_REFS = 0` on `sims-host.aarch64`; `bash -n` + `0` `\r` on `portmaster/The Sims.sh` & `tools/*.sh`
3. **Correctness & Hardware Parity (`M3`+):**
   - Bit-exact headless `frame_0001.png` (`e848c17f99a398bb03572240354da54212e373d9b629d3a70cc49c9769cbdb79`)
   - `LZ4-v2` warm-boot capture + restore roundtrip with `MP3Decode fb=0` and `0` crashes
4. **Cloud Cost Hygiene:**
   - Always stop `sims-arm64` (`gcloud.cmd compute instances stop sims-arm64 --project=gtasa-arm64 --zone=us-central1-a`) and confirm **`TERMINATED`** before ending a turn or pausing work.

---

## 3. Mandatory Documentation Update Discipline

Update these tracking files **immediately** as work progresses — never let them go stale:

| File | When to Update |
| --- | --- |
| `PROJECT_TRACKER.md` | Every time a milestone/task starts (`DOING`), completes (`DONE`), splits, or hits a blocker (`BLOCKED`), with exact verification evidence. |
| `docs/HANDOFF.md` | At the end of every milestone or before stopping a session (active state, VM status, staged binary SHA-256s, exact next step). |
| `docs/FINDINGS.md` | Whenever you measure toolchain/build/FPS numbers, uncover an x86/LLVM/Cortex-A35 quirk, or run a hardware `sims.log` benchmark. |
| `docs/DECISIONS.md` | Whenever an architectural choice, calling convention detail, PGO/LTO strategy, or ABI contract is decided or revised (add/update an `ADR`). |
| `docs/ARCHITECTURE.md` | Whenever the concrete LLVM IR types, calling convention, checkpointing, or ThinLTO/PGO pipeline changes from the initial spec. |
