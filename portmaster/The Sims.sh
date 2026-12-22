#!/bin/bash
# PortMaster Launch Script for The Sims: Complete Collection (RK3326 Native LLVM IR)
# Supported devices: R36S, R36H, BattleXP G350, RG351MP (Cortex-A35 ARMv8.0-A, Mali-G31, 1 GB RAM)
# Supported CFWs: dArkOSen, ArkOS, AmberELEC, ROCKNIX, KNULLI, MuOS

SCRIPT_DIR="$(dirname "$(readlink -f "$0")")"
GAMEDIR="$SCRIPT_DIR/thesims"
LOG_FILE="$GAMEDIR/sims.log"

if [ -d "$GAMEDIR" ]; then
    mkdir -p "$GAMEDIR/saves"
    exec > "$LOG_FILE" 2>&1
    echo "=== The Sims: Complete Collection (RK3326 Native LLVM IR) ==="
    echo "Date: $(date)"
fi

XDG_DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"

if [ -d "/opt/system/Tools/PortMaster/" ]; then
    controlfolder="/opt/system/Tools/PortMaster"
elif [ -d "/opt/tools/PortMaster/" ]; then
    controlfolder="/opt/tools/PortMaster"
elif [ -d "$XDG_DATA_HOME/PortMaster/" ]; then
    controlfolder="$XDG_DATA_HOME/PortMaster"
else
    controlfolder="/roms/ports/PortMaster"
fi

if [ -f "$controlfolder/control.txt" ]; then
    # shellcheck disable=SC1091
    source "$controlfolder/control.txt"
fi
if [ -n "${CFW_NAME:-}" ] && [ -f "${controlfolder}/mod_${CFW_NAME}.txt" ]; then
    # shellcheck disable=SC1091
    source "${controlfolder}/mod_${CFW_NAME}.txt"
fi
if command -v get_controls >/dev/null 2>&1; then
    get_controls
fi

if [ ! -d "$GAMEDIR" ] && [ -n "${directory:-}" ] && [ -d "/$directory/ports/thesims" ]; then
    GAMEDIR="/$directory/ports/thesims"
    LOG_FILE="$GAMEDIR/sims.log"
    mkdir -p "$GAMEDIR/saves"
    exec >> "$LOG_FILE" 2>&1
fi

DATA_DIR="$GAMEDIR/gamedata"
SAVE_DIR="$GAMEDIR/saves"
GUEST_SO="$GAMEDIR/libsims_guest.so"
HOST_BIN="$GAMEDIR/sims-host.aarch64"

mkdir -p "$SAVE_DIR"
cd "$GAMEDIR" || exit 1

chmod +x "$HOST_BIN" >/dev/null 2>&1 || true

if [ ! -x "$HOST_BIN" ]; then
    echo "Missing executable $HOST_BIN"
    sleep 4
    exit 1
fi

if [ ! -f "$GUEST_SO" ]; then
    echo "Missing user-compiled guest library: $GUEST_SO"
    echo "Compile libsims_guest.so from your own Sims.exe/gimex.dll/ijl10.dll using sims-compile / tools/build_pgo.sh"
    echo "and copy it to $GUEST_SO"
    sleep 5
    exit 1
fi

if [ ! -f "$DATA_DIR/Sims.exe" ] || [ ! -f "$DATA_DIR/UIGraphics/UIGraphics.far" ]; then
    echo "Missing The Sims: Complete Collection assets in $DATA_DIR"
    echo "Copy Sims.exe, gimex.dll, ijl10.dll, GameData/, UIGraphics/, UserData*, ExpansionPack* into:"
    echo "  $DATA_DIR"
    sleep 5
    exit 1
fi

export LD_LIBRARY_PATH="$GAMEDIR/libs.aarch64${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
if [ -n "${sdl_controllerconfig:-}" ]; then
    export SDL_GAMECONTROLLERCONFIG="$sdl_controllerconfig"
fi
export SDL_VIDEODRIVER="${SDL_VIDEODRIVER:-kmsdrm}"
export SDL_AUDIODRIVER="${SDL_AUDIODRIVER:-alsa}"
export SDL_VIDEO_GL_DRIVER="${SDL_VIDEO_GL_DRIVER:-libGLESv2.so}"
export SDL_VIDEO_EGL_DRIVER="${SDL_VIDEO_EGL_DRIVER:-libEGL.so}"
export SDL_VIDEO_KMSDRM_REQUIRE_DRM_MASTER="${SDL_VIDEO_KMSDRM_REQUIRE_DRM_MASTER:-0}"

