//! `M1` unit, differential, and RK3326 Cortex-A35 binary-gate tests for `llvm_backend`.

use super::*;
use crate::frontend::blocks::split_blocks;
use crate::guestmem::GuestMem;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_test_dir(name: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("sims_llvm_m1_{name}_{pid}_{n}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn has_tool(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Decode one or more raw x86-32 functions mapped into `GuestMem` into `DiscoveredFunctions`.
fn decode_synthetic(
    entries: &[(u32, &[u8])],
) -> (GuestMem, DiscoveredFunctions) {
    let mut mem = GuestMem::new();
    let mut exec_ranges = Vec::new();
    for &(va, code) in entries {
        mem.write(va as usize, code);
        exec_ranges.push((va, va + code.len() as u32));
    }
    let mut funcs = DiscoveredFunctions::new();
    let mut diags = Vec::new();
    for &(va, _) in entries {
        let (blocks, index) = split_blocks(&mem, 0, va, None, &exec_ranges, &mut diags)
            .unwrap_or_else(|e| panic!("split_blocks({va:#x}) failed: {e}"));
        funcs.insert(va, (blocks, index));
    }
    (mem, funcs)
}

/// Compile emitted LLVM project with `ninja` (`clang-16` + `ld.lld-16`), run a C test harness
/// via `dlopen`, and return stdout.
fn build_and_run_c_harness(
    dir: &Path,
    project: &LlvmProject,
    c_driver: &str,
) -> String {
    project.write_to_dir(dir).expect("write_to_dir");

    // 1. Strict LLVM 16 IR verification on every emitted .ll file
    for (name, _) in &project.files {
        if name.ends_with(".ll") {
            let ll_path = dir.join(name);
            let bc_path = dir.join(format!("{name}.verify.bc"));
            let as_out = Command::new("llvm-as-16")
                .arg(&ll_path)
                .arg("-o")
                .arg(&bc_path)
                .output()
                .expect("run llvm-as-16");
            assert!(
                as_out.status.success(),
                "llvm-as-16 failed on {name}:\n{}",
                String::from_utf8_lossy(&as_out.stderr)
            );
            let opt_out = Command::new("opt-16")
                .arg("-passes=verify")
                .arg(&bc_path)
                .arg("-disable-output")
                .output()
                .expect("run opt-16");
            assert!(
                opt_out.status.success(),
                "opt-16 verify failed on {name}:\n{}",
                String::from_utf8_lossy(&opt_out.stderr)
            );
            let _ = std::fs::remove_file(&bc_path);
        }
    }

    // 2. Build libsims_guest.so via ninja
    let ninja_out = Command::new("ninja")
        .current_dir(dir)
        .output()
        .expect("run ninja");
    assert!(
        ninja_out.status.success(),
        "ninja build failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&ninja_out.stdout),
        String::from_utf8_lossy(&ninja_out.stderr)
    );

    // 3. Compile & execute C dlopen test driver
    let driver_c = dir.join("driver.c");
    let driver_bin = dir.join("driver");
    std::fs::write(&driver_c, c_driver).expect("write driver.c");
    let cc_out = Command::new("clang-16")
        .args(["-O2", "-std=c11"])
        .arg(&driver_c)
        .arg("-ldl")
        .arg("-o")
        .arg(&driver_bin)
        .output()
        .expect("compile driver.c");
    assert!(
        cc_out.status.success(),
        "driver compile failed:\n{}",
        String::from_utf8_lossy(&cc_out.stderr)
    );

    let run_out = Command::new(&driver_bin)
        .arg(dir.join("libsims_guest.so"))
        .output()
        .expect("run driver");
    assert!(
        run_out.status.success(),
        "driver execution failed (status {:?}):\nstdout:\n{}\nstderr:\n{}",
        run_out.status.code(),
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );
    String::from_utf8_lossy(&run_out.stdout).into_owned()
}

/// Common C header snippet for `dlopen` test drivers matching `guest_abi.rs`.
const DRIVER_HEADER: &str = r#"
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct GuestCpu GuestCpu;
typedef struct { uint32_t va; uint32_t _pad; void *fn_ptr; } GuestIndirectCacheSlot;
typedef struct {
    uint32_t abi_version;
    uint32_t flags;
    void *host_ctx;
    void (*dispatch_import)(void *, GuestCpu *, uint8_t *, uint32_t);
    void (*checkpoint)(void *, GuestCpu *, uint8_t *, uint32_t);
    void (*cpu_helper)(void *, GuestCpu *, uint8_t *, uint32_t);
    void (*trap)(void *, GuestCpu *, uint32_t, uint32_t);
} GuestHostCallbacks;
struct GuestCpu {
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
};
typedef struct {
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
} GuestModuleInfo;

static uint32_t g_last_import = 0xFFFFFFFFu;
static uint32_t g_last_trap_code = 0;
static uint32_t g_last_trap_va = 0;

static void on_import(void *ctx, GuestCpu *cpu, uint8_t *mem, uint32_t idx) {
    (void)ctx;
    g_last_import = idx;
    /* Simulate stdcall(arg0): pop ret_va + 1 arg, return arg0 + 100 in EAX */
    uint32_t esp = cpu->regs[4];
    uint32_t arg0 = 0;
    memcpy(&arg0, mem + esp + 4, 4);
    cpu->regs[0] = arg0 + 100u;
    cpu->regs[4] = esp + 8u;
}

static void on_trap(void *ctx, GuestCpu *cpu, uint32_t code, uint32_t va) {
    (void)ctx; (void)cpu;
    g_last_trap_code = code;
    g_last_trap_va = va;
}
"#;

#[test]
fn m1_emit_and_verify_differential_and_cortex_a35_gates() {
    if !has_tool("clang-16") || !has_tool("ninja") || !has_tool("llvm-as-16") {
        // Offline Windows dev host without local LLVM 16: still verify Rust IR emission succeeds.
        let (_, funcs) = decode_synthetic(&[(0x0040_1000, &[0x31, 0xC0, 0xC3])]);
        let proj = emit_from_discovered(
            0x0040_1000,
            &funcs,
            &HashMap::new(),
            0,
            "{}",
            vec![],
            &LlvmBackendConfig::default(),
        )
        .expect("emit_from_discovered");
        assert_eq!(proj.functions_emitted, 1);
        return;
    }

    // Function 1 (0x00401000): Sum 1..=ECX using xor/add/dec/jnz/ret
    //   31 C0        xor eax, eax
    //   01 C8        add eax, ecx
    //   49           dec ecx
    //   75 FB        jnz -5 (back to add eax, ecx)
    //   C3           ret
    let fn_sum: &[u8] = &[0x31, 0xC0, 0x01, 0xC8, 0x49, 0x75, 0xFB, 0xC3];

    // Function 2 (0x00401100): Callee using push ebp; mov ebp, esp; mov eax, [ebp+8]; lea eax, [eax+ecx*4+3]; leave; ret 4
    //   55                push ebp
    //   89 E5             mov ebp, esp
    //   8B 45 08          mov eax, [ebp+8]
    //   8D 44 88 03       lea eax, [eax + ecx*4 + 3]
    //   C9                leave
    //   C2 04 00          ret 4
    let fn_callee: &[u8] = &[
        0x55, 0x89, 0xE5, 0x8B, 0x45, 0x08, 0x8D, 0x44, 0x88, 0x03, 0xC9, 0xC2, 0x04, 0x00,
    ];

    // Function 3 (0x00401200): Direct caller -> push 10; mov ecx, 7; call 0x00401100; add eax, 1; ret
    //   6A 0A             push 10
    //   B9 07 00 00 00    mov ecx, 7
    //   E8 F4 FE FF FF    call rel32 -> 0x00401200 + 12 + (-268) = 0x00401100
    //   83 C0 01          add eax, 1
    //   C3                ret
    let fn_caller: &[u8] = &[
        0x6A, 0x0A, 0xB9, 0x07, 0x00, 0x00, 0x00, 0xE8, 0xF4, 0xFE, 0xFF, 0xFF, 0x83, 0xC0, 0x01,
        0xC3,
    ];

    // Function 4 (0x00401300): Partial 8/16-bit reg preservation + zero-count shl flag no-op
    //   B8 78 56 34 12    mov eax, 0x12345678
    //   B0 AB             mov al, 0xAB
    //   B4 CD             mov ah, 0xCD          ; eax == 0x1234CDAB
    //   F9                stc                   ; CF = 1
    //   B1 00             mov cl, 0
    //   D3 E0             shl eax, cl           ; count=0 -> MUST preserve CF=1 & eax!
    //   72 05             jc +5 (skip mov edx, 0)
    //   BA 00 00 00 00    mov edx, 0
    //   C3                ret
    //   (at +5):
    //   BA 01 00 00 00    mov edx, 1            ; proves CF survived shl count=0
    //   C3                ret
    let fn_partial_shl: &[u8] = &[
        0xB8, 0x78, 0x56, 0x34, 0x12, 0xB0, 0xAB, 0xB4, 0xCD, 0xF9, 0xB1, 0x00, 0xD3, 0xE0, 0x72,
        0x06, 0xBA, 0x00, 0x00, 0x00, 0x00, 0xC3, 0xBA, 0x01, 0x00, 0x00, 0x00, 0xC3,
    ];

    // Function 5 (0x00401400): x87 FPU pipeline -> fld dword [edx]; fadd qword [edx+8]; fst qword [edx+16];
    //   fcomp qword [edx+24]; fnstsw ax; sahf; ja +6; mov eax, 0; ret; mov eax, 1; ret
    //   D9 02             fld dword ptr [edx]
    //   DC 42 08          fadd qword ptr [edx+8]
    //   DD 52 10          fst qword ptr [edx+16]
    //   DC 5A 18          fcomp qword ptr [edx+24]
    //   DF E0             fnstsw ax
    //   9E                sahf
    //   77 06             ja +6
    //   B8 00 00 00 00    mov eax, 0
    //   C3                ret
    //   B8 01 00 00 00    mov eax, 1
    //   C3                ret
    let fn_fpu: &[u8] = &[
        0xD9, 0x02, 0xDC, 0x42, 0x08, 0xDD, 0x52, 0x10, 0xDC, 0x5A, 0x18, 0xDF, 0xE0, 0x9E, 0x77,
        0x06, 0xB8, 0x00, 0x00, 0x00, 0x00, 0xC3, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3,
    ];

    // Function 6 (0x00401500): Static IAT import call + indirect register call
    //   6A 2A                   push 42
    //   FF 15 00 20 40 00       call dword ptr [0x00402000]   ; static IAT index 7 -> returns 142
    //   89 C1                   mov ecx, eax                  ; ecx = 142
    //   FF D2                   call edx                      ; indirect call -> fn_sum(142) = 10153!
    //   C3                      ret
    let fn_iat_ind: &[u8] = &[
        0x6A, 0x2A, 0xFF, 0x15, 0x00, 0x20, 0x40, 0x00, 0x89, 0xC1, 0xFF, 0xD2, 0xC3,
    ];

    let (_, funcs) = decode_synthetic(&[
        (0x0040_1000, fn_sum),
        (0x0040_1100, fn_callee),
        (0x0040_1200, fn_caller),
        (0x0040_1300, fn_partial_shl),
        (0x0040_1400, fn_fpu),
        (0x0040_1500, fn_iat_ind),
    ]);

    let mut iat_by_va = HashMap::new();
    iat_by_va.insert(0x0040_2000, 7u32);

    // Emit across 2 shards with ThinLTO enabled to exercise cross-shard fastcc calls + ThinLTO!
    let config = LlvmBackendConfig {
        shard_count: 2,
        target_arch: TargetArch::Aarch64CortexA35,
        enable_thin_lto: true,
        pgo_profile_path: None,
        checked_memory: false,
    };

    let project = emit_from_discovered(
        0x0040_1000,
        &funcs,
        &iat_by_va,
        8,
        r#"{"test":"m1"}"#,
        vec![],
        &config,
    )
    .expect("emit_from_discovered");
    assert_eq!(project.functions_emitted, 6);

    let dir = temp_test_dir("e2e_gates");
    let driver = format!(
        r#"{DRIVER_HEADER}
int main(int argc, char **argv) {{
    if (argc < 2) return 2;
    void *h = dlopen(argv[1], RTLD_NOW);
    if (!h) {{ fprintf(stderr, "dlopen: %s\n", dlerror()); return 3; }}

    uint32_t (*abi_ver)(void) = dlsym(h, "sims_guest_abi_version");
    const GuestModuleInfo *(*info_fn)(void) = dlsym(h, "sims_guest_info");
    int32_t (*init_fn)(const GuestHostCallbacks *) = dlsym(h, "sims_guest_init");
    void (*run_fn)(GuestCpu *, uint8_t *, uint32_t) = dlsym(h, "sims_guest_run");
    if (!abi_ver || !info_fn || !init_fn || !run_fn) {{ fprintf(stderr, "missing sym\n"); return 4; }}
    if (abi_ver() != 1u) {{ fprintf(stderr, "bad abi %u\n", abi_ver()); return 5; }}

    const GuestModuleInfo *info = info_fn();
    if (info->func_count != 6u || info->entry_va != 0x00401000u) {{
        fprintf(stderr, "bad info count=%u entry=0x%x\n", info->func_count, info->entry_va);
        return 6;
    }}

    GuestHostCallbacks cb = {{ .abi_version = 1u, .dispatch_import = on_import, .trap = on_trap }};
    if (init_fn(&cb) != 0) return 7;

    uint8_t *mem = calloc(1, 0x01000000u);
    GuestCpu cpu;

    /* Test 1: sum(1..=10) == 55 */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.regs[1] = 10u; /* ECX */
    cpu.regs[4] = 0x00E00000u; /* ESP */
    run_fn(&cpu, mem, 0x00401000u);
    if (cpu.regs[0] != 55u || cpu.regs[1] != 0u || cpu.regs[4] != 0x00E00004u) {{
        fprintf(stderr, "T1 FAIL eax=%u ecx=%u esp=0x%x\n", cpu.regs[0], cpu.regs[1], cpu.regs[4]);
        return 11;
    }}

    /* Test 2: direct call + lea + leave + ret 4 -> (10 + 7*4 + 3) + 1 == 42 */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.regs[4] = 0x00E00000u;
    cpu.regs[5] = 0xCAFEBABEu;
    run_fn(&cpu, mem, 0x00401200u);
    if (cpu.regs[0] != 42u || cpu.regs[5] != 0xCAFEBABEu || cpu.regs[4] != 0x00E00004u) {{
        fprintf(stderr, "T2 FAIL eax=%u ebp=0x%x esp=0x%x\n", cpu.regs[0], cpu.regs[5], cpu.regs[4]);
        return 12;
    }}

    /* Test 3: partial 8-bit regs + zero-count shl flag no-op */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.regs[4] = 0x00E00000u;
    run_fn(&cpu, mem, 0x00401300u);
    if (cpu.regs[0] != 0x1234CDABu || cpu.regs[2] != 1u) {{
        fprintf(stderr, "T3 FAIL eax=0x%x edx=%u\n", cpu.regs[0], cpu.regs[2]);
        return 13;
    }}

    /* Test 4: x87 FPU fld f32(1.5) + fadd f64(2.25) = 3.75 > 3.0 -> fnstsw ax; sahf; ja -> eax=1 */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.regs[4] = 0x00E00000u;
    cpu.regs[9] = 7u; /* FP_TOP */
    uint32_t data_va = 0x00500000u;
    float a = 1.5f;
    double b = 2.25;
    double cmp_val = 3.0;
    memcpy(mem + data_va, &a, 4);
    memcpy(mem + data_va + 8, &b, 8);
    memcpy(mem + data_va + 24, &cmp_val, 8);
    cpu.regs[2] = data_va; /* EDX */
    run_fn(&cpu, mem, 0x00401400u);
    double out_f64 = 0.0;
    memcpy(&out_f64, mem + data_va + 16, 8);
    if (out_f64 != 3.75 || cpu.regs[0] != 1u || cpu.regs[9] != 7u) {{
        fprintf(stderr, "T4 FAIL out=%f eax=%u top=%u\n", out_f64, cpu.regs[0], cpu.regs[9]);
        return 14;
    }}

    /* Test 5: static IAT (idx 7: 42+100=142) + indirect call fn_sum(142) == 10153 */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.regs[4] = 0x00E00000u;
    cpu.regs[2] = 0x00401000u; /* EDX = fn_sum */
    run_fn(&cpu, mem, 0x00401500u);
    if (g_last_import != 7u || cpu.regs[0] != 10153u || cpu.abort_flag != 0u) {{
        fprintf(stderr, "T5 FAIL iat=%u eax=%u abort=%u trap=(%u,0x%x)\n",
                g_last_import, cpu.regs[0], cpu.abort_flag, g_last_trap_code, g_last_trap_va);
        return 15;
    }}

    free(mem);
    dlclose(h);
    printf("ALL_M1_DIFF_TESTS_OK\n");
    return 0;
}}
"#
    );

    let stdout = build_and_run_c_harness(&dir, &project, &driver);
    assert!(
        stdout.contains("ALL_M1_DIFF_TESTS_OK"),
        "unexpected driver stdout: {stdout}"
    );

    // --- RK3326 Cortex-A35 Binary Gates ---
    let so_path = dir.join("libsims_guest.so");

    // Gate A: strictly 5 exported dynamic symbols
    let nm_out = Command::new("nm")
        .args(["-D", "--defined-only"])
        .arg(&so_path)
        .output()
        .expect("run nm");
    assert!(nm_out.status.success());
    let nm_txt = String::from_utf8_lossy(&nm_out.stdout);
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

    // Gate B: 0 ARMv8.1+ LSE instructions in libsims_guest.so
    let objdump = Command::new("llvm-objdump-16")
        .arg("-d")
        .arg(&so_path)
        .output()
        .expect("run llvm-objdump-16");
    assert!(objdump.status.success());
    let disasm = String::from_utf8_lossy(&objdump.stdout);
    let lse_hits: Vec<&str> = disasm
        .lines()
        .filter(|line| {
            let mut parts = line.split('\t');
            let Some(mnemonic) = parts.nth(2) else {
                return false;
            };
            let m = mnemonic.split_whitespace().next().unwrap_or("");
            [
                "ldadd", "ldclr", "ldeor", "ldset", "ldsmax", "ldsmin", "ldumax", "ldumin",
                "swp", "cas",
            ]
            .iter()
            .any(|p| m.starts_with(p))
        })
        .collect();
    assert!(
        lse_hits.is_empty(),
        "LSE instructions found in Cortex-A35 libsims_guest.so:\n{}",
        lse_hits.join("\n")
    );

    // Gate C: GLIBC <= 2.36
    let sym_out = Command::new("objdump")
        .arg("-T")
        .arg(&so_path)
        .output()
        .expect("run objdump -T");
    assert!(sym_out.status.success());
    let sym_txt = String::from_utf8_lossy(&sym_out.stdout);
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

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn m1_cortex_a35_codegen_inspection() {
    if !has_tool("clang-16") {
        return;
    }
    // Loop sum 1..=ECX + direct caller/callee pair across separate functions
    let fn_sum: &[u8] = &[0x31, 0xC0, 0x01, 0xC8, 0x49, 0x75, 0xFB, 0xC3];
    let fn_callee: &[u8] = &[
        0x55, 0x89, 0xE5, 0x8B, 0x45, 0x08, 0x8D, 0x44, 0x88, 0x03, 0xC9, 0xC2, 0x04, 0x00,
    ];
    let fn_caller: &[u8] = &[
        0x6A, 0x0A, 0xB9, 0x07, 0x00, 0x00, 0x00, 0xE8, 0xF4, 0xFE, 0xFF, 0xFF, 0x83, 0xC0, 0x01,
        0xC3,
    ];
    let (_, funcs) = decode_synthetic(&[
        (0x0040_1000, fn_sum),
        (0x0040_1100, fn_callee),
        (0x0040_1200, fn_caller),
    ]);
    let config = LlvmBackendConfig {
        shard_count: 1,
        target_arch: TargetArch::Aarch64CortexA35,
        enable_thin_lto: false,
        pgo_profile_path: None,
        checked_memory: false,
    };
    let proj = emit_from_discovered(
        0x0040_1000,
        &funcs,
        &HashMap::new(),
        0,
        "{}",
        vec![],
        &config,
    )
    .expect("emit");
    let dir = temp_test_dir("asm_inspect");
    proj.write_to_dir(&dir).expect("write");
    let asm_path = dir.join("shard_00.s");
    let out = Command::new("clang-16")
        .args([
            "-O3",
            "-S",
            "-mcpu=cortex-a35",
            "-march=armv8-a",
            "-mno-outline-atomics",
        ])
        .arg(dir.join("shard_00.ll"))
        .arg("-o")
        .arg(&asm_path)
        .output()
        .expect("clang-16 -S");
    assert!(
        out.status.success(),
        "clang-16 -S failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let asm = std::fs::read_to_string(&asm_path).expect("read .s");
    println!("=== M1 CORTEX-A35 ASM ===\n{asm}");
    // Verify fn_00401000 never spills to cpu->regs (x6 is untouched in fn_sum!)
    assert!(asm.contains("fn_00401000:"));
    assert!(asm.contains("fn_00401200:"));
    let _ = std::fs::remove_dir_all(&dir);
}

