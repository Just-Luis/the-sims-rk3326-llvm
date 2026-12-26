# The Sims: Complete Collection — RK3326 PortMaster Package

Native ARM64 (`aarch64`, strictly ARMv8.0-A Cortex-A35, zero Wasmtime) host for *The Sims: Complete Collection* on RK3326 handhelds (R36S, R36H, BattleXP G350, RG351MP) running PortMaster-compatible CFWs (`dArkOSen`, ArkOS, AmberELEC, ROCKNIX, KNULLI, MuOS).

## Installation

Copyrighted game assets and compiled guest code are **not** included in this package (`ADR-003`).

1. Extract the PortMaster package into your `ports/` directory (`The Sims.sh` and `thesims/`).
2. Copy your legally owned *The Sims: Complete Collection* game files (`Sims.exe`, `gimex.dll`, `ijl10.dll`, `GameData/`, `UIGraphics/`, `UserData*`, `ExpansionPack*`, `Music/`, `SoundData/`, etc.) into `ports/thesims/gamedata/`.
3. Compile your own `libsims_guest.so` using `sims-compile` / `tools/build_pgo.sh` (targeting Cortex-A35 ARMv8.0-A) and copy it to `ports/thesims/libsims_guest.so`.
4. Launch **The Sims** from PortMaster / Ports. After the first cold boot and clean exit (`Select + Start`), `saves/warmboot.snap` enables ~4-second warm boots on future launches.

## Default Handheld Controls (SDL2 `GameController`)

| Input | Action |
| --- | --- |
| Left Stick | Virtual Mouse Cursor (non-linear acceleration) |
| Right Stick | 360° Smooth Analog Camera Pan (with hold-time acceleration; configurable in `sims.cfg`) |
| `A` / `B` | Left Click / Right Click (auto-follows CFW OK/Cancel; override via `SIMS_SWAP_AB` in `sims.cfg`) |
| `X` / `Y` | Toggle Build Mode (`F3`) / Buy Mode (`F2`) |
| `L1` / `R1` | Game Speed Down / Up (`P`/`1`/`2`/`3`) |
| `L2` / `R2` | Wall Mode Up (`Home`) / Down (`End`) |
| D-Pad Up / Down | Camera Zoom In (`+`) / Out (`-`) |
| D-Pad Left / Right | Camera Rotate Left (`,`) / Right (`.`) |
| `Select` | `Space` (Switch Sim / Rotate Object) |
| `Start` | Pause / Resume (`P`) |
| `L3` | Floor Up / Down (`PageUp` / `PageDown`) |
| `R3` | Toggle 1:1 Pixel Zoom (`640x480` cursor-centered crop) |
| `Select + Start` | Clean Quit (saves and restores RK3326 clocks) |