# Root helper (direct root, PortMaster ESUDO, or passwordless sudo -n)
SUDO="none"
if [ "$(id -u)" -eq 0 ]; then
    SUDO=""
elif [ -n "${ESUDO:-}" ] && [ "$ESUDO" != "sudo" ] && $ESUDO true </dev/null 2>/dev/null; then
    SUDO="$ESUDO"
elif sudo -n true </dev/null 2>/dev/null; then
    SUDO="sudo -n"
fi

# RK3326 performance tuning (CPU/GPU/DMC governors, ZRAM swappiness=100, cache drop) + clean exit restore
CLOCK_STATE=""
OLD_SWAPPINESS=""

if [ "$SUDO" != "none" ]; then
    for gov in /sys/devices/system/cpu/cpufreq/policy*/scaling_governor \
               /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor \
               /sys/class/devfreq/*/governor; do
        [ -f "$gov" ] || continue
        old="$(cat "$gov" 2>/dev/null || true)"
        if [ -n "$old" ] && echo performance | $SUDO tee "$gov" >/dev/null 2>&1; then
            CLOCK_STATE="$CLOCK_STATE $gov=$old"
        fi
    done

    if [ -f /proc/sys/vm/swappiness ]; then
        OLD_SWAPPINESS="$(cat /proc/sys/vm/swappiness 2>/dev/null || true)"
        echo 100 | $SUDO tee /proc/sys/vm/swappiness >/dev/null 2>&1 || true
    fi
fi

cleanup_and_restore() {
    if [ "$SUDO" != "none" ]; then
        for entry in $CLOCK_STATE; do
            echo "${entry#*=}" | $SUDO tee "${entry%%=*}" >/dev/null 2>&1 || true
        done
        if [ -n "$OLD_SWAPPINESS" ] && [ -f /proc/sys/vm/swappiness ]; then
            echo "$OLD_SWAPPINESS" | $SUDO tee /proc/sys/vm/swappiness >/dev/null 2>&1 || true
        fi
    fi
    if command -v pm_finish >/dev/null 2>&1; then
        pm_finish
    fi
}
trap cleanup_and_restore EXIT

# Reclaim page cache before mmap-loading libsims_guest.so on 1 GB RK3326 devices
sync
if [ "$SUDO" != "none" ]; then
    echo 3 | $SUDO tee /proc/sys/vm/drop_caches >/dev/null 2>&1 || true
fi

# Defaults (override in thesims/sims.cfg)
SIMS_LANG="USEnglish"
SIMS_FILTER="linear"
SIMS_VSYNC="1"
SIMS_AUDIO_RATE="44100"
SIMS_CURSOR_SCALE="1.0"
SIMS_CURSOR_SPEED="480"
SIMS_SWAP_AB="auto"
SIMS_PAN_INVERT="1"
SIMS_PAN_MODE="smooth"
SIMS_PAN_SPEED="320"
SIMS_PAN_LOD="auto"
SIMS_GPU_SMOOTH_PAN="0"
SIMS_FPS_OSD="0"
SIMS_HOOKS="all"
SIMS_PROFILE="0"
SIMS_NO_THREAD_INIT="0"
SIMS_SNAPSHOT="1"
SIMS_SNAP_REFRESH="exit"
SIMS_D3D_MIN_TRIS=""

if [ -f "$GAMEDIR/sims.cfg" ]; then
    # shellcheck disable=SC1091
    source "$GAMEDIR/sims.cfg"
fi

EXTRA_ARGS=()
if [ "$SIMS_PROFILE" = "1" ] || [ "$SIMS_PROFILE" = "true" ]; then
    EXTRA_ARGS+=(--profile-boot)
fi
if [ "$SIMS_NO_THREAD_INIT" = "1" ] || [ "$SIMS_NO_THREAD_INIT" = "true" ]; then
    EXTRA_ARGS+=(--no-thread-init)
fi
if [ "$SIMS_SNAPSHOT" = "1" ] || [ "$SIMS_SNAPSHOT" = "true" ]; then
    EXTRA_ARGS+=(--snapshot "$SAVE_DIR/warmboot.snap" --snap-refresh "$SIMS_SNAP_REFRESH")
fi
if [ "$SIMS_GPU_SMOOTH_PAN" = "1" ] || [ "$SIMS_GPU_SMOOTH_PAN" = "true" ]; then
    EXTRA_ARGS+=(--gpu-smooth-pan)
fi
if [ "$SIMS_FPS_OSD" = "1" ] || [ "$SIMS_FPS_OSD" = "true" ]; then
    EXTRA_ARGS+=(--fps-osd)
fi
if [ -n "${SIMS_D3D_MIN_TRIS:-}" ]; then
    EXTRA_ARGS+=(--d3d-min-tris "$SIMS_D3D_MIN_TRIS")
fi
if [ -f "$GAMEDIR/controls.cfg" ]; then
    EXTRA_ARGS+=(--controls-cfg "$GAMEDIR/controls.cfg")
fi

if command -v pm_platform_helper >/dev/null 2>&1; then
    pm_platform_helper "$HOST_BIN" || true
fi

log_rk3326_telemetry() {
    local phase="$1"
    local swap_info="none"
    if [ -r /proc/swaps ]; then
        swap_info="$(awk 'NR>1 { printf "%s(%s/%s)", $1, $4, $3; if (NR>1) printf " " }' /proc/swaps 2>/dev/null || true)"
        [ -z "$swap_info" ] && swap_info="none"
    fi
    local temps=""
    for z in /sys/class/thermal/thermal_zone*/temp; do
        [ -r "$z" ] || continue
        local raw
        raw="$(cat "$z" 2>/dev/null || true)"
        if [ -n "$raw" ] && [ "$raw" -eq "$raw" ] 2>/dev/null; then
            local c="$((raw / 1000))"
            temps="${temps:+${temps},}${c}C"
        fi
    done
    [ -z "$temps" ] && temps="n/a"
    local cpu_mhz="n/a"
    if [ -r /sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq ]; then
        local khz
        khz="$(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq 2>/dev/null || true)"
        if [ -n "$khz" ] && [ "$khz" -eq "$khz" ] 2>/dev/null; then
            cpu_mhz="$((khz / 1000))MHz"
        fi
    fi
    echo "[telemetry:$phase] cpu=$cpu_mhz temp=$temps swap=$swap_info"
}

