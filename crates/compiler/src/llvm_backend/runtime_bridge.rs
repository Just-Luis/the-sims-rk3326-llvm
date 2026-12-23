//! Emits the 5-symbol C ABI runtime bridge (`guest_rt.c`), the C-to-`fastcc` trampoline
//! (`guest_trampoline.ll`), and the linker version script (`sims_guest.ver`).

use crate::llvm_backend::abi;
use crate::llvm_backend::ir::target_header;
use crate::llvm_backend::TargetArch;
use std::fmt::Write as _;

/// Emit `guest_trampoline.ll`: bridges standard C ABI (`GuestCpu *`, `uint8_t *`, `void *fn`)
/// to our Regs-First `fastcc %GuestState` internal calling convention (`ADR-006`).
pub fn emit_trampoline_ll(arch: TargetArch) -> String {
    let mut s = String::with_capacity(2048);
    s.push_str("; C-to-fastcc trampoline for libsims_guest.so (ADR-006)\n");
    s.push_str(target_header(arch));
    s.push('\n');
    s.push_str(abi::GUEST_STATE_TYPE_DEF);
    s.push_str("\n\n");
    s.push_str(
        "declare hidden void @rt_call_indirect(ptr, ptr, i32, i32)\n\n\
         define hidden void @sims_enter_guest_fastcc(ptr noalias %cpu, ptr noalias %mem, ptr %fn_ptr) {\n\
         entry:\n\
           %p0 = getelementptr inbounds i32, ptr %cpu, i64 0\n\
           %p1 = getelementptr inbounds i32, ptr %cpu, i64 1\n\
           %p2 = getelementptr inbounds i32, ptr %cpu, i64 2\n\
           %p3 = getelementptr inbounds i32, ptr %cpu, i64 3\n\
           %p4 = getelementptr inbounds i32, ptr %cpu, i64 4\n\
           %p5 = getelementptr inbounds i32, ptr %cpu, i64 5\n\
           %p6 = getelementptr inbounds i32, ptr %cpu, i64 6\n\
           %p7 = getelementptr inbounds i32, ptr %cpu, i64 7\n\
           %eax = load i32, ptr %p0, align 4\n\
           %ecx = load i32, ptr %p1, align 4\n\
           %edx = load i32, ptr %p2, align 4\n\
           %ebx = load i32, ptr %p3, align 4\n\
           %esp = load i32, ptr %p4, align 4\n\
           %ebp = load i32, ptr %p5, align 4\n\
           %esi = load i32, ptr %p6, align 4\n\
           %edi = load i32, ptr %p7, align 4\n\
           %sp_z = zext i32 %esp to i64\n\
           %bp_z = zext i32 %ebp to i64\n\
           %bp_hi = shl i64 %bp_z, 32\n\
           %sp_bp = or i64 %sp_z, %bp_hi\n\
           %si_z = zext i32 %esi to i64\n\
           %di_z = zext i32 %edi to i64\n\
           %di_hi = shl i64 %di_z, 32\n\
           %si_di = or i64 %si_z, %di_hi\n\
           %ret = call fastcc %GuestState %fn_ptr(i32 %eax, i32 %ecx, i32 %edx, i32 %ebx, i64 %sp_bp, i64 %si_di, ptr %cpu, ptr %mem)\n\
           %r0 = extractvalue %GuestState %ret, 0\n\
           %r1 = extractvalue %GuestState %ret, 1\n\
           %r2 = extractvalue %GuestState %ret, 2\n\
           %r3 = extractvalue %GuestState %ret, 3\n\
           %r45 = extractvalue %GuestState %ret, 4\n\
           %r67 = extractvalue %GuestState %ret, 5\n\
           %r4 = trunc i64 %r45 to i32\n\
           %r5_sh = lshr i64 %r45, 32\n\
           %r5 = trunc i64 %r5_sh to i32\n\
           %r6 = trunc i64 %r67 to i32\n\
           %r7_sh = lshr i64 %r67, 32\n\
           %r7 = trunc i64 %r7_sh to i32\n\
           store i32 %r0, ptr %p0, align 4\n\
           store i32 %r1, ptr %p1, align 4\n\
           store i32 %r2, ptr %p2, align 4\n\
           store i32 %r3, ptr %p3, align 4\n\
           store i32 %r4, ptr %p4, align 4\n\
           store i32 %r5, ptr %p5, align 4\n\
           store i32 %r6, ptr %p6, align 4\n\
           store i32 %r7, ptr %p7, align 4\n\
           ret void\n\
         }\n\n\
         ; Zero-spill fastcc indirect call dispatcher for C++ vtables & function pointers.\n\
         ; On icache hit (99%+), tail-calls the fastcc guest target directly in x0..x7 with 0 GPR spills.\n\
         define hidden fastcc %GuestState @rt_icall_fastcc(i32 %eax, i32 %ecx, i32 %edx, i32 %ebx, i64 %sp_bp, i64 %si_di, ptr noalias %cpu, ptr noalias %mem, i32 %target_va, i32 %call_va) {\n\
         entry:\n\
           %sh1 = lshr i32 %target_va, 2\n\
           %sh2 = lshr i32 %target_va, 12\n\
           %x = xor i32 %sh1, %sh2\n\
           %slot32 = and i32 %x, 1023\n\
           %slot64 = zext i32 %slot32 to i64\n\
           %slot_bytes = shl nuw nsw i64 %slot64, 4\n\
           %slot_off = add nuw nsw i64 %slot_bytes, 168\n\
           %va_ptr = getelementptr inbounds i8, ptr %cpu, i64 %slot_off\n\
           %cached_va = load i32, ptr %va_ptr, align 4\n\
           %va_eq = icmp eq i32 %cached_va, %target_va\n\
           br i1 %va_eq, label %check_fn, label %miss\n\
         check_fn:\n\
           %fn_off = add nuw nsw i64 %slot_off, 8\n\
           %fn_ptr_addr = getelementptr inbounds i8, ptr %cpu, i64 %fn_off\n\
           %fn_ptr = load ptr, ptr %fn_ptr_addr, align 8\n\
           %non_null = icmp ne ptr %fn_ptr, null\n\
           br i1 %non_null, label %hit, label %miss\n\
         hit:\n\
           %res = tail call fastcc %GuestState %fn_ptr(i32 %eax, i32 %ecx, i32 %edx, i32 %ebx, i64 %sp_bp, i64 %si_di, ptr %cpu, ptr %mem)\n\
           ret %GuestState %res\n\
         miss:\n\
           %p0 = getelementptr inbounds i32, ptr %cpu, i64 0\n\
           %p1 = getelementptr inbounds i32, ptr %cpu, i64 1\n\
           %p2 = getelementptr inbounds i32, ptr %cpu, i64 2\n\
           %p3 = getelementptr inbounds i32, ptr %cpu, i64 3\n\
           %p4 = getelementptr inbounds i32, ptr %cpu, i64 4\n\
           %p5 = getelementptr inbounds i32, ptr %cpu, i64 5\n\
           %p6 = getelementptr inbounds i32, ptr %cpu, i64 6\n\
           %p7 = getelementptr inbounds i32, ptr %cpu, i64 7\n\
           %esp_in = trunc i64 %sp_bp to i32\n\
           %ebp_sh = lshr i64 %sp_bp, 32\n\
           %ebp_in = trunc i64 %ebp_sh to i32\n\
           %esi_in = trunc i64 %si_di to i32\n\
           %edi_sh = lshr i64 %si_di, 32\n\
           %edi_in = trunc i64 %edi_sh to i32\n\
           store i32 %eax, ptr %p0, align 4\n\
           store i32 %ecx, ptr %p1, align 4\n\
           store i32 %edx, ptr %p2, align 4\n\
           store i32 %ebx, ptr %p3, align 4\n\
           store i32 %esp_in, ptr %p4, align 4\n\
           store i32 %ebp_in, ptr %p5, align 4\n\
           store i32 %esi_in, ptr %p6, align 4\n\
           store i32 %edi_in, ptr %p7, align 4\n\
           call void @rt_call_indirect(ptr %cpu, ptr %mem, i32 %target_va, i32 %call_va)\n\
           %o0 = load i32, ptr %p0, align 4\n\
           %o1 = load i32, ptr %p1, align 4\n\
           %o2 = load i32, ptr %p2, align 4\n\
           %o3 = load i32, ptr %p3, align 4\n\
           %o4 = load i32, ptr %p4, align 4\n\
           %o5 = load i32, ptr %p5, align 4\n\
           %o6 = load i32, ptr %p6, align 4\n\
           %o7 = load i32, ptr %p7, align 4\n\
           %osp_z = zext i32 %o4 to i64\n\
           %obp_z = zext i32 %o5 to i64\n\
           %obp_hi = shl i64 %obp_z, 32\n\
           %osp_bp = or i64 %osp_z, %obp_hi\n\
           %osi_z = zext i32 %o6 to i64\n\
           %odi_z = zext i32 %o7 to i64\n\
           %odi_hi = shl i64 %odi_z, 32\n\
           %osi_di = or i64 %osi_z, %odi_hi\n\
           %s0 = insertvalue %GuestState undef, i32 %o0, 0\n\
           %s1 = insertvalue %GuestState %s0, i32 %o1, 1\n\
           %s2 = insertvalue %GuestState %s1, i32 %o2, 2\n\
           %s3 = insertvalue %GuestState %s2, i32 %o3, 3\n\
           %s4 = insertvalue %GuestState %s3, i64 %osp_bp, 4\n\
           %s5 = insertvalue %GuestState %s4, i64 %osi_di, 5\n\
           ret %GuestState %s5\n\
         }\n",
    );
    s
}


/// Emit `sims_guest.ver` linker version script enforcing strictly 5 dynamic exports (`ADR-003`).
pub fn emit_version_script() -> String {
    "{\n\
       global:\n\
         sims_guest_abi_version;\n\
         sims_guest_info;\n\
         sims_guest_init;\n\
         sims_guest_run;\n\
         sims_guest_run_at;\n\
       local:\n\
         *;\n\
     };\n"
    .to_string()
}

