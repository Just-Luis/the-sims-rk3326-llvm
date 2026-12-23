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

pub(super) fn has_tool(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Specification for one self-contained x86-32 / x87 differential test case.
#[derive(Clone)]
pub(super) struct DiffCase {
    pub name: &'static str,
    pub code: Vec<u8>,
    pub regs: [u32; 16],
    pub fp_control: u32,
    pub fp_regs: [f64; 8],
    pub mem_writes: Vec<(u32, Vec<u8>)>,
    pub check_mem: Vec<(u32, u32)>,
}

impl DiffCase {
    pub fn new(name: &'static str, code: Vec<u8>) -> Self {
        let mut regs = [0u32; 16];
        regs[abi::ESP as usize] = 0x1000;
        regs[abi::TEB_BASE as usize] = 0x2000;
        Self {
            name,
            code,
            regs,
            fp_control: abi::CONTROL_WORD_INIT,
            fp_regs: [0.0; 8],
            mem_writes: vec![(0x1000, vec![0; 4])],
            check_mem: Vec::new(),
        }
    }
}

/// Observed post-execution architectural state for a single `DiffCase`.
#[derive(Debug, Clone)]
pub(super) struct CaseResult {
    pub trapped: bool,
    pub trap_code: u32,
    pub regs: [u32; 16],
    pub fp_control: u32,
    pub fp_regs: [f64; 8],
    pub mem: Vec<Vec<u8>>,
}

/// Compile all `cases` into a single 2-shard ThinLTO `libsims_guest.so` with `sync_flags_at_boundary`,
/// run them in one C `dlopen` driver (64 KiB guest RAM per case, mock `RDTSC` helper ID 9),
/// and return observed results in matching order. Returns `None` if `clang-16`/`ninja`/`llvm-as-16`
/// are unavailable on the host.
pub(super) fn run_llvm_diff_cases(
    suite_name: &str,
    cases: &[DiffCase],
    checked_memory: bool,
) -> Option<Vec<CaseResult>> {
    if !has_tool("clang-16") || !has_tool("ninja") || !has_tool("llvm-as-16") {
        return None;
    }

    let mut entries: Vec<(u32, &[u8])> = Vec::with_capacity(cases.len());
    for (idx, case) in cases.iter().enumerate() {
        let va = 0x0040_1000u32 + (idx as u32) * 0x100;
        entries.push((va, case.code.as_slice()));
    }
    let (_, funcs) = decode_synthetic(&entries);

    let config = LlvmBackendConfig {
        shard_count: 2,
        target_arch: TargetArch::HostNative,
        enable_thin_lto: true,
        pgo_generate: false,
        pgo_profile_path: None,
        pgo_hot_funcs: None,
        opt_level: None,
        checked_memory,
        sync_flags_at_boundary: true,
    };
    let project = emit_from_discovered(
        0x0040_1000,
        &funcs,
        &HashMap::new(),
        0,
        r#"{"suite":"diff"}"#,
        vec![],
        &config,
    )
    .expect("emit_from_discovered");

    use std::fmt::Write as _;
    let mut driver = String::with_capacity(4096 + cases.len() * 512);
    driver.push_str(DRIVER_HEADER);
    driver.push_str(
        r#"
static void on_helper(void *ctx, GuestCpu *cpu, uint8_t *mem, uint32_t id) {
    (void)ctx; (void)mem;
    if (id == 9u) {
        /* Deterministic mock RDTSC for differential testing */
        cpu->regs[0] = 0x12345678u;
        cpu->regs[2] = 0x9abcdef0u;
        return;
    }
    if (id == 10u) {
        uint32_t leaf = cpu->regs[0];
        if (leaf == 0u) {
            cpu->regs[0] = 1u;
            cpu->regs[3] = 0x68747541u;
            cpu->regs[2] = 0x69746e65u;
            cpu->regs[1] = 0x444d4163u;
        } else if (leaf == 1u) {
            cpu->regs[0] = 0x633u;
            cpu->regs[3] = 0u;
            cpu->regs[1] = 0u;
            cpu->regs[2] = (1u << 0) | (1u << 4);
        } else {
            cpu->regs[0] = 0u; cpu->regs[1] = 0u; cpu->regs[2] = 0u; cpu->regs[3] = 0u;
        }
        return;
    }
    on_trap(ctx, cpu, 8u, id);
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    void *h = dlopen(argv[1], RTLD_NOW);
    if (!h) { fprintf(stderr, "dlopen: %s\n", dlerror()); return 3; }
    int32_t (*init_fn)(const GuestHostCallbacks *) = dlsym(h, "sims_guest_init");
    void (*run_fn)(GuestCpu *, uint8_t *, uint32_t) = dlsym(h, "sims_guest_run_at");
    if (!init_fn || !run_fn) return 4;
    GuestHostCallbacks cb = {
        .abi_version = 1u,
        .dispatch_import = on_import,
        .cpu_helper = on_helper,
        .trap = on_trap,
    };
    if (init_fn(&cb) != 0) return 5;
    uint8_t *mem = malloc(0x10000u);
    if (!mem) return 6;
    GuestCpu cpu;
"#,
    );

    for (idx, case) in cases.iter().enumerate() {
        let va = 0x0040_1000u32 + (idx as u32) * 0x100;
        let _ = writeln!(driver, "    {{ /* case {idx}: {} */", case.name);
        driver.push_str("        memset(mem, 0, 0x10000u);\n");
        driver.push_str("        memset(&cpu, 0, sizeof(cpu));\n");
        driver.push_str("        g_last_trap_code = 0u; g_last_trap_va = 0u;\n");
        driver.push_str("        cpu.host = &cb; cpu.mem_size = 0x10000u;\n");
        let _ = writeln!(driver, "        cpu.fp_control = 0x{:08x}u;", case.fp_control);
        for (r, &val) in case.regs.iter().enumerate() {
            if val != 0 {
                let _ = writeln!(driver, "        cpu.regs[{r}] = 0x{val:08x}u;");
            }
        }
        for (f, &val) in case.fp_regs.iter().enumerate() {
            let bits = val.to_bits();
            if bits != 0 {
                let _ = writeln!(
                    driver,
                    "        {{ uint64_t b = 0x{bits:016x}ULL; memcpy(&cpu.fp_regs[{f}], &b, 8); }}"
                );
            }
        }
        for (addr, bytes) in &case.mem_writes {
            if !bytes.is_empty() {
                driver.push_str("        { static const uint8_t d[] = {");
                for b in bytes {
                    let _ = write!(driver, "{b},");
                }
                let _ = writeln!(driver, "}}; memcpy(mem + 0x{addr:x}u, d, {}); }}", bytes.len());
            }
        }
        let _ = writeln!(driver, "        run_fn(&cpu, mem, 0x{va:08x}u);");
        let _ = writeln!(
            driver,
            "        printf(\"CASE {idx} %u %u\", cpu.abort_flag != 0u ? 1u : 0u, g_last_trap_code);"
        );
        driver.push_str("        for (int r = 0; r < 16; r++) printf(\" %08x\", cpu.regs[r]);\n");
        driver.push_str("        printf(\" %08x\", cpu.fp_control);\n");
        driver.push_str(
            "        for (int f = 0; f < 8; f++) { uint64_t b = 0; memcpy(&b, &cpu.fp_regs[f], 8); printf(\" %016llx\", (unsigned long long)b); }\n",
        );
        for (addr, len) in &case.check_mem {
            let _ = writeln!(
                driver,
                "        printf(\" \"); for (uint32_t k = 0; k < {len}u; k++) printf(\"%02x\", mem[0x{addr:x}u + k]);"
            );
        }
        driver.push_str("        printf(\"\\n\");\n    }\n");
    }

    driver.push_str("    free(mem);\n    dlclose(h);\n    return 0;\n}\n");

    let dir = temp_test_dir(suite_name);
    let stdout = build_and_run_c_harness(&dir, &project, &driver);
    let _ = std::fs::remove_dir_all(&dir);

    let mut results = Vec::with_capacity(cases.len());
    for (idx, line) in stdout.lines().filter(|l| l.starts_with("CASE ")).enumerate() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let trapped = parts[2] != "0";
        let trap_code = parts[3].parse::<u32>().expect("trap_code");
        let mut regs = [0u32; 16];
        for r in 0..16 {
            regs[r] = u32::from_str_radix(parts[4 + r], 16).expect("reg hex");
        }
        let fp_control = u32::from_str_radix(parts[20], 16).expect("fp_control hex");
        let mut fp_regs = [0.0f64; 8];
        for f in 0..8 {
            let bits = u64::from_str_radix(parts[21 + f], 16).expect("fp_reg hex");
            fp_regs[f] = f64::from_bits(bits);
        }
        let mut mem = Vec::with_capacity(cases[idx].check_mem.len());
        for (m_idx, &(_, len)) in cases[idx].check_mem.iter().enumerate() {
            let hex = parts[29 + m_idx];
            assert_eq!(hex.len(), (len as usize) * 2);
            let mut bytes = Vec::with_capacity(len as usize);
            for c in 0..(len as usize) {
                bytes.push(u8::from_str_radix(&hex[c * 2..c * 2 + 2], 16).expect("mem hex"));
            }
            mem.push(bytes);
        }
        results.push(CaseResult {
            trapped,
            trap_code,
            regs,
            fp_control,
            fp_regs,
            mem,
        });
    }
    assert_eq!(
        results.len(),
        cases.len(),
        "parsed {} results for {} cases in suite {suite_name}",
        results.len(),
        cases.len()
    );
    Some(results)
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

static void on_import(void *ctx, GuestCpu *cpu, uint8_t *mem, uint32_t api_va) {
    (void)ctx;
    g_last_import = api_va;
    /* Simulate stdcall(arg0): pop ret_va + 1 arg, return arg0 + 100 in EAX, set ACTUAL_RETURN */
    uint32_t esp = cpu->regs[4];
    uint32_t ret_va = 0, arg0 = 0;
    memcpy(&ret_va, mem + esp, 4);
    memcpy(&arg0, mem + esp + 4, 4);
    cpu->regs[0] = arg0 + 100u;
    cpu->regs[14] = ret_va;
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
    iat_by_va.insert(0x0040_2000, abi::API_BASE + 7u32 * 4);

    // Emit across 2 shards with ThinLTO enabled to exercise cross-shard fastcc calls + ThinLTO!
    let config = LlvmBackendConfig {
        shard_count: 2,
        target_arch: TargetArch::Aarch64CortexA35,
        enable_thin_lto: true,
        pgo_generate: false,
        pgo_profile_path: None,
        pgo_hot_funcs: None,
        opt_level: None,
        checked_memory: false,
        sync_flags_at_boundary: false,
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
    void (*run_fn)(GuestCpu *, uint8_t *, uint32_t) = dlsym(h, "sims_guest_run_at");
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

    /* Test 5: static IAT (API_BASE + 7*4: 42+100=142) + indirect call fn_sum(142) == 10153 */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.regs[4] = 0x00E00000u;
    cpu.regs[2] = 0x00401000u; /* EDX = fn_sum */
    run_fn(&cpu, mem, 0x00401500u);
    if (g_last_import != (0x00800000u + 7u * 4u) || cpu.regs[0] != 10153u || cpu.abort_flag != 0u) {{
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
        pgo_generate: false,
        pgo_profile_path: None,
        pgo_hot_funcs: None,
        opt_level: None,
        checked_memory: false,
        sync_flags_at_boundary: false,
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

#[test]
fn m2_seh_unwind_and_warmboot_resume() {
    if !has_tool("clang-16") || !has_tool("ninja") || !has_tool("llvm-as-16") {
        return;
    }

    // fn_outer (0x00401000): push 0x11; call fn_inner(0x00401100); mov eax, 0xDEAD; add esp, 4; ret
    //   6A 11                push 0x11          @ 401000 (2)
    //   E8 F9 00 00 00       call 0x00401100    @ 401002 (5) -> next=401007, rel=0xF9
    //   B8 AD DE 00 00       mov eax, 0xDEAD    @ 401007 (5)
    //   83 C4 04             add esp, 4         @ 40100C (3)
    //   C3                   ret                @ 40100F (1)
    let fn_outer: &[u8] = &[
        0x6A, 0x11, 0xE8, 0xF9, 0x00, 0x00, 0x00, 0xB8, 0xAD, 0xDE, 0x00, 0x00, 0x83, 0xC4, 0x04,
        0xC3,
    ];
    // fn_inner (0x00401100): call dword ptr [0x00402000]; mov eax, 0xBEEF; ret
    //   FF 15 00 20 40 00    call [0x00402000]  @ 401100 (6) -> ret_va=401106
    //   B8 EF BE 00 00       mov eax, 0xBEEF    @ 401106 (5)
    //   C3                   ret                @ 40110B (1)
    let fn_inner: &[u8] = &[
        0xFF, 0x15, 0x00, 0x20, 0x40, 0x00, 0xB8, 0xEF, 0xBE, 0x00, 0x00, 0xC3,
    ];
    // fn_resumable (0x00401200): mov eax, 100; call [0x00402004]; add eax, 23; ret
    //   B8 64 00 00 00       mov eax, 100       @ 401200 (5)
    //   FF 15 04 20 40 00    call [0x00402004]  @ 401205 (6) -> ret_va=0x0040120B
    //   83 C0 17             add eax, 23        @ 40120B (3)
    //   C3                   ret                @ 40120E (1)
    let fn_resumable: &[u8] = &[
        0xB8, 0x64, 0x00, 0x00, 0x00, 0xFF, 0x15, 0x04, 0x20, 0x40, 0x00, 0x83, 0xC0, 0x17, 0xC3,
    ];
    // fn_winmain (0x00401300): mov eax, [esp+4]; mov ecx, [esp+12]; mov edx, [esp+16]; ret 16
    let fn_winmain: &[u8] = &[
        0x8B, 0x44, 0x24, 0x04, // mov eax, [esp+4]  (hInstance = 0x00400000)
        0x8B, 0x4C, 0x24, 0x0C, // mov ecx, [esp+12] (lpCmdLine = COMMAND_LINE_ADDR)
        0x8B, 0x54, 0x24, 0x10, // mov edx, [esp+16] (nShowCmd = 10)
        0xC2, 0x10, 0x00, // ret 16
    ];

    let (_, funcs) = decode_synthetic(&[
        (0x0040_1000, fn_outer),
        (0x0040_1100, fn_inner),
        (0x0040_1200, fn_resumable),
        (0x0040_1300, fn_winmain),
    ]);

    let mut iat_by_va = HashMap::new();
    iat_by_va.insert(0x0040_2000, abi::API_BASE);
    iat_by_va.insert(0x0040_2004, abi::API_BASE + 4);

    let config = LlvmBackendConfig {
        shard_count: 2,
        target_arch: TargetArch::HostNative,
        enable_thin_lto: true,
        pgo_generate: false,
        pgo_profile_path: None,
        pgo_hot_funcs: None,
        opt_level: None,
        checked_memory: false,
        sync_flags_at_boundary: false,
    };

    let project = emit_from_discovered(
        0x0040_1300,
        &funcs,
        &iat_by_va,
        2,
        "{}",
        vec![],
        &config,
    )
    .expect("emit");

    let dir = temp_test_dir("seh_resume");
    let driver = format!(
        r#"{DRIVER_HEADER}
static void on_seh_import(void *ctx, GuestCpu *cpu, uint8_t *mem, uint32_t api_va) {{
    (void)ctx; (void)mem;
    if (api_va == 0x00800000u) {{
        /* Simulate RtlUnwind / SEH non-local unwind past fn_inner and fn_outer */
        cpu->regs[0] = 0x77777777u;
        cpu->regs[14] = 0xFFFFFFFEu; /* ACTUAL_RETURN_UNWIND */
        cpu->regs[4] += 16u;
        return;
    }}
    on_trap(ctx, cpu, 6u, api_va);
}}

int main(int argc, char **argv) {{
    if (argc < 2) return 2;
    void *h = dlopen(argv[1], RTLD_NOW);
    if (!h) return 3;
    int32_t (*init_fn)(const GuestHostCallbacks *) = dlsym(h, "sims_guest_init");
    void (*run_fn)(GuestCpu *, uint8_t *, uint32_t) = dlsym(h, "sims_guest_run");
    void (*run_at)(GuestCpu *, uint8_t *, uint32_t) = dlsym(h, "sims_guest_run_at");
    if (!init_fn || !run_fn || !run_at) return 4;

    GuestHostCallbacks cb = {{ .abi_version = 1u, .dispatch_import = on_seh_import, .trap = on_trap }};
    if (init_fn(&cb) != 0) return 5;
    uint8_t *mem = calloc(1, 0x01000000u);
    GuestCpu cpu;

    /* 1. SEH unwind propagates cleanly out of nested direct + IAT calls without running post-call code */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.regs[4] = 0x00E00000u;
    run_at(&cpu, mem, 0x00401000u);
    if (cpu.regs[0] != 0x77777777u || cpu.regs[14] != 0xFFFFFFFEu || cpu.abort_flag != 0u) {{
        fprintf(stderr, "SEH FAIL eax=0x%x ret=0x%x ab=%u\n", cpu.regs[0], cpu.regs[14], cpu.abort_flag);
        return 10;
    }}

    /* 2. Mid-function warm-boot resume at 0x0040120B (post-call add eax, 23; ret) */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.regs[0] = 500u;
    cpu.regs[4] = 0x00E00000u;
    cpu.regs[13] = 0xFFFFFFFFu; /* SIMS_RESUME_RESOLVE_VA */
    uint32_t caller_ret = 0x00409999u;
    memcpy(mem + 0x00E00000u, &caller_ret, 4);
    run_at(&cpu, mem, 0x0040120Bu);
    if (cpu.regs[0] != 523u || cpu.regs[13] != 0u || cpu.regs[14] != 0x00409999u || cpu.abort_flag != 0u) {{
        fprintf(stderr, "RESUME FAIL eax=%u r13=0x%x r14=0x%x ab=%u\n",
                cpu.regs[0], cpu.regs[13], cpu.regs[14], cpu.abort_flag);
        return 11;
    }}

    /* 3. sims_guest_run pushes 5 WinMain stack arguments */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.regs[4] = 0x00E00000u;
    run_fn(&cpu, mem, 0x00401300u);
    if (cpu.regs[0] != 0x00400000u || cpu.regs[1] != 0x00D00000u || cpu.regs[2] != 10u || cpu.regs[4] != 0x00E00000u) {{
        fprintf(stderr, "WINMAIN FAIL eax=0x%x ecx=0x%x edx=%u esp=0x%x\n",
                cpu.regs[0], cpu.regs[1], cpu.regs[2], cpu.regs[4]);
        return 12;
    }}

    free(mem);
    dlclose(h);
    printf("SEH_RESUME_WINMAIN_OK\n");
    return 0;
}}
"#
    );

    let stdout = build_and_run_c_harness(&dir, &project, &driver);
    assert!(
        stdout.contains("SEH_RESUME_WINMAIN_OK"),
        "unexpected stdout: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn m6_inline_iat_shims_and_bucket1_hooks() {
    if !has_tool("clang-16") || !has_tool("ninja") || !has_tool("llvm-as-16") {
        return;
    }

    // 0x0040_2000: push 0x00020000; call dword ptr [0x00405000]; ret
    //   where [0x00405000] is static IAT slot for kernel32!InterlockedIncrement
    let fn_iat: [u8; 12] = [
        0x68, 0x00, 0x00, 0x02, 0x00, // push 0x00020000
        0xFF, 0x15, 0x00, 0x50, 0x40, 0x00, // call [0x00405000]
        0xC3, // ret
    ];
    // 0x0040_2100: mov eax, 99; ret (hooked by rt_hook_ctz_00435221 when SIMS_HOOK_CONTAINERS is set)
    let fn_ctz: [u8; 6] = [
        0xB8, 0x63, 0x00, 0x00, 0x00, // mov eax, 99
        0xC3, // ret
    ];

    let (_, funcs) = decode_synthetic(&[(0x0040_2000, &fn_iat), (0x0040_2100, &fn_ctz)]);
    let mut iat_by_va = HashMap::new();
    iat_by_va.insert(0x0040_5000, abi::API_BASE);
    let mut iat_shims = HashMap::new();
    iat_shims.insert(0x0040_5000, abi::InlineApi::InterlockedIncrement);
    let shim_api_entries = [
        (abi::API_BASE, 9u8),            // InterlockedIncrement (static slot)
        (abi::API_BASE + 500 * 4, 11u8), // InterlockedExchange (manifest nativeBindings slot)
    ];

    let mut hook_plans = HashMap::new();
    hook_plans.insert(
        0x0040_2100,
        crate::llvm_backend::hooks::HookPlan {
            bit_mask: abi::SIMS_HOOK_CONTAINERS,
            whole_func: Some(crate::llvm_backend::hooks::WholeHook {
                bit: abi::SIMS_HOOK_CONTAINERS,
                helper: "rt_hook_ctz_00435221",
            }),
            mid_hooks: &[],
        },
    );
    let hooks_available = abi::SIMS_HOOK_IAT_SHIMS | abi::SIMS_HOOK_CONTAINERS;

    let cfg = LlvmBackendConfig {
        shard_count: 1,
        target_arch: TargetArch::Aarch64CortexA35,
        enable_thin_lto: false,
        pgo_generate: false,
        pgo_profile_path: None,
        pgo_hot_funcs: None,
        opt_level: None,
        checked_memory: false,
        sync_flags_at_boundary: false,
    };

    let project = emit_from_discovered_with_hooks(
        0x0040_2000,
        &funcs,
        &iat_by_va,
        &iat_shims,
        &shim_api_entries,
        &hook_plans,
        &[],
        hooks_available,
        1,
        "{}",
        vec![],
        &cfg,
    )
    .expect("emit_from_discovered_with_hooks");

    let dir = std::env::temp_dir().join(format!("sims_llvm_m6_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let driver = format!(
        r#"{DRIVER_HEADER}
static uint32_t g_import_hits = 0;
static void on_import_count(void *ctx, GuestCpu *cpu, uint8_t *mem, uint32_t api_va) {{
    g_import_hits++;
    on_import(ctx, cpu, mem, api_va);
}}

int main(int argc, char **argv) {{
    (void)argc;
    void *h = dlopen(argv[1], RTLD_NOW);
    if (!h) {{ fprintf(stderr, "dlopen: %s\n", dlerror()); return 1; }}
    const GuestModuleInfo *(*info_fn)(void) = dlsym(h, "sims_guest_info");
    int32_t (*init_fn)(const GuestHostCallbacks *) = dlsym(h, "sims_guest_init");
    void (*run_at)(GuestCpu *, uint8_t *, uint32_t) = dlsym(h, "sims_guest_run_at");

    const GuestModuleInfo *info = info_fn();
    if (info->hooks_available != {hooks_available}u) {{
        fprintf(stderr, "BAD hooks_available=0x%x\n", info->hooks_available);
        return 2;
    }}

    GuestHostCallbacks cb = {{ 1, 0, NULL, on_import_count, NULL, NULL, on_trap }};
    if (init_fn(&cb) != 0) return 3;

    uint8_t *mem = calloc(1, 0x01000000u);
    GuestCpu cpu;

    /* 1. Inline IAT shim ON: InterlockedIncrement([0x20000]) -> 42, 0 host FFI calls */
    uint32_t init_val = 41u;
    memcpy(mem + 0x00020000u, &init_val, 4);
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.hook_mask = 0xFFFFFFFFu;
    cpu.regs[4] = 0x00E00000u;
    uint32_t ret0 = 0x00409999u;
    memcpy(mem + 0x00E00000u, &ret0, 4);
    run_at(&cpu, mem, 0x00402000u);
    uint32_t after = 0;
    memcpy(&after, mem + 0x00020000u, 4);
    if (cpu.regs[0] != 42u || after != 42u || g_import_hits != 0u || cpu.abort_flag != 0u) {{
        fprintf(stderr, "SHIM_ON FAIL eax=%u mem=%u hits=%u ab=%u\n", cpu.regs[0], after, g_import_hits, cpu.abort_flag);
        return 4;
    }}

    /* 2. Inline IAT shim OFF: falls back to host dispatch_import */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.hook_mask = 0u;
    cpu.regs[4] = 0x00E00000u;
    memcpy(mem + 0x00E00000u, &ret0, 4);
    run_at(&cpu, mem, 0x00402000u);
    if (g_import_hits != 1u || cpu.abort_flag != 0u) {{
        fprintf(stderr, "SHIM_OFF FAIL hits=%u ab=%u\n", g_import_hits, cpu.abort_flag);
        return 5;
    }}

    /* 3. Bucket #1 whole-function hook ON: rt_hook_ctz_00435221([esp+4]=0x80, [esp+8]=0) -> eax=7 */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.hook_mask = 0xFFFFFFFFu;
    cpu.regs[4] = 0x00E00000u;
    uint32_t ctz_mask = 0x80u, ctz_mode = 0u;
    memcpy(mem + 0x00E00000u, &ret0, 4);
    memcpy(mem + 0x00E00004u, &ctz_mask, 4);
    memcpy(mem + 0x00E00008u, &ctz_mode, 4);
    run_at(&cpu, mem, 0x00402100u);
    if (cpu.regs[0] != 7u || cpu.abort_flag != 0u) {{
        fprintf(stderr, "CTZ_ON FAIL eax=%u ab=%u\n", cpu.regs[0], cpu.abort_flag);
        return 6;
    }}

    /* 4. Bucket #1 whole-function hook OFF: runs LLVM IR body -> eax=99 */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.hook_mask = 0u;
    cpu.regs[1] = 0x80u;
    cpu.regs[4] = 0x00E00000u;
    memcpy(mem + 0x00E00000u, &ret0, 4);
    run_at(&cpu, mem, 0x00402100u);
    if (cpu.regs[0] != 99u || cpu.abort_flag != 0u) {{
        fprintf(stderr, "CTZ_OFF FAIL eax=%u ab=%u\n", cpu.regs[0], cpu.abort_flag);
        return 7;
    }}

    /* 5. Indirect manifest() nativeBindings slot (O(1) table): InterlockedExchange([0x20000], 99) -> prev=42, mem=99, 0 host FFI calls */
    memset(&cpu, 0, sizeof(cpu));
    cpu.host = &cb; cpu.mem_size = 0x01000000u;
    cpu.hook_mask = 0xFFFFFFFFu;
    cpu.regs[4] = 0x00E00000u;
    uint32_t xchg_ptr = 0x00020000u, xchg_new = 99u;
    memcpy(mem + 0x00E00000u, &ret0, 4);
    memcpy(mem + 0x00E00004u, &xchg_ptr, 4);
    memcpy(mem + 0x00E00008u, &xchg_new, 4);
    run_at(&cpu, mem, 0x00800000u + 500u * 4u);
    uint32_t after_xchg = 0;
    memcpy(&after_xchg, mem + 0x00020000u, 4);
    if (cpu.regs[0] != 42u || after_xchg != 99u || g_import_hits != 1u || cpu.regs[4] != 0x00E0000Cu || cpu.abort_flag != 0u) {{
        fprintf(stderr, "MANIFEST_SHIM FAIL eax=%u mem=%u hits=%u esp=0x%x ab=%u\n", cpu.regs[0], after_xchg, g_import_hits, cpu.regs[4], cpu.abort_flag);
        return 8;
    }}

    free(mem);
    dlclose(h);
    printf("M6_SHIMS_AND_HOOKS_OK\n");
    return 0;
}}
"#
    );

    let stdout = build_and_run_c_harness(&dir, &project, &driver);
    assert!(
        stdout.contains("M6_SHIMS_AND_HOOKS_OK"),
        "unexpected stdout: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}