echo "CFW=${CFW_NAME:-unknown} kernel=$(uname -sr)"
echo "MemAvailable=$(grep MemAvailable /proc/meminfo 2>/dev/null | tr -s ' ' | cut -d' ' -f2-)"
log_rk3326_telemetry "start"
echo "SDL_VIDEODRIVER=$SDL_VIDEODRIVER SDL_AUDIODRIVER=$SDL_AUDIODRIVER"
echo "Launching The Sims: Complete Collection (RK3326 Native LLVM IR)..."

"$HOST_BIN" \
    --guest "$GUEST_SO" \
    --game-dir "$DATA_DIR" \
    --save-dir "$SAVE_DIR" \
    --lang "$SIMS_LANG" \
    --filter "$SIMS_FILTER" \
    --vsync "$SIMS_VSYNC" \
    --audio-rate "$SIMS_AUDIO_RATE" \
    --cursor-scale "$SIMS_CURSOR_SCALE" \
    --cursor-speed "$SIMS_CURSOR_SPEED" \
    --swap-ab "$SIMS_SWAP_AB" \
    --pan-invert "$SIMS_PAN_INVERT" \
    --pan-mode "$SIMS_PAN_MODE" \
    --pan-speed "$SIMS_PAN_SPEED" \
    --pan-lod "$SIMS_PAN_LOD" \
    --hooks "$SIMS_HOOKS" \
    "${EXTRA_ARGS[@]}" &
HOST_PID=$!

# Boost process priority slightly for smoother audio/frame pacing
if [ "$SUDO" != "none" ]; then
    $SUDO renice -n -10 -p "$HOST_PID" >/dev/null 2>&1 || true
fi

wait "$HOST_PID"
EXIT_CODE=$?
log_rk3326_telemetry "exit"
echo "The Sims exited with status $EXIT_CODE"
exit "$EXIT_CODE"