/// Emit `guest_rt.h`: shared C11 ABI & inline helper header included by `guest_rt.c` and
/// `guest_kernels_b1.c` (zero-FFI Win32 IAT shims + Bucket #1 ARM64 NEON kernels).
pub fn emit_guest_rt_h(checked_memory: bool) -> String {
    let mem_checked = if checked_memory { 1 } else { 0 };
    format!(
        r#"#pragma once
#include <limits.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#ifndef SIMS_MEM_CHECKED
#define SIMS_MEM_CHECKED {mem_checked}
#endif

#define SIMS_EXPORT __attribute__((visibility("default")))
#define SIMS_HIDDEN __attribute__((visibility("hidden")))
#define SIMS_RESTRICT __restrict
#define SIMS_LIKELY(x)   __builtin_expect(!!(x), 1)
#define SIMS_UNLIKELY(x) __builtin_expect(!!(x), 0)

#define SIMS_CS_MIRROR_MAGIC 0x{cs_magic:08x}u
#define SIMS_HOOK_IAT_SHIMS  0x{h_iat:08x}u
#define SIMS_API_BASE        0x{api_base:08x}u

typedef struct GuestCpu GuestCpu;
typedef void (*GuestFnPtr)(GuestCpu *cpu, uint8_t *mem);

typedef struct {{
    uint32_t va;
    uint32_t _pad;
    void *fn_ptr;
}} GuestIndirectCacheSlot;

typedef struct {{
    uint32_t abi_version;
    uint32_t flags;
    void *host_ctx;
    void (*dispatch_import)(void *host_ctx, GuestCpu *cpu, uint8_t *mem, uint32_t iat_index);
    void (*checkpoint)(void *host_ctx, GuestCpu *cpu, uint8_t *mem, uint32_t va);
    void (*cpu_helper)(void *host_ctx, GuestCpu *cpu, uint8_t *mem, uint32_t helper_id);
    void (*trap)(void *host_ctx, GuestCpu *cpu, uint32_t code, uint32_t va);
}} GuestHostCallbacks;

struct GuestCpu {{
    uint32_t regs[16];
    uint32_t fp_control;
    int32_t checkpoint_budget;
    uint32_t abort_flag;
    uint32_t hook_mask;
    double fp_regs[8];
    const GuestHostCallbacks *host;
    uint64_t mem_size;
    uint32_t thread_id;
    uint32_t fpu_dirty;
    GuestIndirectCacheSlot icache[1024];
}};

typedef struct {{
    uint32_t abi_version;
    uint32_t entry_va;
    uint32_t func_count;
    uint32_t command_line_addr;
    uint32_t api_base;
    uint32_t api_end;
    uint32_t iat_count;
    uint32_t hooks_available;
    const char *metadata_json;
    const uint32_t *func_addrs;
}} GuestModuleInfo;

SIMS_HIDDEN void rt_trap(GuestCpu *cpu, uint32_t code, uint32_t va);
SIMS_HIDDEN int rt_host_cpu_helper(GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t helper_id);
SIMS_HIDDEN void rt_ftol(GuestCpu *cpu);

static inline int rt_mem_ok(GuestCpu *cpu, uint32_t addr, uint32_t size) {{
    if (cpu->mem_size != 0ull && ((uint64_t)addr + (uint64_t)size > cpu->mem_size)) {{
        rt_trap(cpu, {trap_oob}u, addr);
        return 0;
    }}
    return 1;
}}

static inline uint32_t mem_r8(GuestCpu *cpu, uint8_t *mem, uint32_t addr) {{
    if (!rt_mem_ok(cpu, addr, 1u)) return 0u;
    return (uint32_t)mem[(uintptr_t)addr];
}}

static inline uint32_t mem_r32(GuestCpu *cpu, uint8_t *mem, uint32_t addr) {{
    if (!rt_mem_ok(cpu, addr, 4u)) return 0u;
    uint32_t v = 0u;
    __builtin_memcpy(&v, mem + (uintptr_t)addr, 4);
    return v;
}}

static inline uint32_t rt_get_pf(uint32_t b) {{
    uint32_t x = (b ^ (b >> 4)) & 0xfu;
    return (0x9669u >> x) & 1u;
}}
"#,
        cs_magic = abi::CS_MIRROR_MAGIC,
        h_iat = abi::SIMS_HOOK_IAT_SHIMS,
        api_base = abi::API_BASE,
        trap_oob = abi::TRAP_MEM_OOB,
    )
}

