# The Sims: Complete Collection — RK3326 Native ARM64 LLVM IR Port

A clean-slate **x86-32 / x87 → Register-Pinned LLVM 16 IR (`fastcc`) + ThinLTO + Clang PGO** static recompilation port of *The Sims: Complete Collection* targeting **RK3326 handheld consoles** (Anbernic RG351MP, R36S, R36H, BattleXP G350) under **PortMaster**.

Zero WebAssembly, zero JIT/emulator overhead, zero browser glue — `Sims.exe`, `gimexrtz.dll`, and `ijl10.dll` (`25,617` discovered functions) are ahead-of-time recompiled into a native ARMv8.0-A Cortex-A35 shared library (`libsims_guest.so`) paired with a native Rust + SDL2 GLES2 + ALSA host (`sims-host.aarch64`).

> **Legal / Copyright Notice**
>
> This repository contains **zero copyrighted game assets and zero recompiled game binaries**. You must provide your own legally owned copy of *The Sims: Complete Collection* (`Sims.exe`, `gimex.dll`, `ijl10.dll`, `GameData/`, `UIGraphics/`, `UserData*`, `ExpansionPack*`, `Music/`, `SoundData/`, etc.) and compile `libsims_guest.so` yourself from your own files.

---

## Highlights & Features

- **Register-Pinned LLVM 16 IR Backend (`fastcc`):** Keeps x86 `eax..edi`, `%cpu`, and `%mem` pinned in ARM64 `x0..x7` across direct and indirect calls (`@rt_icall_fastcc`), eliminating per-call register spills on in-order Cortex-A35 cores.
- **Whole-Program ThinLTO + Live-Lot PGO:** 2-pass Clang-16 profile-guided optimization trained on cold boot, Neighborhood, and live Lot gameplay + camera panning, with `ld.lld --call-graph-profile-sort` page packing.
- **Full Audio Enabled (`44100 Hz`):** Native Rust `symphonia` MP3 decode offload (`~0.02–0.20 ms/frame`, `0` fallbacks) + ALSA stereo playback (`~1.0–1.7%` wall time).
- **4-Core Parallel Software D3D + NEON DirectDraw:** Multi-threaded Direct3D rasterizer for 3D Sim characters (direct RGB565 texel fetch + Gouraud modulation) and NEON-accelerated DirectDraw blitting.
- **~4-Second `LZ4-v2` Warm-Boot Snapshots:** After the first boot, subsequent launches restore directly into the Neighborhood in ~3.8–4.6 s (`saves/warmboot.snap`).
- **Handheld-First Controls:** Left Stick virtual mouse with native `.cur` cursors, Right Stick 360° analog **SmoothPan** with hold-time acceleration and dynamic **Pan-LOD**, customizable `controls.cfg`, and `Select + Start` clean quit.
- **Strict RK3326 Binary Compatibility:** Built for ARMv8.0-A Cortex-A35 (`-mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics`), **`0` LSE instructions**, **`GLIBC <= 2.36`**, and a stable 5-symbol C ABI (`SIMS_GUEST_ABI_VERSION = 1`).

---

## Supported Hardware & CFWs

- **Tested / Target Handhelds (RK3326 — 4× ARM Cortex-A35 @ 1.3 GHz, Mali-G31 MP2, 1 GB RAM):**
  - Anbernic **RG351MP** *(primary hardware benchmark target)*
  - **R36S** / **R36H**
  - **BattleXP G350**
- **PortMaster-Compatible CFWs:** `dArkOSen`, ArkOS, AmberELEC, ROCKNIX, KNULLI, MuOS (any `aarch64` CFW with `GLIBC >= 2.34` and SDL2 KMSDRM + GLES2 + ALSA).

---

## Real-Hardware Benchmarks (Anbernic RG351MP)

Measured on real **RG351MP** hardware (`4× Cortex-A35 @ 1296 MHz` sustained, `58–60 °C`, `44100 Hz` stereo MP3 + ALSA audio 100% enabled, `SIMS_GPU_SMOOTH_PAN="0"`, `0` crashes):