/// Emit `guest_rt.c`: 5-symbol `libsims_guest.so` C ABI entrypoints, sorted function table,
/// warm-boot mid-function resume table, `icache` indirect dispatch, 16 inline Win32 IAT shims,
/// and hidden runtime callbacks.
pub fn emit_guest_rt_c(
    entry_va: u32,
    sorted_func_vas: &[u32],
    sorted_resume_entries: &[(u32, u32)],
    iat_count: u32,
    hooks_available: u32,
    shim_api_entries: &[(u32, u8)],
    metadata_json: &str,
) -> String {
    let mut s = String::with_capacity(16384 + sorted_func_vas.len() * 48);

    s.push_str(
        "/* Generated by sims-compiler: 5-symbol libsims_guest.so C ABI bridge */\n\
         #include \"guest_rt.h\"\n\
         #include <fenv.h>\n\n",
    );

    // Compile-time ABI layout guards matching crates/native-host/src/guest_abi.rs
    let _ = writeln!(
        s,
        "_Static_assert(sizeof(GuestIndirectCacheSlot) == 16, \"icache slot size\");\n\
         _Static_assert(offsetof(GuestHostCallbacks, host_ctx) == 8, \"host_ctx offset\");\n\
         _Static_assert(sizeof(GuestHostCallbacks) == 48, \"callbacks size\");\n\
         _Static_assert(offsetof(GuestCpu, regs) == {}, \"regs offset\");\n\
         _Static_assert(offsetof(GuestCpu, fp_control) == {}, \"fp_control offset\");\n\
         _Static_assert(offsetof(GuestCpu, checkpoint_budget) == {}, \"budget offset\");\n\
         _Static_assert(offsetof(GuestCpu, abort_flag) == {}, \"abort_flag offset\");\n\
         _Static_assert(offsetof(GuestCpu, hook_mask) == {}, \"hook_mask offset\");\n\
         _Static_assert(offsetof(GuestCpu, fp_regs) == {}, \"fp_regs offset\");\n\
         _Static_assert(offsetof(GuestCpu, host) == {}, \"host offset\");\n\
         _Static_assert(offsetof(GuestCpu, mem_size) == {}, \"mem_size offset\");\n\
         _Static_assert(offsetof(GuestCpu, thread_id) == {}, \"thread_id offset\");\n\
         _Static_assert(offsetof(GuestCpu, fpu_dirty) == {}, \"fpu_dirty offset\");\n\
         _Static_assert(offsetof(GuestCpu, icache) == {}, \"icache offset\");\n\
         _Static_assert(sizeof(GuestCpu) == 168 + 1024 * 16, \"GuestCpu total size\");\n",
        abi::CPU_OFF_REGS,
        abi::CPU_OFF_FP_CONTROL,
        abi::CPU_OFF_CHECKPOINT_BUDGET,
        abi::CPU_OFF_ABORT_FLAG,
        abi::CPU_OFF_HOOK_MASK,
        abi::CPU_OFF_FP_REGS,
        abi::CPU_OFF_HOST,
        abi::CPU_OFF_MEM_SIZE,
        abi::CPU_OFF_THREAD_ID,
        abi::CPU_OFF_FPU_DIRTY,
        abi::CPU_OFF_ICACHE,
    );

    s.push_str("SIMS_HIDDEN extern void sims_enter_guest_fastcc(GuestCpu *cpu, uint8_t *mem, void *fn_ptr);\n\n");

    // Forward declarations for all compiled guest functions (referenced as opaque function pointers)
    for &va in sorted_func_vas {
        let _ = writeln!(s, "SIMS_HIDDEN extern void fn_{va:08x}(void);");
    }
    s.push('\n');

    // Parallel sorted VA & fn_ptr tables for O(log N) lookup
    s.push_str("static const uint32_t g_func_addrs[] = {\n");
    for chunk in sorted_func_vas.chunks(8) {
        s.push_str("    ");
        for &va in chunk {
            let _ = write!(s, "0x{va:08x}u, ");
        }
        s.push('\n');
    }
    if sorted_func_vas.is_empty() {
        s.push_str("    0u\n");
    }
    s.push_str("};\n\n");

    s.push_str("static void *const g_func_ptrs[] = {\n");
    for chunk in sorted_func_vas.chunks(4) {
        s.push_str("    ");
        for &va in chunk {
            let _ = write!(s, "(void *)&fn_{va:08x}, ");
        }
        s.push('\n');
    }
    if sorted_func_vas.is_empty() {
        s.push_str("    NULL\n");
    }
    s.push_str("};\n\n");

    let _ = writeln!(
        s,
        "static const uint32_t g_func_count = {}u;\n",
        sorted_func_vas.len()
    );

    // Sorted warm-boot mid-function resume table: ret_va -> (func_idx << 16) | resume_id
    s.push_str("typedef struct { uint32_t ret_va; uint32_t func_idx_and_resume; } GuestResumeEntry;\n");
    s.push_str("static const GuestResumeEntry g_resume_entries[] = {\n");
    for chunk in sorted_resume_entries.chunks(4) {
        s.push_str("    ");
        for &(ret_va, packed) in chunk {
            let _ = write!(s, "{{ 0x{ret_va:08x}u, 0x{packed:08x}u }}, ");
        }
        s.push('\n');
    }
    if sorted_resume_entries.is_empty() {
        s.push_str("    { 0u, 0u }\n");
    }
    s.push_str("};\n");
    let _ = writeln!(
        s,
        "static const uint32_t g_resume_count = {}u;\n",
        sorted_resume_entries.len()
    );

    // Escaped metadata JSON string literal
    s.push_str("static const char g_metadata_json[] = \"");
    for b in metadata_json.bytes() {
        match b {
            b'\\' => s.push_str("\\\\"),
            b'"' => s.push_str("\\\""),
            b'\n' => s.push_str("\\n"),
            b'\r' => s.push_str("\\r"),
            b'\t' => s.push_str("\\t"),
            0x20..=0x7e => s.push(b as char),
            _ => {
                let _ = write!(s, "\\x{b:02x}");
            }
        }
    }
    s.push_str("\";\n\n");

    let _ = writeln!(
        s,
        "static const GuestModuleInfo g_module_info = {{\n\
             .abi_version = {}u,\n\
             .entry_va = 0x{entry_va:08x}u,\n\
             .func_count = {}u,\n\
             .command_line_addr = 0x{:08x}u,\n\
             .api_base = 0x{:08x}u,\n\
             .api_end = 0x{:08x}u,\n\
             .iat_count = {iat_count}u,\n\
             .hooks_available = 0x{hooks_available:08x}u,\n\
             .metadata_json = g_metadata_json,\n\
             .func_addrs = g_func_addrs,\n\
         }};\n",
        abi::SIMS_GUEST_ABI_VERSION,
        sorted_func_vas.len(),
        abi::COMMAND_LINE_ADDR,
        abi::API_BASE,
        abi::API_END,
    );

    let max_shim_slot = shim_api_entries
        .iter()
        .filter(|&&(va, _)| va >= abi::API_BASE && (va - abi::API_BASE).is_multiple_of(4))
        .map(|&(va, _)| ((va - abi::API_BASE) / 4) as usize + 1)
        .max()
        .unwrap_or(0);
    let mut shim_slot_table = vec![0u8; max_shim_slot];
    for &(va, kind) in shim_api_entries {
        if va >= abi::API_BASE && (va - abi::API_BASE).is_multiple_of(4) {
            let slot = ((va - abi::API_BASE) / 4) as usize;
            shim_slot_table[slot] = kind.saturating_add(1);
        }
    }
    s.push_str("static const uint8_t g_shim_kind_by_slot[] = {\n");
    for chunk in shim_slot_table.chunks(16) {
        s.push_str("    ");
        for &tag in chunk {
            let _ = write!(s, "{tag}u, ");
        }
        s.push('\n');
    }
    if shim_slot_table.is_empty() {
        s.push_str("    0u\n");
    }
    s.push_str("};\n");
    let _ = writeln!(
        s,
        "static const uint32_t g_shim_slot_count = {}u;\n",
        shim_slot_table.len()
    );

    s.push_str(
        "static const GuestHostCallbacks *g_host_callbacks = NULL;\n\n\
         static void *lookup_func_va(uint32_t va) {\n\
             uint32_t lo = 0, hi = g_func_count;\n\
             while (lo < hi) {\n\
                 uint32_t mid = lo + ((hi - lo) >> 1);\n\
                 uint32_t v = g_func_addrs[mid];\n\
                 if (v == va) return g_func_ptrs[mid];\n\
                 if (v < va) lo = mid + 1;\n\
                 else hi = mid;\n\
             }\n\
             return NULL;\n\
         }\n\n",
    );

    // Hidden runtime bridge helpers invoked by LLVM IR shards
    let _ = writeln!(
        s,
        "SIMS_HIDDEN void rt_trap(GuestCpu *cpu, uint32_t code, uint32_t va) {{\n\
              cpu->regs[{}] = va;\n\
              cpu->regs[{}] = 0x{:08x}u;\n\
              cpu->abort_flag = 1u;\n\
              const GuestHostCallbacks *cb = cpu->host ? cpu->host : g_host_callbacks;\n\
              if (cb && cb->trap) {{\n\
                  cb->trap(cb->host_ctx, cpu, code, va);\n\
              }}\n\
          }}\n\n\
          static void rt_checkpoint_slow(GuestCpu *cpu, uint8_t *mem, uint32_t guest_va) {{\n\
              cpu->checkpoint_budget = 4096;\n\
              cpu->regs[{}] = guest_va;\n\
              const GuestHostCallbacks *cb = cpu->host ? cpu->host : g_host_callbacks;\n\
              if (cb && cb->checkpoint) {{\n\
                  cb->checkpoint(cb->host_ctx, cpu, mem, guest_va);\n\
              }}\n\
              if (cpu->abort_flag != 0u) {{\n\
                  cpu->regs[{}] = 0x{:08x}u;\n\
              }}\n\
          }}\n\n\
          static int rt_try_indirect_shim(GuestCpu *cpu, uint8_t *mem, uint32_t api_va);

          SIMS_HIDDEN void rt_dispatch_import(GuestCpu *cpu, uint8_t *mem, uint32_t api_va, uint32_t call_va) {{\n\
              if (rt_try_indirect_shim(cpu, mem, api_va)) return;\n\
              cpu->regs[{}] = call_va;\n\
              cpu->regs[{}] = api_va;\n\
              const GuestHostCallbacks *cb = cpu->host ? cpu->host : g_host_callbacks;\n\
              if (cb && cb->dispatch_import) {{\n\
                  cb->dispatch_import(cb->host_ctx, cpu, mem, api_va);\n\
                  if (cpu->abort_flag == 0u && --cpu->checkpoint_budget <= 0) {{\n\
                      rt_checkpoint_slow(cpu, mem, call_va);\n\
                  }}\n\
              }} else {{\n\
                  rt_trap(cpu, {}u, api_va);\n\
              }}\n\
          }}\n\n\
          SIMS_HIDDEN int rt_host_cpu_helper(GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t helper_id) {{\n\
              const GuestHostCallbacks *cb = cpu->host ? cpu->host : g_host_callbacks;\n\
              if (!cb || !cb->cpu_helper) return 0;\n\
              cb->cpu_helper(cb->host_ctx, cpu, mem, helper_id);\n\
              return 1;\n\
          }}\n\n\
          SIMS_HIDDEN void rt_ftol(GuestCpu *cpu) {{\n\
              double x = cpu->fp_regs[cpu->regs[9] & 7u];\n\
              double t = trunc(x);\n\
              cpu->regs[10] &= ~0x0200u;\n\
              int64_t val;\n\
              if (t >= -9223372036854775808.0 && t < 9223372036854775808.0) {{\n\
                  if (x != t) cpu->regs[10] |= 0x20u;\n\
                  val = (int64_t)t;\n\
              }} else {{\n\
                  cpu->regs[10] |= 1u;\n\
                  val = INT64_MIN;\n\
              }}\n\
              cpu->regs[0] = (uint32_t)(uint64_t)val;\n\
              cpu->regs[2] = (uint32_t)((uint64_t)val >> 32);\n\
              cpu->regs[9] = (cpu->regs[9] + 1u) & 7u;\n\
          }}\n\n\
          SIMS_HIDDEN void rt_cpu_helper(GuestCpu *cpu, uint8_t *mem, uint32_t helper_id) {{",
        abi::TRAP_VA,
        abi::ACTUAL_RETURN,
        abi::ACTUAL_RETURN_UNWIND,
        abi::TRAP_VA,
        abi::ACTUAL_RETURN,
        abi::ACTUAL_RETURN_UNWIND,
        abi::TRAP_VA,
        abi::CALL_TARGET,
        abi::TRAP_UNRESOLVED_CALL,
    );

    let _ = writeln!(
        s,
        "     if (helper_id >= 1u && helper_id <= 8u) {{\n\
              uint32_t s0 = cpu->regs[9] & 7u;\n\
              uint32_t s1 = (cpu->regs[9] + 1u) & 7u;\n\
              double x = cpu->fp_regs[s0];\n\
              double y = cpu->fp_regs[s1];\n\
              cpu->fpu_dirty = 1u;\n\
              switch (helper_id) {{\n\
              case 1u:\n\
                  cpu->fp_regs[s1] = atan2(y, x);\n\
                  cpu->regs[9] = s1;\n\
                  return;\n\
              case 2u: {{\n\
                  cpu->fp_regs[s0] = tan(x);\n\
                  uint32_t np = (cpu->regs[9] + 7u) & 7u;\n\
                  cpu->regs[9] = np;\n\
                  cpu->fp_regs[np] = 1.0;\n\
                  return;\n\
              }}\n\
              case 3u:\n\
                  cpu->fp_regs[s1] = y * log2(x);\n\
                  cpu->regs[9] = s1;\n\
                  return;\n\
              case 4u:\n\
                  cpu->fp_regs[s0] = expm1(x * 0.693147180559945309417232121458176568);\n\
                  return;\n\
              case 5u:\n\
                  cpu->fp_regs[s1] = y * log1p(x) * 1.44269504088896340735992468100189214;\n\
                  cpu->regs[9] = s1;\n\
                  return;\n\
              case 6u:\n\
                  cpu->fp_regs[s0] = sin(x);\n\
                  return;\n\
              case 7u:\n\
                  cpu->fp_regs[s0] = cos(x);\n\
                  return;\n\
              case 8u: {{\n\
                  cpu->fp_regs[s0] = sin(x);\n\
                  uint32_t np = (cpu->regs[9] + 7u) & 7u;\n\
                  cpu->regs[9] = np;\n\
                  cpu->fp_regs[np] = cos(x);\n\
                  return;\n\
              }}\n\
              }}\n\
          }}\n\
          const GuestHostCallbacks *cb = cpu->host ? cpu->host : g_host_callbacks;\n\
          if (cb && cb->cpu_helper) {{\n\
              cb->cpu_helper(cb->host_ctx, cpu, mem, helper_id);\n\
              return;\n\
          }}\n\
          if (helper_id == 10u) {{\n\
              uint32_t leaf = cpu->regs[0];\n\
              if (leaf == 0u) {{\n\
                  cpu->regs[0] = 1u;\n\
                  cpu->regs[3] = 0x68747541u; /* Auth */\n\
                  cpu->regs[2] = 0x69746e65u; /* enti */\n\
                  cpu->regs[1] = 0x444d4163u; /* cAMD */\n\
              }} else if (leaf == 1u) {{\n\
                  cpu->regs[0] = 0x633u;\n\
                  cpu->regs[3] = 0u;\n\
                  cpu->regs[1] = 0u;\n\
                  cpu->regs[2] = (1u << 0) | (1u << 4);\n\
              }} else {{\n\
                  cpu->regs[0] = 0u;\n\
                  cpu->regs[1] = 0u;\n\
                  cpu->regs[2] = 0u;\n\
                  cpu->regs[3] = 0u;\n\
              }}\n\
              return;\n\
          }}\n\
          rt_trap(cpu, {}u, helper_id);\n\
      }}\n\n\
      static inline uint32_t rt_fpu_sw_val(const GuestCpu *cpu) {{\n\
          return (cpu->regs[10] & 0xc7ffu) | ((cpu->regs[9] & 7u) << 11);\n\
      }}\n\n\
      SIMS_HIDDEN double rt_round_ctrl(double v, uint32_t fp_control) {{\n\
          switch (fp_control & 0x0c00u) {{\n\
          case 0x0400u: return floor(v);\n\
          case 0x0800u: return ceil(v);\n\
          case 0x0c00u: return trunc(v);\n\
          default:      return rint(v);\n\
          }}\n\
      }}\n\n\
      SIMS_HIDDEN void rt_fist_store16(GuestCpu *cpu, uint8_t *mem, uint32_t addr) {{\n\
          if (!rt_mem_ok(cpu, addr, 2u)) return;\n\
          double r = rt_round_ctrl(cpu->fp_regs[cpu->regs[9] & 7u], cpu->fp_control);\n\
          int16_t out;\n\
          if (r >= -32768.0 && r < 32768.0) {{\n\
              out = (int16_t)r;\n\
          }} else {{\n\
              cpu->regs[10] |= 1u;\n\
              out = INT16_MIN;\n\
          }}\n\
          memcpy(mem + (uintptr_t)addr, &out, 2);\n\
      }}\n\n\
      SIMS_HIDDEN void rt_fist_store32(GuestCpu *cpu, uint8_t *mem, uint32_t addr) {{\n\
          if (!rt_mem_ok(cpu, addr, 4u)) return;\n\
          double r = rt_round_ctrl(cpu->fp_regs[cpu->regs[9] & 7u], cpu->fp_control);\n\
          int32_t out;\n\
          if (r >= -2147483648.0 && r < 2147483648.0) {{\n\
              out = (int32_t)r;\n\
          }} else {{\n\
              cpu->regs[10] |= 1u;\n\
              out = INT32_MIN;\n\
          }}\n\
          memcpy(mem + (uintptr_t)addr, &out, 4);\n\
      }}\n\n\
      SIMS_HIDDEN void rt_fist_store64(GuestCpu *cpu, uint8_t *mem, uint32_t addr) {{\n\
          if (!rt_mem_ok(cpu, addr, 8u)) return;\n\
          double r = rt_round_ctrl(cpu->fp_regs[cpu->regs[9] & 7u], cpu->fp_control);\n\
          int64_t out;\n\
          if (r >= -9223372036854775808.0 && r < 9223372036854775808.0) {{\n\
              out = (int64_t)r;\n\
          }} else {{\n\
              cpu->regs[10] |= 1u;\n\
              out = INT64_MIN;\n\
          }}\n\
          memcpy(mem + (uintptr_t)addr, &out, 8);\n\
      }}\n\n\
      static uint64_t rt_round_u64_shift(uint64_t full, uint32_t shift) {{\n\
          uint64_t q = full >> shift;\n\
          uint64_t mask = (1ULL << shift) - 1ULL;\n\
          uint64_t rem = full & mask;\n\
          uint64_t half = 1ULL << (shift - 1u);\n\
          if (rem > half || (rem == half && (q & 1ULL))) q += 1ULL;\n\
          return q;\n\
      }}\n\n\
      SIMS_HIDDEN double rt_m80_load(GuestCpu *cpu, uint8_t *mem, uint32_t addr) {{\n\
          if (!rt_mem_ok(cpu, addr, 10u)) return 0.0;\n\
          uint64_t full = 0ULL;\n\
          uint16_t top16 = 0u;\n\
          memcpy(&full, mem + (uintptr_t)addr, 8);\n\
          memcpy(&top16, mem + (uintptr_t)(addr + 8u), 2);\n\
          uint32_t exp = (uint32_t)(top16 & 0x7fffu);\n\
          uint64_t sign = (uint64_t)(top16 >> 15) << 63;\n\
          uint64_t mag;\n\
          if (exp == 0u) {{\n\
              mag = 0ULL;\n\
          }} else if (exp == 0x7fffu) {{\n\
              mag = (full == (1ULL << 63)) ? 0x7ff0000000000000ULL : 0x7ff8000000000000ULL;\n\
          }} else if ((full >> 63) == 0ULL) {{\n\
              mag = 0x7ff8000000000000ULL;\n\
          }} else if (exp >= 17407u) {{\n\
              mag = 0x7ff0000000000000ULL;\n\
          }} else if (exp >= 15361u) {{\n\
              mag = ((uint64_t)(exp - 15361u) << 52) + rt_round_u64_shift(full, 11u);\n\
          }} else if (exp >= 15309u) {{\n\
              mag = rt_round_u64_shift(full, 15372u - exp);\n\
          }} else if (exp == 15308u) {{\n\
              mag = (full > (1ULL << 63)) ? 1ULL : 0ULL;\n\
          }} else {{\n\
              mag = 0ULL;\n\
          }}\n\
          uint64_t bits = mag | sign;\n\
          double out = 0.0;\n\
          memcpy(&out, &bits, 8);\n\
          return out;\n\
      }}\n\n\
      SIMS_HIDDEN void rt_m80_store(GuestCpu *cpu, uint8_t *mem, uint32_t addr, double v) {{\n\
          if (!rt_mem_ok(cpu, addr, 10u)) return;\n\
          uint64_t bits = 0ULL;\n\
          memcpy(&bits, &v, 8);\n\
          uint32_t exp11 = (uint32_t)((bits >> 52) & 0x7ffu);\n\
          uint64_t frac = bits & 0x000fffffffffffffULL;\n\
          uint32_t clz = (frac == 0ULL) ? 64u : (uint32_t)__builtin_clzll(frac);\n\
          uint64_t mantissa;\n\
          uint64_t exp15;\n\
          if (exp11 == 0u) {{\n\
              mantissa = (frac == 0ULL) ? 0ULL : (frac << clz);\n\
              exp15 = (frac == 0ULL) ? 0ULL : (uint64_t)(15372u - clz);\n\
          }} else {{\n\
              mantissa = (frac << 11) | (1ULL << 63);\n\
              exp15 = (exp11 == 0x7ffu) ? 0x7fffULL : (uint64_t)(exp11 + 15360u);\n\
          }}\n\
          uint16_t top = (uint16_t)(exp15 | (((bits >> 63) & 1ULL) << 15));\n\
          memcpy(mem + (uintptr_t)addr, &mantissa, 8);\n\
          memcpy(mem + (uintptr_t)(addr + 8u), &top, 2);\n\
      }}\n\n\
      SIMS_HIDDEN void rt_fnsave(GuestCpu *cpu, uint8_t *mem, uint32_t addr) {{\n\
          if (!rt_mem_ok(cpu, addr, 108u)) return;\n\
          uint16_t cw = (uint16_t)cpu->fp_control;\n\
          uint16_t sw = (uint16_t)rt_fpu_sw_val(cpu);\n\
          uint16_t tag = 0xffffu;\n\
          uint32_t zero = 0u;\n\
          memcpy(mem + (uintptr_t)addr, &cw, 2);\n\
          memcpy(mem + (uintptr_t)(addr + 4u), &sw, 2);\n\
          memcpy(mem + (uintptr_t)(addr + 8u), &tag, 2);\n\
          for (uint32_t off = 12u; off < 28u; off += 4u) {{\n\
              memcpy(mem + (uintptr_t)(addr + off), &zero, 4);\n\
          }}\n\
          for (uint32_t j = 0u; j < 8u; j++) {{\n\
              uint32_t slot = (cpu->regs[9] + ((8u - j) & 7u)) & 7u;\n\
              rt_m80_store(cpu, mem, addr + 28u + 10u * j, cpu->fp_regs[slot]);\n\
          }}\n\
          cpu->regs[9] = 0u;\n\
          cpu->regs[10] = 0u;\n\
          cpu->fp_control = 0x{:04x}u;\n\
      }}\n\n\
      SIMS_HIDDEN void rt_frstor(GuestCpu *cpu, uint8_t *mem, uint32_t addr) {{\n\
          if (!rt_mem_ok(cpu, addr, 108u)) return;\n\
          uint16_t cw = 0u, sw = 0u;\n\
          memcpy(&cw, mem + (uintptr_t)addr, 2);\n\
          memcpy(&sw, mem + (uintptr_t)(addr + 4u), 2);\n\
          cpu->fp_control = (uint32_t)cw;\n\
          cpu->regs[10] = (uint32_t)sw & 0xc7ffu;\n\
          cpu->regs[9] = ((uint32_t)sw >> 11) & 7u;\n\
          for (uint32_t j = 0u; j < 8u; j++) {{\n\
              uint32_t slot = (cpu->regs[9] + ((8u - j) & 7u)) & 7u;\n\
              cpu->fp_regs[slot] = rt_m80_load(cpu, mem, addr + 28u + 10u * j);\n\
          }}\n\
          cpu->fpu_dirty = 1u;\n\
      }}\n\n\
      SIMS_HIDDEN void rt_fnstenv(GuestCpu *cpu, uint8_t *mem, uint32_t addr) {{\n\
          if (!rt_mem_ok(cpu, addr, 28u)) return;\n\
          uint16_t cw = (uint16_t)cpu->fp_control;\n\
          uint16_t sw = (uint16_t)rt_fpu_sw_val(cpu);\n\
          memcpy(mem + (uintptr_t)addr, &cw, 2);\n\
          memcpy(mem + (uintptr_t)(addr + 4u), &sw, 2);\n\
      }}\n\n\
      SIMS_HIDDEN void rt_fldenv(GuestCpu *cpu, uint8_t *mem, uint32_t addr) {{\n\
          if (!rt_mem_ok(cpu, addr, 28u)) return;\n\
          uint16_t cw = 0u, sw = 0u;\n\
          memcpy(&cw, mem + (uintptr_t)addr, 2);\n\
          memcpy(&sw, mem + (uintptr_t)(addr + 4u), 2);\n\
          cpu->fp_control = (uint32_t)cw;\n\
          cpu->regs[10] = (uint32_t)sw & 0xc7ffu;\n\
          cpu->regs[9] = ((uint32_t)sw >> 11) & 7u;\n\
      }}\n\n\
      SIMS_HIDDEN void rt_fxam(GuestCpu *cpu) {{\n\
          double v = cpu->fp_regs[cpu->regs[9] & 7u];\n\
          uint64_t bits = 0ULL;\n\
          memcpy(&bits, &v, 8);\n\
          cpu->regs[10] &= ~0x4700u;\n\
          cpu->regs[10] |= (uint32_t)((bits >> 54) & 0x0200ULL);\n\
          if ((bits & 0x7fffffffffffffffULL) == 0ULL) {{\n\
              cpu->regs[10] |= 0x4000u;\n\
          }} else if ((bits & 0x7ff0000000000000ULL) == 0x7ff0000000000000ULL) {{\n\
              if ((bits & 0x000fffffffffffffULL) == 0ULL) cpu->regs[10] |= 0x0500u;\n\
              else cpu->regs[10] |= 0x0100u;\n\
          }} else {{\n\
              cpu->regs[10] |= 0x0400u;\n\
          }}\n\
      }}\n\n\
      SIMS_HIDDEN void rt_fprem(GuestCpu *cpu, int32_t nearest) {{\n\
          uint32_t s0 = cpu->regs[9] & 7u;\n\
          uint32_t s1 = (cpu->regs[9] + 1u) & 7u;\n\
          double st0 = cpu->fp_regs[s0];\n\
          double st1 = cpu->fp_regs[s1];\n\
          double safe_div = (st1 == 0.0) ? 1.0 : st1;\n\
          double ratio = st0 / safe_div;\n\
          double q = nearest ? rint(ratio) : trunc(ratio);\n\
          double r = st0 - st1 * q;\n\
          int big = (ratio >= 9.223372036854776e18);\n\
          cpu->regs[10] = big ? 0x0400u : 0u;\n\
          cpu->fp_regs[s0] = big ? st0 : r;\n\
          cpu->fpu_dirty = 1u;\n\
      }}\n\n\
      SIMS_HIDDEN void rt_fscale(GuestCpu *cpu) {{\n\
          uint32_t s0 = cpu->regs[9] & 7u;\n\
          uint32_t s1 = (cpu->regs[9] + 1u) & 7u;\n\
          double st0 = cpu->fp_regs[s0];\n\
          double st1 = cpu->fp_regs[s1];\n\
          cpu->fpu_dirty = 1u;\n\
          if (isnan(st0) || isnan(st1)) {{\n\
              uint64_t nan_bits = 0x7ff8000000000000ULL;\n\
              double nanv = 0.0;\n\
              memcpy(&nanv, &nan_bits, 8);\n\
              cpu->fp_regs[s0] = nanv;\n\
              return;\n\
          }}\n\
          double clamped = st1 > 2100.0 ? 2100.0 : (st1 < -2100.0 ? -2100.0 : st1);\n\
          int64_t k = (int64_t)clamped;\n\
          uint64_t bits = 0ULL;\n\
          memcpy(&bits, &st0, 8);\n\
          uint64_t sign = bits & 0x8000000000000000ULL;\n\
          int64_t new_exp = (int64_t)((bits >> 52) & 0x7ffu) + k;\n\
          uint64_t res;\n\
          if (new_exp >= 0x7ff) res = 0x7ff0000000000000ULL | sign;\n\
          else if (new_exp <= 0) res = sign;\n\
          else res = (bits & 0x800fffffffffffffULL) | ((uint64_t)new_exp << 52);\n\
          double out = 0.0;\n\
          memcpy(&out, &res, 8);\n\
          cpu->fp_regs[s0] = out;\n\
      }}\n\n\
      SIMS_HIDDEN void rt_call_indirect(GuestCpu *cpu, uint8_t *mem, uint32_t target_va, uint32_t call_va) {{\n\
          cpu->regs[{}] = call_va;\n\
          cpu->regs[{}] = target_va;\n\
          if (target_va >= 0x{:08x}u && target_va < 0x{:08x}u) {{\n\
              rt_dispatch_import(cpu, mem, target_va, call_va);\n\
              return;\n\
          }}\n\
          uint32_t slot = ((target_va >> 2) ^ (target_va >> 12)) & 1023u;\n\
          void *fn = NULL;\n\
          if (cpu->icache[slot].va == target_va && cpu->icache[slot].fn_ptr != NULL) {{\n\
              fn = cpu->icache[slot].fn_ptr;\n\
          }} else {{\n\
              fn = lookup_func_va(target_va);\n\
              if (fn != NULL) {{\n\
                  cpu->icache[slot].va = target_va;\n\
                  cpu->icache[slot].fn_ptr = fn;\n\
              }}\n\
          }}\n\
          if (fn == NULL) {{\n\
              rt_trap(cpu, {}u, call_va);\n\
              return;\n\
          }}\n\
          sims_enter_guest_fastcc(cpu, mem, fn);\n\
      }}\n",
        abi::TRAP_UNKNOWN_HELPER,
        abi::CONTROL_WORD_INIT,
        abi::TRAP_VA,
        abi::CALL_TARGET,
        abi::API_BASE,
        abi::API_END,
        abi::TRAP_UNRESOLVED_CALL,
    );

    s.push_str(INLINE_IAT_SHIMS_C);

    // Strictly 5 exported C ABI symbols
    let _ = writeln!(
        s,
        "SIMS_EXPORT uint32_t sims_guest_abi_version(void) {{\n\
              return {}u;\n\
          }}\n\n\
          SIMS_EXPORT const GuestModuleInfo *sims_guest_info(void) {{\n\
              return &g_module_info;\n\
          }}\n\n\
          SIMS_EXPORT int32_t sims_guest_init(const GuestHostCallbacks *callbacks) {{\n\
              if (!callbacks || callbacks->abi_version != {}u) {{\n\
                  return -1;\n\
              }}\n\
              g_host_callbacks = callbacks;\n\
              fesetround(FE_TONEAREST);\n\
              return 0;\n\
          }}\n\n\
          SIMS_EXPORT void sims_guest_run_at(GuestCpu *cpu, uint8_t *mem, uint32_t va) {{\n\
              if (!cpu || !mem) return;\n\
              if (!cpu->host) cpu->host = g_host_callbacks;\n\
              if (cpu->checkpoint_budget <= 0) cpu->checkpoint_budget = 4096;\n\
              if (cpu->regs[{}] == 0x{:08x}u) {{\n\
                  cpu->regs[{}] = 0u;\n\
                  uint32_t lo = 0u, hi = g_resume_count;\n\
                  while (lo < hi) {{\n\
                      uint32_t mid = lo + ((hi - lo) >> 1);\n\
                      if (g_resume_entries[mid].ret_va < va) lo = mid + 1u;\n\
                      else hi = mid;\n\
                  }}\n\
                  if (lo < g_resume_count && g_resume_entries[lo].ret_va == va) {{\n\
                      uint32_t packed = g_resume_entries[lo].func_idx_and_resume;\n\
                      uint32_t func_idx = packed >> 16;\n\
                      uint32_t resume_id = packed & 0xffffu;\n\
                      if (func_idx < g_func_count) {{\n\
                          cpu->regs[{}] = resume_id;\n\
                          sims_enter_guest_fastcc(cpu, mem, g_func_ptrs[func_idx]);\n\
                          return;\n\
                      }}\n\
                  }}\n\
              }}\n\
              rt_call_indirect(cpu, mem, va, va);\n\
          }}\n\n\
          SIMS_EXPORT void sims_guest_run(GuestCpu *cpu, uint8_t *mem, uint32_t entry_va) {{\n\
              if (!cpu || !mem) return;\n\
              if (!cpu->host) cpu->host = g_host_callbacks;\n\
              cpu->regs[{}] = 0u;\n\
              cpu->regs[{}] = 0x{:08x}u;\n\
              uint32_t sp = cpu->regs[4];\n\
              const uint32_t args[5] = {{ 0u, 0x00400000u, 0u, 0x{:08x}u, 10u }};\n\
              for (int i = 4; i >= 0; i--) {{\n\
                  sp -= 4u;\n\
                  if (!rt_mem_ok(cpu, sp, 4u)) return;\n\
                  memcpy(mem + (uintptr_t)sp, &args[i], 4);\n\
              }}\n\
              cpu->regs[4] = sp;\n\
              sims_guest_run_at(cpu, mem, entry_va);\n\
          }}\n",
        abi::SIMS_GUEST_ABI_VERSION,
        abi::SIMS_GUEST_ABI_VERSION,
        abi::RESUME_NEXT,
        abi::SIMS_RESUME_RESOLVE_VA,
        abi::RESUME_NEXT,
        abi::RESUME_NEXT,
        abi::RESUME_NEXT,
        abi::ACTUAL_RETURN,
        abi::ACTUAL_RETURN_NONE,
        abi::COMMAND_LINE_ADDR,
    );

    s
}

const INLINE_IAT_SHIMS_C: &str = r#"
/* ============================================================================
 * 16 Zero-FFI Win32 IAT Leaf Shims (Bucket 1A: 9 user32 Rect*, 5 kernel32
 * Interlocked*, 2 kernel32 CriticalSection via guest-RAM CS_MIRROR_MAGIC).
 * Strictly 0 LSE instructions (cooperative single-thread turn execution).
 * ============================================================================ */

static inline int shim_ptr_ok(const GuestCpu *cpu, uint32_t p, uint32_t len) {
    if (p < 0x10000u || p >= 0xffffff00u) return 0;
    return cpu->mem_size == 0ull || ((uint64_t)p + (uint64_t)len <= cpu->mem_size);
}

static inline int shim_ptr4_ok(const GuestCpu *cpu, uint32_t p, uint32_t len) {
    return ((p & 3u) == 0u) && shim_ptr_ok(cpu, p, len);
}

static inline uint32_t shim_r32(const uint8_t *mem, uint32_t addr) {
    uint32_t v; __builtin_memcpy(&v, mem + (uintptr_t)addr, 4); return v;
}

static inline void shim_w32(uint8_t *mem, uint32_t addr, uint32_t v) {
    __builtin_memcpy(mem + (uintptr_t)addr, &v, 4);
}

static inline int shim_try_offset_rect(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 12u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (p == 0u) { *out = 0u; return 1; }
    if (!shim_ptr_ok(cpu, p, 16u)) return 0;
    uint32_t dx = shim_r32(mem, arg_sp + 4u);
    uint32_t dy = shim_r32(mem, arg_sp + 8u);
    shim_w32(mem, p,      shim_r32(mem, p)      + dx);
    shim_w32(mem, p + 4u, shim_r32(mem, p + 4u) + dy);
    shim_w32(mem, p + 8u, shim_r32(mem, p + 8u) + dx);
    shim_w32(mem, p + 12u,shim_r32(mem, p + 12u)+ dy);
    *out = 1u; return 1;
}

static inline int shim_try_inflate_rect(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 12u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (p == 0u) { *out = 0u; return 1; }
    if (!shim_ptr_ok(cpu, p, 16u)) return 0;
    uint32_t dx = shim_r32(mem, arg_sp + 4u);
    uint32_t dy = shim_r32(mem, arg_sp + 8u);
    shim_w32(mem, p,      shim_r32(mem, p)      - dx);
    shim_w32(mem, p + 4u, shim_r32(mem, p + 4u) - dy);
    shim_w32(mem, p + 8u, shim_r32(mem, p + 8u) + dx);
    shim_w32(mem, p + 12u,shim_r32(mem, p + 12u)+ dy);
    *out = 1u; return 1;
}

static inline int shim_try_set_rect(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 20u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (p == 0u) { *out = 0u; return 1; }
    if (!shim_ptr_ok(cpu, p, 16u)) return 0;
    shim_w32(mem, p,      shim_r32(mem, arg_sp + 4u));
    shim_w32(mem, p + 4u, shim_r32(mem, arg_sp + 8u));
    shim_w32(mem, p + 8u, shim_r32(mem, arg_sp + 12u));
    shim_w32(mem, p + 12u,shim_r32(mem, arg_sp + 16u));
    *out = 1u; return 1;
}

static inline int shim_try_set_rect_empty(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 4u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (p == 0u) { *out = 0u; return 1; }
    if (!shim_ptr_ok(cpu, p, 16u)) return 0;
    memset(mem + (uintptr_t)p, 0, 16);
    *out = 1u; return 1;
}

static inline int shim_try_copy_rect(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 8u)) return 0;
    uint32_t dst = shim_r32(mem, arg_sp);
    uint32_t src = shim_r32(mem, arg_sp + 4u);
    if (dst == 0u || src == 0u) { *out = 0u; return 1; }
    if (!shim_ptr_ok(cpu, dst, 16u) || !shim_ptr_ok(cpu, src, 16u)) return 0;
    memmove(mem + (uintptr_t)dst, mem + (uintptr_t)src, 16);
    *out = 1u; return 1;
}

static inline int shim_try_intersect_rect(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 12u)) return 0;
    uint32_t dst = shim_r32(mem, arg_sp);
    uint32_t s1  = shim_r32(mem, arg_sp + 4u);
    uint32_t s2  = shim_r32(mem, arg_sp + 8u);
    if (dst == 0u || s1 == 0u || s2 == 0u) { *out = 0u; return 1; }
    if (!shim_ptr_ok(cpu, dst, 16u) || !shim_ptr_ok(cpu, s1, 16u) || !shim_ptr_ok(cpu, s2, 16u)) return 0;
    int32_t l1 = (int32_t)shim_r32(mem, s1),      t1 = (int32_t)shim_r32(mem, s1 + 4u);
    int32_t r1 = (int32_t)shim_r32(mem, s1 + 8u), b1 = (int32_t)shim_r32(mem, s1 + 12u);
    int32_t l2 = (int32_t)shim_r32(mem, s2),      t2 = (int32_t)shim_r32(mem, s2 + 4u);
    int32_t r2 = (int32_t)shim_r32(mem, s2 + 8u), b2 = (int32_t)shim_r32(mem, s2 + 12u);
    int32_t l = (l1 > l2) ? l1 : l2;
    int32_t t = (t1 > t2) ? t1 : t2;
    int32_t r = (r1 < r2) ? r1 : r2;
    int32_t b = (b1 < b2) ? b1 : b2;
    if (l < r && t < b) {
        shim_w32(mem, dst,      (uint32_t)l);
        shim_w32(mem, dst + 4u, (uint32_t)t);
        shim_w32(mem, dst + 8u, (uint32_t)r);
        shim_w32(mem, dst + 12u,(uint32_t)b);
        *out = 1u;
    } else {
        memset(mem + (uintptr_t)dst, 0, 16);
        *out = 0u;
    }
    return 1;
}