| Milestone / Build | Neighborhood FPS | Live Lot FPS | `LZ4-v2` Warm Restore | Notes |
| --- | :---: | :---: | :---: | --- |
| Legacy C-Backend Baseline (Build #4/#5) | `55.3` peak | `23.4–43.5` | `4.60 s` | Per-call `cpu->regs[]` spills; ~85% guest tail |
| `M5` Pure LLVM IR + PGO (`hooks = 0x0`) | `33.7` | `22.2–31.0` | `4.93 s` | Zero hooks, Neighborhood-only PGO |
| `M6` + Bucket #1 NEON/IAT Shims (`hooks = 0x3fb`) | `51.5` | `34.1–37.7` | `4.59 s` | `-59.5%` host API time; `symphonia` MP3 active |
| `M6b` + Global `-O2` ThinLTO + O(1) Indirect IAT | `53.5–55.3` | `44.1–51.9` | `4.59 s` | `2.92×` faster guest execution |
| **`M7b`–`M8` (`@rt_icall_fastcc` + Live-Lot PGO + Pinned `.far` mmap + Zero-FFI Unicode)** | **`55.0–58.7`** | **`44.0–56.3`** | **`3.78 s`** | `Surface_Blt` `-29%`, `0` crashes across 7.9+ min sessions |

See [`docs/FINDINGS.md`](docs/FINDINGS.md) for full profiling logs, assembly comparisons, and per-stage measurements.

---

## Installation (PortMaster / Handheld SD Card)

Because copyrighted game files and recompiled binaries cannot be distributed, you need three pieces on your handheld's SD card:

1. **The PortMaster package files** (`The Sims.sh` and `thesims/` containing `sims-host.aarch64`, `sims.cfg`, `controls.cfg`).
2. **Your legally owned *The Sims: Complete Collection* game data** in `ports/thesims/gamedata/`.
3. **Your self-compiled `libsims_guest.so`** placed at `ports/thesims/libsims_guest.so` (see [Building From Source](#building-from-source)).

### Expected SD Card Directory Layout

```text
ports/
├── The Sims.sh
└── thesims/
    ├── sims-host.aarch64        # Native ARM64 host binary
    ├── libsims_guest.so         # Your compiled guest library
    ├── sims.cfg                 # User configuration
    ├── controls.cfg             # Custom gamepad bindings
    ├── libs.aarch64/            # Optional extra shared libraries
    ├── saves/                   # Save data & warmboot.snap (auto-created)
    └── gamedata/                # Your legally owned Complete Collection files:
        ├── Sims.exe
        ├── gimex.dll            # (or gimexrtz.dll)
        ├── ijl10.dll
        ├── GameData/
        ├── UIGraphics/
        ├── UserData/            # (and UserData2..8)
        ├── ExpansionPack/       # (and ExpansionPack2..7, ExpansionShared/)
        ├── Music/
        ├── SoundData/
        └── ...
```

### First Launch vs. Warm Boot

- **First launch (cold boot):** Loads all expansion archives and initializes the Neighborhood (~65–75 s on RK3326). When you exit cleanly (`Select + Start` or in-game Exit), `saves/warmboot.snap` (`LZ4-v2`, ~50–75 MiB) is saved automatically.
- **Subsequent launches (warm boot):** Restores directly into the Neighborhood in **~3.8–4.6 seconds**.

---

## Building From Source

All binaries targeting RK3326 must be compiled on an **ARM64 (`aarch64`) Linux environment with `GLIBC <= 2.36`** (Debian 12 Bookworm `aarch64` is strongly recommended — e.g., an ARM64 Linux VM, Docker/Podman `debian:bookworm` container, or ARM64 SBC).

### 1. Prerequisites (Debian 12 Bookworm `aarch64`)

```bash
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  build-essential clang-16 lld-16 llvm-16 libclang-rt-16-dev \
  ninja-build pkg-config binutils git curl python3 libsdl2-dev zip ca-certificates
```

Install Rust (`>= 1.88`, see `rust-toolchain.toml`):

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain 1.88.0
source "$HOME/.cargo/env"
```

*(If you are provisioning a fresh Debian 12 ARM64 cloud VM, see [`tools/gcp_vm_setup.sh`](tools/gcp_vm_setup.sh) for a reference setup script.)*

### 2. Clone & Build `sims-compile` and `sims-host`

```bash
git clone https://github.com/Just-Luis/the-sims-rk3326-llvm.git
cd the-sims-rk3326-llvm

# Compiler tool (runs on the build machine)
cargo build --release -p sims-compiler --bin sims-compile

# Handheld host binary (strictly Cortex-A35 ARMv8.0-A)
RUSTFLAGS="-C target-cpu=cortex-a35" cargo build --release -p sims-host --bin sims-host
```

### 3. Compile `libsims_guest.so` From Your Own Game Files

Place a read-only copy of your *The Sims: Complete Collection* installation at e.g. `/path/to/gamedata` (containing `Sims.exe`, `gimex.dll`, `ijl10.dll`, `GameData/`, `UIGraphics/`, etc.).

#### Option A — Recommended: Automated 2-Pass ThinLTO + Live-Lot PGO Build

This runs Pass 1 (instrumented build + headless Neighborhood & live-Lot panning trace), merges `sims.profdata`, runs Pass 2 (`-O2 -flto=thin -fprofile-use` + `--call-graph-profile-sort`), and verifies all RK3326 binary gates (`0` LSE, `GLIBC <= 2.36`, strictly `5` exports):

```bash
GAME_DIR=/path/to/gamedata \
CACHE_DIR="$PWD/build_cache" \
SIMS_COMPILE="$PWD/target/release/sims-compile" \
SIMS_HOST="$PWD/target/release/sims-host" \
OPT_LEVEL=O2 \
GLOBAL_O2=1 \
bash tools/build_pgo.sh
```

The verified library is written to `build_cache/llvm-m4-pgo/libsims_guest.so`.

#### Option B — Fast Single-Pass ThinLTO Build (No PGO)

```bash
./target/release/sims-compile \
  --game-dir /path/to/gamedata \
  --out-dir ./build_cache/llvm-single \
  --shards 32 \
  --target cortex-a35 \
  --opt-level O2

ninja -C ./build_cache/llvm-single
```

The library is written to `build_cache/llvm-single/libsims_guest.so`.

### 4. Package for PortMaster

```bash
bash tools/package_portmaster.sh ./dist
```

This creates a clean, copyright-free `dist/thesims-rk3326-portmaster.zip` containing `port.json`, `The Sims.sh`, and `thesims/` (`sims-host.aarch64`, `sims.cfg`, `controls.cfg`, `README.md`), after verifying `bash -n`, Unix LF line endings, `GLIBC <= 2.36`, and `0` Wasmtime symbols.

Extract `thesims-rk3326-portmaster.zip` into your handheld's `ports/` folder, copy your compiled `libsims_guest.so` into `ports/thesims/libsims_guest.so`, and copy your game data into `ports/thesims/gamedata/`.

### 5. Running Tests & Verification

```bash
# Lint & unit/integration/ISA differential test suite (304 tests)
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Headless smoke test (boots Sims.exe and writes frame_0001.png)
./target/release/sims-host \
  --guest ./build_cache/llvm-m4-pgo/libsims_guest.so \
  --game-dir /path/to/gamedata \
  --save-dir /tmp/sims-test-saves \
  --headless-out /tmp/sims-test-frames \
  --headless-frames 5
```

---

## Handheld Controls

Default `SDL2 GameController` bindings (remappable in `thesims/controls.cfg`):

| Input | Action |
| --- | --- |
| **Left Stick** | Virtual Mouse Cursor (non-linear acceleration) |
| **Right Stick** | 360° Smooth Analog Camera Pan (ramps from `0.35×` to `1.0×` over 1.4 s) |
| **`A` / `B`** | Left Click / Right Click (auto-follows CFW OK/Cancel; override via `SIMS_SWAP_AB`) |
| **`X` / `Y`** | Toggle Build Mode (`F3`) / Buy Mode (`F2`) |
| **`L1` / `R1`** | Game Speed Down / Up (`P` / `1` / `2` / `3`) |
| **`L2` / `R2`** | Wall Mode Up (`Home`) / Down (`End`) |
| **D-Pad Up / Down** | Camera Zoom In (`+`) / Out (`-`) |
| **D-Pad Left / Right** | Camera Rotate Left (`,`) / Right (`.`) |
| **`Select`** | `Space` (Switch Sim / Rotate Object) |
| **`Start`** | Pause / Resume (`P`) |
| **`L3`** | Floor Up / Down (`PageUp` / `PageDown`) |
| **`R3`** | Toggle 1:1 Pixel Zoom (`640×480` cursor-centered crop) |
| **`Select + Start`** | Clean Quit (saves `warmboot.snap` and restores RK3326 CPU/GPU governors) |

---

## Configuration (`thesims/sims.cfg`)

Edit `ports/thesims/sims.cfg` (keep Unix LF line endings) to customize behavior:

| Option | Default | Description |
| --- | :---: | --- |
| `SIMS_LANG` | `"USEnglish"` | Game language (`USEnglish`, `Spanish`, `French`, `German`, `Thai`, etc.) |
| `SIMS_FILTER` | `"linear"` | Scaling filter: `linear`, `sharp` (crisp 800×600→640×480), or `nearest` |
| `SIMS_VSYNC` | `"1"` | OpenGL ES VSync (`1` = tear-free, `0` = lower latency / uncapped FPS) |
| `SIMS_AUDIO_RATE` | `"44100"` | Audio sample rate in Hz (`44100`, `48000`, or `0` to disable) |
| `SIMS_CURSOR_SCALE` | `"1.0"` | Virtual cursor scale (`1.0` = 32×32 px on 640×480) |
| `SIMS_CURSOR_SPEED` | `"480"` | Virtual cursor max speed in guest px/sec (`120`..`1200`) |
| `SIMS_SWAP_AB` | `"auto"` | A/B click mapping (`auto`, `a`, or `b`) |
| `SIMS_PAN_MODE` | `"smooth"` | Right Stick camera pan: `smooth` (360° analog) or `classic` (arrow keys) |
| `SIMS_PAN_SPEED` | `"220"` | Smooth pan max speed in guest px/sec (`80`..`800`) |
| `SIMS_PAN_INVERT` | `"1"` | Invert Right Stick pan axes (`1` = standard, `0` = inverted) |
| `SIMS_PAN_LOD` | `"auto"` | Dynamic Pan Level-of-Detail (`auto` defers shadows/GC during heavy pans, or `off`) |
| `SIMS_FPS_OSD` | `"0"` | Compact top-right FPS overlay (`0` = off, `1` = on) |
| `SIMS_SNAPSHOT` | `"1"` | Enable ~4 s `LZ4-v2` warm-boot snapshot (`saves/warmboot.snap`) |
| `SIMS_SNAP_REFRESH` | `"exit"` | When to refresh snapshot: `exit` (no mid-game pauses), `auto`, or `off` |
| `SIMS_HOOKS` | `"all"` | Selective C/NEON/MP3 hooks (`all` or `off` for A/B testing) |
| `SIMS_PROFILE` | `"0"` | Print detailed boot/runtime profile summary to `thesims/sims.log` on exit |

---

## Architecture Overview

```text
  Sims.exe + gimex.dll + ijl10.dll (x86-32 / x87 PE32)
                         │
                         ▼
  ┌──────────────────────────────────────────────────────┐
  │ crates/compiler (sims-compile)                       │
  │  • PE32 loader, iced-x86 decoder, CFG & EH roots     │
  │  • Register-pinned LLVM 16 IR (fastcc %GuestState)   │
  │  • Native SSA flags + x87 FPU SSA double promotion   │
  │  • @rt_icall_fastcc zero-spill indirect dispatch     │
  │  • Zero-FFI Win32 IAT shims & Bucket #1 NEON hooks   │
  └──────────────────────┬───────────────────────────────┘
                         │  clang-16 -O2 -flto=thin -fprofile-use
                         │  ld.lld-16 --call-graph-profile-sort
                         ▼
                libsims_guest.so  (strictly 5 C ABI exports)
                         │  dlopen()
                         ▼
  ┌──────────────────────────────────────────────────────┐
  │ crates/native-host (sims-host.aarch64)               │
  │  • SDL2 GLES2 renderer + .cur cursor + GameController│
  │  • ALSA + symphonia MP3 offload                      │
  │  • LZ4-v2 warmboot.snap + pinned .far mmap pool      │
  ├──────────────────────────────────────────────────────┤
  │ crates/runtime (sims-runtime)                        │
  │  • Win32 API kernel, VFS, save journal, SEH/threads  │
  │  • Zero-copy DirectDraw NEON blitter                 │
  │  • 4-core parallel Direct3D software rasterizer      │
  └──────────────────────────────────────────────────────┘
```

### Repository Layout

| Path | Description |
| --- | --- |
| [`crates/compiler/`](crates/compiler/) | PE32/x86/x87 frontend + register-pinned LLVM 16 IR emitter & differential test suite |
| [`crates/runtime/`](crates/runtime/) | Native Win32 compatibility kernel, DirectDraw/Direct3D/DirectSound, VFS & snapshot engine |
| [`crates/native-host/`](crates/native-host/) | SDL2 GLES2 + ALSA + `symphonia` MP3 + GameController + crash-reporting host |
| [`portmaster/`](portmaster/) | Copyright-free PortMaster launcher (`The Sims.sh`), `port.json`, `sims.cfg`, `controls.cfg` |
| [`tools/`](tools/) | Automated 2-pass PGO build (`build_pgo.sh`), PortMaster packager (`package_portmaster.sh`), VM setup |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | Deep dive into the register-pinned LLVM IR ABI, SSA flags, and ThinLTO/PGO design |
| [`docs/DECISIONS.md`](docs/DECISIONS.md) | Architecture Decision Records (`ADR-001`–`ADR-007`) |
| [`docs/FINDINGS.md`](docs/FINDINGS.md) | Calling-convention shootout assembly, codegen analysis, and RG351MP hardware benchmarks |
| [`PROJECT_TRACKER.md`](PROJECT_TRACKER.md) | Milestone history (`M0`–`M8`) and verification gates |

---

## Troubleshooting

- **Game exits immediately:** Check `ports/thesims/sims.log` on the SD card.
- **`Missing The Sims: Complete Collection assets`:** Ensure `Sims.exe` and `UIGraphics/UIGraphics.far` exist directly inside `ports/thesims/gamedata/` (not nested in an extra subfolder).
- **`Missing user-compiled guest library`:** Copy your self-compiled `libsims_guest.so` to `ports/thesims/libsims_guest.so`.
- **`GLIBC_2.38 not found` / symbol version error on handheld:** Build on **Debian 12 Bookworm** (`GLIBC <= 2.36`), not Ubuntu 24.04 or Debian 13.
- **`Illegal instruction (SIGILL)` on RK3326:** Cortex-A35 is **ARMv8.0-A** without LSE atomics. Always compile `libsims_guest.so` with `--target cortex-a35` and `sims-host` with `RUSTFLAGS="-C target-cpu=cortex-a35"`.
- **Warm-boot snapshot ignored after updating `libsims_guest.so`:** Expected — `warmboot.snap` validates the CRC of `libsims_guest.so` and safely falls back to a clean cold boot, then refreshes `warmboot.snap` on exit.

---

## Credits & Acknowledgments

- Based on the original static recompilation and Win32/DirectDraw/Direct3D runtime work by **[NickStarlight](https://github.com/NickStarlight/the-sims-wasm)** (`the-sims-wasm`).
- Built for the [PortMaster](https://portmaster.games/) handheld community.

---

## License

This project is licensed under the [MIT License](LICENSE). *The Sims* is a trademark of Electronic Arts Inc.; this project is an independent clean-room recompiler and runtime and does not include or distribute any Electronic Arts game files.