static inline int shim_try_union_rect(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 12u)) return 0;
    uint32_t dst = shim_r32(mem, arg_sp);
    uint32_t s1  = shim_r32(mem, arg_sp + 4u);
    uint32_t s2  = shim_r32(mem, arg_sp + 8u);
    if (dst == 0u || s1 == 0u || s2 == 0u) { *out = 0u; return 1; }
    if (!shim_ptr_ok(cpu, dst, 16u) || !shim_ptr_ok(cpu, s1, 16u) || !shim_ptr_ok(cpu, s2, 16u)) return 0;
    int32_t l1 = (int32_t)shim_r32(mem, s1),      t1 = (int32_t)shim_r32(mem, s1 + 4u);
    int32_t r1 = (int32_t)shim_r32(mem, s1 + 8u), b1 = (int32_t)shim_r32(mem, s1 + 12u);
    int32_t l2 = (int32_t)shim_r32(mem, s2),      t2 = (int32_t)shim_r32(mem, s2 + 4u);
    int32_t r2 = (int32_t)shim_r32(mem, s2 + 8u), b2 = (int32_t)shim_r32(mem, s2 + 12u);
    int e1 = (l1 >= r1 || t1 >= b1);
    int e2 = (l2 >= r2 || t2 >= b2);
    int32_t l, t, r, b;
    if (e1 && e2) { l = t = r = b = 0; }
    else if (e1)  { l = l2; t = t2; r = r2; b = b2; }
    else if (e2)  { l = l1; t = t1; r = r1; b = b1; }
    else {
        l = (l1 < l2) ? l1 : l2;
        t = (t1 < t2) ? t1 : t2;
        r = (r1 > r2) ? r1 : r2;
        b = (b1 > b2) ? b1 : b2;
    }
    if (l < r && t < b) {
        shim_w32(mem, dst,      (uint32_t)l);
        shim_w32(mem, dst + 4u, (uint32_t)t);
        shim_w32(mem, dst + 8u, (uint32_t)r);
        shim_w32(mem, dst + 12u,(uint32_t)b);
        *out = 1u;
    } else {
        memset(mem + (uintptr_t)dst, 0, 16);
        *out = 0u;
    }
    return 1;
}

static inline int shim_try_is_rect_empty(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 4u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (p == 0u) { *out = 1u; return 1; }
    if (!shim_ptr_ok(cpu, p, 16u)) return 0;
    int32_t l = (int32_t)shim_r32(mem, p),      t = (int32_t)shim_r32(mem, p + 4u);
    int32_t r = (int32_t)shim_r32(mem, p + 8u), b = (int32_t)shim_r32(mem, p + 12u);
    *out = (l >= r || t >= b) ? 1u : 0u;
    return 1;
}

static inline int shim_try_pt_in_rect(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 12u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (p == 0u) { *out = 0u; return 1; }
    if (!shim_ptr_ok(cpu, p, 16u)) return 0;
    int32_t x = (int32_t)shim_r32(mem, arg_sp + 4u);
    int32_t y = (int32_t)shim_r32(mem, arg_sp + 8u);
    int32_t l = (int32_t)shim_r32(mem, p),      t = (int32_t)shim_r32(mem, p + 4u);
    int32_t r = (int32_t)shim_r32(mem, p + 8u), b = (int32_t)shim_r32(mem, p + 12u);
    *out = (x >= l && x < r && y >= t && y < b) ? 1u : 0u;
    return 1;
}

static inline int shim_try_interlocked_inc(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 4u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (!shim_ptr4_ok(cpu, p, 4u)) return 0;
    uint32_t v = shim_r32(mem, p) + 1u;
    shim_w32(mem, p, v);
    *out = v; return 1;
}

static inline int shim_try_interlocked_dec(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 4u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (!shim_ptr4_ok(cpu, p, 4u)) return 0;
    uint32_t v = shim_r32(mem, p) - 1u;
    shim_w32(mem, p, v);
    *out = v; return 1;
}

static inline int shim_try_interlocked_xchg(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 8u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (!shim_ptr4_ok(cpu, p, 4u)) return 0;
    uint32_t prev = shim_r32(mem, p);
    shim_w32(mem, p, shim_r32(mem, arg_sp + 4u));
    *out = prev; return 1;
}

static inline int shim_try_interlocked_xadd(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 8u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (!shim_ptr4_ok(cpu, p, 4u)) return 0;
    uint32_t prev = shim_r32(mem, p);
    shim_w32(mem, p, prev + shim_r32(mem, arg_sp + 4u));
    *out = prev; return 1;
}

static inline int shim_try_interlocked_cmpxchg(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 12u)) return 0;
    uint32_t p = shim_r32(mem, arg_sp);
    if (!shim_ptr4_ok(cpu, p, 4u)) return 0;
    uint32_t prev = shim_r32(mem, p);
    if (prev == shim_r32(mem, arg_sp + 8u)) {
        shim_w32(mem, p, shim_r32(mem, arg_sp + 4u));
    }
    *out = prev; return 1;
}

static inline int shim_try_enter_cs(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 4u)) return 0;
    uint32_t cs = shim_r32(mem, arg_sp);
    if (!shim_ptr4_ok(cpu, cs, 24u)) return 0;
    if (SIMS_UNLIKELY(shim_r32(mem, cs + 12u) != SIMS_CS_MIRROR_MAGIC)) return 0;
    uint32_t teb = cpu->regs[15];
    if (!shim_ptr4_ok(cpu, teb + 0x24u, 4u)) return 0;
    uint32_t tid = shim_r32(mem, teb + 0x24u);
    if (SIMS_UNLIKELY(tid == 0u)) return 0;
    uint32_t owner = shim_r32(mem, cs);
    uint32_t depth = shim_r32(mem, cs + 4u);
    if (owner == 0u) {
        if (SIMS_LIKELY(depth == 0u && shim_r32(mem, cs + 8u) == 0u)) {
            shim_w32(mem, cs, tid);
            shim_w32(mem, cs + 4u, 1u);
            *out = 0u;
            return 1;
        }
        return 0;
    }
    if (owner == tid && depth != 0u && depth != 0xffffffffu) {
        shim_w32(mem, cs + 4u, depth + 1u);
        *out = 0u;
        return 1;
    }
    return 0;
}

static inline int shim_try_leave_cs(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 4u)) return 0;
    uint32_t cs = shim_r32(mem, arg_sp);
    if (!shim_ptr4_ok(cpu, cs, 24u)) return 0;
    if (SIMS_UNLIKELY(shim_r32(mem, cs + 12u) != SIMS_CS_MIRROR_MAGIC)) return 0;
    uint32_t teb = cpu->regs[15];
    if (!shim_ptr4_ok(cpu, teb + 0x24u, 4u)) return 0;
    uint32_t tid = shim_r32(mem, teb + 0x24u);
    if (SIMS_UNLIKELY(tid == 0u || shim_r32(mem, cs) != tid)) return 0;
    uint32_t depth = shim_r32(mem, cs + 4u);
    if (depth > 1u) {
        shim_w32(mem, cs + 4u, depth - 1u);
        *out = 0u;
        return 1;
    }
    if (SIMS_LIKELY(depth == 1u && shim_r32(mem, cs + 8u) == 0u)) {
        shim_w32(mem, cs, 0u);
        shim_w32(mem, cs + 4u, 0u);
        *out = 0u;
        return 1;
    }
    return 0;
}

static inline uint16_t shim_r16(const uint8_t *mem, uint32_t addr) {
    uint16_t v; __builtin_memcpy(&v, mem + (uintptr_t)addr, 2); return v;
}

static inline void shim_w16(uint8_t *mem, uint32_t addr, uint16_t v) {
    __builtin_memcpy(mem + (uintptr_t)addr, &v, 2);
}

static const uint16_t SHIM_CP1252[32] = {
    0x20acu, 0x0081u, 0x201au, 0x0192u, 0x201eu, 0x2026u, 0x2020u, 0x2021u,
    0x02c6u, 0x2030u, 0x0160u, 0x2039u, 0x0152u, 0x008du, 0x017du, 0x008fu,
    0x0090u, 0x2018u, 0x2019u, 0x201cu, 0x201du, 0x2022u, 0x2013u, 0x2014u,
    0x02dcu, 0x2122u, 0x0161u, 0x203au, 0x0153u, 0x009du, 0x017eu, 0x0178u,
};

static inline int shim_try_lc_map_string_w(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 24u)) return 0;
    uint32_t locale = shim_r32(mem, arg_sp);
    if (locale != 0u && locale != 0x400u && locale != 0x800u && locale != 0x409u && locale != 0x7fu) return 0;
    uint32_t flags = shim_r32(mem, arg_sp + 4u);
    if (flags != 0x100u && flags != 0x200u) return 0;
    uint32_t src = shim_r32(mem, arg_sp + 8u);
    int32_t cch_src = (int32_t)shim_r32(mem, arg_sp + 12u);
    uint32_t dst = shim_r32(mem, arg_sp + 16u);
    int32_t cch_dst = (int32_t)shim_r32(mem, arg_sp + 20u);
    if (src == 0u || cch_src == 0 || cch_dst < 0) return 0;
    uint32_t count = 0u;
    if (cch_src < 0) {
        if (!shim_ptr_ok(cpu, src, 2u)) return 0;
        uint32_t max_u = 4096u;
        if (cpu->mem_size != 0ull) {
            uint64_t avail = (cpu->mem_size - (uint64_t)src) >> 1;
            if (avail < (uint64_t)max_u) max_u = (uint32_t)avail;
        }
        uint32_t found = 0u;
        for (uint32_t i = 0u; i < max_u; i++) {
            uint16_t u = shim_r16(mem, src + (i << 1));
            if (u > 0x00ffu) return 0;
            if (u == 0u) { count = i + 1u; found = 1u; break; }
        }
        if (!found) return 0;
    } else {
        if (cch_src > 4096) return 0;
        count = (uint32_t)cch_src;
        if (!shim_ptr_ok(cpu, src, count << 1)) return 0;
        for (uint32_t i = 0u; i < count; i++) {
            if (shim_r16(mem, src + (i << 1)) > 0x00ffu) return 0;
        }
    }
    if (cch_dst == 0) { *out = count; return 1; }
    if (dst == 0u || (uint32_t)cch_dst < count) return 0;
    if (!shim_ptr_ok(cpu, dst, count << 1)) return 0;
    if (dst != src && (uint64_t)dst < (uint64_t)src + ((uint64_t)count << 1) &&
        (uint64_t)src < (uint64_t)dst + ((uint64_t)count << 1)) return 0;
    if (flags == 0x200u) {
        for (uint32_t i = 0u; i < count; i++) {
            uint16_t u = shim_r16(mem, src + (i << 1));
            if ((u >= 0x61u && u <= 0x7au) || (u >= 0xe0u && u <= 0xf6u) || (u >= 0xf8u && u <= 0xfeu)) {
                u = (uint16_t)(u - 0x20u);
            } else if (u == 0xffu) {
                u = 0x0178u;
            } else if (u == 0xb5u) {
                u = 0x039cu;
            }
            shim_w16(mem, dst + (i << 1), u);
        }
    } else {
        for (uint32_t i = 0u; i < count; i++) {
            uint16_t u = shim_r16(mem, src + (i << 1));
            if ((u >= 0x41u && u <= 0x5au) || (u >= 0xc0u && u <= 0xd6u) || (u >= 0xd8u && u <= 0xdeu)) {
                u = (uint16_t)(u + 0x20u);
            }
            shim_w16(mem, dst + (i << 1), u);
        }
    }
    *out = count;
    return 1;
}

static inline int shim_try_mb_to_wc(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 24u)) return 0;
    uint32_t cp = shim_r32(mem, arg_sp);
    if (cp != 0u && cp != 1252u) return 0;
    uint32_t flags = shim_r32(mem, arg_sp + 4u);
    if ((flags & ~0x09u) != 0u) return 0;
    uint32_t src = shim_r32(mem, arg_sp + 8u);
    int32_t cb = (int32_t)shim_r32(mem, arg_sp + 12u);
    uint32_t dst = shim_r32(mem, arg_sp + 16u);
    int32_t cch_dst = (int32_t)shim_r32(mem, arg_sp + 20u);
    if (src == 0u || cb == 0 || cb < -1 || cch_dst < 0) return 0;
    uint32_t count = 0u;
    if (cb == -1) {
        if (!shim_ptr_ok(cpu, src, 1u)) return 0;
        uint32_t max_b = 4096u;
        if (cpu->mem_size != 0ull) {
            uint64_t avail = cpu->mem_size - (uint64_t)src;
            if (avail < (uint64_t)max_b) max_b = (uint32_t)avail;
        }
        const uint8_t *sp_p = mem + (uintptr_t)src;
        uint32_t found = 0u;
        for (uint32_t i = 0u; i < max_b; i++) {
            if (sp_p[i] == 0u) { count = i + 1u; found = 1u; break; }
        }
        if (!found) return 0;
    } else {
        if (cb > 4096) return 0;
        count = (uint32_t)cb;
        if (!shim_ptr_ok(cpu, src, count)) return 0;
    }
    if (cch_dst == 0) { *out = count; return 1; }
    if (dst == 0u || (uint32_t)cch_dst < count) return 0;
    if (!shim_ptr_ok(cpu, dst, count << 1)) return 0;
    if ((uint64_t)dst < (uint64_t)src + (uint64_t)count &&
        (uint64_t)src < (uint64_t)dst + ((uint64_t)count << 1)) return 0;
    const uint8_t *sp_p = mem + (uintptr_t)src;
    for (uint32_t i = 0u; i < count; i++) {
        uint8_t b = sp_p[i];
        uint16_t u = (b >= 0x80u && b <= 0x9fu) ? SHIM_CP1252[b - 0x80u] : (uint16_t)b;
        shim_w16(mem, dst + (i << 1), u);
    }
    *out = count;
    return 1;
}

static inline int shim_try_wc_to_mb(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    if (!shim_ptr_ok(cpu, arg_sp, 32u)) return 0;
    uint32_t cp = shim_r32(mem, arg_sp);
    if (cp != 0u && cp != 1252u) return 0;
    uint32_t flags = shim_r32(mem, arg_sp + 4u);
    if (flags != 0u && flags != 0x400u) return 0;
    uint32_t src = shim_r32(mem, arg_sp + 8u);
    int32_t cch = (int32_t)shim_r32(mem, arg_sp + 12u);
    uint32_t dst = shim_r32(mem, arg_sp + 16u);
    int32_t cb_dst = (int32_t)shim_r32(mem, arg_sp + 20u);
    uint32_t def_ch = shim_r32(mem, arg_sp + 24u);
    uint32_t used_def = shim_r32(mem, arg_sp + 28u);
    if (src == 0u || cch == 0 || cch < -1 || cb_dst < 0 || def_ch != 0u) return 0;
    if (used_def != 0u && !shim_ptr_ok(cpu, used_def, 4u)) return 0;
    uint32_t count = 0u;
    if (cch == -1) {
        if (!shim_ptr_ok(cpu, src, 2u)) return 0;
        uint32_t max_u = 4096u;
        if (cpu->mem_size != 0ull) {
            uint64_t avail = (cpu->mem_size - (uint64_t)src) >> 1;
            if (avail < (uint64_t)max_u) max_u = (uint32_t)avail;
        }
        uint32_t found = 0u;
        for (uint32_t i = 0u; i < max_u; i++) {
            uint16_t u = shim_r16(mem, src + (i << 1));
            if (!(u < 0x80u || (u >= 0xa0u && u <= 0xffu))) return 0;
            if (u == 0u) { count = i + 1u; found = 1u; break; }
        }
        if (!found) return 0;
    } else {
        if (cch > 4096) return 0;
        count = (uint32_t)cch;
        if (!shim_ptr_ok(cpu, src, count << 1)) return 0;
        for (uint32_t i = 0u; i < count; i++) {
            uint16_t u = shim_r16(mem, src + (i << 1));
            if (!(u < 0x80u || (u >= 0xa0u && u <= 0xffu))) return 0;
        }
    }
    if (cb_dst == 0) {
        if (used_def != 0u) shim_w32(mem, used_def, 0u);
        *out = count;
        return 1;
    }
    if (dst == 0u || (uint32_t)cb_dst < count) return 0;
    if (!shim_ptr_ok(cpu, dst, count)) return 0;
    if ((uint64_t)dst < (uint64_t)src + ((uint64_t)count << 1) &&
        (uint64_t)src < (uint64_t)dst + (uint64_t)count) return 0;
    uint8_t *dp = mem + (uintptr_t)dst;
    for (uint32_t i = 0u; i < count; i++) {
        dp[i] = (uint8_t)shim_r16(mem, src + (i << 1));
    }
    if (used_def != 0u) shim_w32(mem, used_def, 0u);
    *out = count;
    return 1;
}

static inline int shim_try_msvcrt_ftol(GuestCpu *cpu, uint8_t *mem, uint32_t arg_sp, uint32_t *out) {
    (void)mem; (void)arg_sp;
    rt_ftol(cpu);
    cpu->fpu_dirty = 1u;
    *out = cpu->regs[0];
    return 1;
}

/* Required CRT import (called by ijl10.dll on JPEG save): always active even with --hooks off. */
SIMS_HIDDEN void rt_dispatch_shim_msvcrt_ftol(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem,
    uint32_t api_va, uint32_t call_va
) {
    uint32_t sp = cpu->regs[4];
    if (SIMS_LIKELY(shim_ptr_ok(cpu, sp, 4u))) {
        uint32_t ret_val = 0u;
        if (SIMS_LIKELY(shim_try_msvcrt_ftol(cpu, mem, sp + 4u, &ret_val))) {
            cpu->regs[0] = ret_val;
            cpu->regs[14] = shim_r32(mem, sp);
            cpu->regs[4] = sp + 4u;
            return;
        }
    }
    rt_dispatch_import(cpu, mem, api_va, call_va);
}

#define DEFINE_IAT_SHIM(SUF, ARITY) \
SIMS_HIDDEN void rt_dispatch_shim_##SUF( \
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, \
    uint32_t api_va, uint32_t call_va \
) { \
    if (SIMS_LIKELY((cpu->hook_mask & SIMS_HOOK_IAT_SHIMS) != 0u)) { \
        uint32_t sp = cpu->regs[4]; \
        if (SIMS_LIKELY(shim_ptr_ok(cpu, sp, 4u))) { \
            uint32_t ret_val = 0u; \
            if (SIMS_LIKELY(shim_try_##SUF(cpu, mem, sp + 4u, &ret_val))) { \
                cpu->regs[0] = ret_val; \
                cpu->regs[14] = shim_r32(mem, sp); \
                cpu->regs[4] = sp + (4u + (ARITY) * 4u); \
                return; \
            } \
        } \
    } \
    rt_dispatch_import(cpu, mem, api_va, call_va); \
}

DEFINE_IAT_SHIM(offset_rect, 3u)
DEFINE_IAT_SHIM(inflate_rect, 3u)
DEFINE_IAT_SHIM(set_rect, 5u)
DEFINE_IAT_SHIM(set_rect_empty, 1u)
DEFINE_IAT_SHIM(copy_rect, 2u)
DEFINE_IAT_SHIM(intersect_rect, 3u)
DEFINE_IAT_SHIM(union_rect, 3u)
DEFINE_IAT_SHIM(is_rect_empty, 1u)
DEFINE_IAT_SHIM(pt_in_rect, 3u)
DEFINE_IAT_SHIM(interlocked_inc, 1u)
DEFINE_IAT_SHIM(interlocked_dec, 1u)
DEFINE_IAT_SHIM(interlocked_xchg, 2u)
DEFINE_IAT_SHIM(interlocked_xadd, 2u)
DEFINE_IAT_SHIM(interlocked_cmpxchg, 3u)
DEFINE_IAT_SHIM(enter_cs, 1u)
DEFINE_IAT_SHIM(leave_cs, 1u)
DEFINE_IAT_SHIM(lc_map_string_w, 6u)
DEFINE_IAT_SHIM(mb_to_wc, 6u)
DEFINE_IAT_SHIM(wc_to_mb, 8u)
#undef DEFINE_IAT_SHIM

static int rt_try_indirect_shim(GuestCpu *cpu, uint8_t *mem, uint32_t api_va) {
    if (SIMS_UNLIKELY(api_va < SIMS_API_BASE || (api_va & 3u) != 0u)) return 0;
    uint32_t slot = (api_va - SIMS_API_BASE) >> 2;
    if (slot >= g_shim_slot_count) return 0;
    uint8_t tag = g_shim_kind_by_slot[slot];
    if (tag == 0u) return 0;
    /* Tag 20 (MsvcrtFtol) is a required CRT import; all others are optional perf shims. */
    if (tag != 20u && SIMS_UNLIKELY((cpu->hook_mask & SIMS_HOOK_IAT_SHIMS) == 0u)) return 0;
    uint32_t sp = cpu->regs[4];
    if (SIMS_UNLIKELY(!shim_ptr_ok(cpu, sp, 4u))) return 0;
    uint32_t ret_val = 0u;
    uint32_t arity = 0u;
    int ok = 0;
    switch ((uint32_t)(tag - 1u)) {
    case 0u:  arity = 3u; ok = shim_try_offset_rect(cpu, mem, sp + 4u, &ret_val); break;
    case 1u:  arity = 3u; ok = shim_try_inflate_rect(cpu, mem, sp + 4u, &ret_val); break;
    case 2u:  arity = 5u; ok = shim_try_set_rect(cpu, mem, sp + 4u, &ret_val); break;
    case 3u:  arity = 1u; ok = shim_try_set_rect_empty(cpu, mem, sp + 4u, &ret_val); break;
    case 4u:  arity = 2u; ok = shim_try_copy_rect(cpu, mem, sp + 4u, &ret_val); break;
    case 5u:  arity = 3u; ok = shim_try_intersect_rect(cpu, mem, sp + 4u, &ret_val); break;
    case 6u:  arity = 3u; ok = shim_try_union_rect(cpu, mem, sp + 4u, &ret_val); break;
    case 7u:  arity = 1u; ok = shim_try_is_rect_empty(cpu, mem, sp + 4u, &ret_val); break;
    case 8u:  arity = 3u; ok = shim_try_pt_in_rect(cpu, mem, sp + 4u, &ret_val); break;
    case 9u:  arity = 1u; ok = shim_try_interlocked_inc(cpu, mem, sp + 4u, &ret_val); break;
    case 10u: arity = 1u; ok = shim_try_interlocked_dec(cpu, mem, sp + 4u, &ret_val); break;
    case 11u: arity = 2u; ok = shim_try_interlocked_xchg(cpu, mem, sp + 4u, &ret_val); break;
    case 12u: arity = 2u; ok = shim_try_interlocked_xadd(cpu, mem, sp + 4u, &ret_val); break;
    case 13u: arity = 3u; ok = shim_try_interlocked_cmpxchg(cpu, mem, sp + 4u, &ret_val); break;
    case 14u: arity = 1u; ok = shim_try_enter_cs(cpu, mem, sp + 4u, &ret_val); break;
    case 15u: arity = 1u; ok = shim_try_leave_cs(cpu, mem, sp + 4u, &ret_val); break;
    case 16u: arity = 6u; ok = shim_try_lc_map_string_w(cpu, mem, sp + 4u, &ret_val); break;
    case 17u: arity = 6u; ok = shim_try_mb_to_wc(cpu, mem, sp + 4u, &ret_val); break;
    case 18u: arity = 8u; ok = shim_try_wc_to_mb(cpu, mem, sp + 4u, &ret_val); break;
    case 19u: arity = 0u; ok = shim_try_msvcrt_ftol(cpu, mem, sp + 4u, &ret_val); break;
    default: break;
    }
    if (SIMS_LIKELY(ok)) {
        cpu->regs[0] = ret_val;
        cpu->regs[14] = shim_r32(mem, sp);
        cpu->regs[4] = sp + (4u + arity * 4u);
        return 1;
    }
    return 0;
}
"#;
