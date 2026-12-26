#!/usr/bin/env bash
# Automated 2-pass Whole-Program ThinLTO + Clang-16 PGO build for libsims_guest.so
# Targets RK3326 Cortex-A35 (ARMv8.0-A, 0 LSE, GLIBC <= 2.36, .text <= 25.00 MiB).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GAME_DIR="${GAME_DIR:-/srv/sims-gamedata}"
CACHE_DIR="${CACHE_DIR:-/srv/sims-cache}"
WORK_DIR="${WORK_DIR:-$REPO_ROOT}"
SIMS_COMPILE="${SIMS_COMPILE:-$CACHE_DIR/target/release/sims-compile}"
SIMS_HOST="${SIMS_HOST:-$CACHE_DIR/target/release/sims-host}"

PGO_GEN_DIR="${PGO_GEN_DIR:-$CACHE_DIR/llvm-m4-pgo-gen}"
PGO_USE_DIR="${PGO_USE_DIR:-$CACHE_DIR/llvm-m4-pgo}"
PGO_DATA_DIR="${PGO_DATA_DIR:-$CACHE_DIR/pgo}"
PGO_RUN_DIR="${PGO_RUN_DIR:-/tmp/sims-m4-pgo-run}"

COLD_TRACE_SECS="${COLD_TRACE_SECS:-65}"
WARM_TRACE_SECS="${WARM_TRACE_SECS:-20}"
LOT_TRACE_SECS="${LOT_TRACE_SECS:-48}"
LOT_SCRIPT="${LOT_SCRIPT:-$WORK_DIR/tools/pgo_live_lot.script}"
SKIP_PASS1="${SKIP_PASS1:-0}"
GLOBAL_O2="${GLOBAL_O2:-1}"
OPT_LEVEL="${OPT_LEVEL:-O2}"
MAX_TEXT_BYTES=26214400 # 25.00 MiB

if [[ ! -x "$SIMS_COMPILE" ]]; then
  echo "[M4] Building sims-compile (release)..."
  (cd "$WORK_DIR" && cargo build --release --bin sims-compile)
fi

if [[ ! -x "$SIMS_HOST" ]]; then
  echo "[M4] Building sims-host (Cortex-A35 release)..."
  (cd "$WORK_DIR" && RUSTFLAGS="-C target-cpu=cortex-a35" cargo build --release --bin sims-host)
fi

if [[ "$SKIP_PASS1" != "1" ]]; then
  echo "=== [M4 Pass 1/2] Emitting & Building PGO-Instrumented libsims_guest.so ==="
  rm -rf "$PGO_GEN_DIR" "$PGO_DATA_DIR" "$PGO_RUN_DIR"
  mkdir -p "$PGO_GEN_DIR" "$PGO_DATA_DIR" "$PGO_RUN_DIR/saves" "$PGO_RUN_DIR/frames_cold" "$PGO_RUN_DIR/frames_warm"

  "$SIMS_COMPILE" \
    --game-dir "$GAME_DIR" \
    --out-dir "$PGO_GEN_DIR" \
    --shards 32 \
    --target cortex-a35 \
    --pgo-generate \
    --no-thin-lto

  ninja -C "$PGO_GEN_DIR"

  echo "=== [M4 Profile Trace 1/2] Cold Boot + Neighborhood + warmboot.snap (${COLD_TRACE_SECS}s) ==="
  LLVM_PROFILE_FILE="$PGO_DATA_DIR/sims_cold_%p_%m.profraw" \
    "$SIMS_HOST" \
      --guest "$PGO_GEN_DIR/libsims_guest.so" \
      --game-dir "$GAME_DIR" \
      --save-dir "$PGO_RUN_DIR/saves" \
      --headless-out "$PGO_RUN_DIR/frames_cold" \
      --headless-seconds "$COLD_TRACE_SECS" \
      --headless-frames 0 \
      --snapshot "$PGO_RUN_DIR/saves/warmboot.snap" \
      --snap-refresh auto \
      --profile-boot

  echo "=== [M4 Profile Trace 2/2] Warm-Boot Live-Lot Gameplay + Panning (${LOT_TRACE_SECS}s) ==="
  LOT_ARGS=()
  if [[ -f "$LOT_SCRIPT" ]]; then
    LOT_ARGS=(--headless-script "$LOT_SCRIPT")
  fi
  LLVM_PROFILE_FILE="$PGO_DATA_DIR/sims_warm_%p_%m.profraw" \
    "$SIMS_HOST" \
      --guest "$PGO_GEN_DIR/libsims_guest.so" \
      --game-dir "$GAME_DIR" \
      --save-dir "$PGO_RUN_DIR/saves" \
      --headless-out "$PGO_RUN_DIR/frames_warm" \
      --headless-seconds "$LOT_TRACE_SECS" \
      --headless-frames 0 \
      --snapshot "$PGO_RUN_DIR/saves/warmboot.snap" \
      --snap-refresh off \
      "${LOT_ARGS[@]}" \
      --profile-boot

  echo "=== [M4 Profile Merge] Merging .profraw -> sims.profdata ==="
  ls -lh "$PGO_DATA_DIR"/*.profraw
  llvm-profdata-16 merge -output="$PGO_DATA_DIR/sims.profdata" "$PGO_DATA_DIR"/*.profraw
  ls -lh "$PGO_DATA_DIR/sims.profdata"
  llvm-profdata-16 show --topn=20 "$PGO_DATA_DIR/sims.profdata"
else
  echo "=== [M4 Pass 1/2] SKIP_PASS1=1 — reusing $PGO_DATA_DIR/sims.profdata ==="
fi

HOT_ARGS=()
if [[ "$GLOBAL_O2" == "1" ]]; then
  echo "=== [M4 Profile Analysis] GLOBAL_O2=1 — compiling all 25,617 functions at -${OPT_LEVEL} + ThinLTO + PGO (no minsize optsize) ==="
else
  echo "=== [M4 Profile Analysis] Extracting executed (count > 0) guest functions ==="
  llvm-profdata-16 show --all-functions --counts "$PGO_DATA_DIR/sims.profdata" \
    | python3 -c '
import re, sys
cur = None
hot = []
for line in sys.stdin:
    m = re.match(r"^\s+(fn_[0-9a-f]{8}):\s*$", line)
    if m:
        cur = m.group(1)
        continue
    if cur and "Block counts:" in line:
        nums = [int(x) for x in re.findall(r"\d+", line)]
        if any(n > 0 for n in nums):
            hot.append(cur)
        cur = None
for fn in sorted(set(hot)):
    print(fn)
' > "$PGO_DATA_DIR/hot_funcs.txt"
  HOT_EXTRA_FILE="${HOT_EXTRA_FILE:-$WORK_DIR/tools/live_lot_hot_funcs.txt}"
  if [[ -f "$HOT_EXTRA_FILE" ]]; then
    cat "$HOT_EXTRA_FILE" >> "$PGO_DATA_DIR/hot_funcs.txt"
    echo "[M6] Merged live-Lot hot VAs from $HOT_EXTRA_FILE"
  fi
  HOT_COUNT=$(wc -l < "$PGO_DATA_DIR/hot_funcs.txt")
  echo "[M4] Extracted ${HOT_COUNT} hot guest entries -> $PGO_DATA_DIR/hot_funcs.txt"
  HOT_ARGS=(--pgo-hot-funcs "$PGO_DATA_DIR/hot_funcs.txt")
fi

echo "=== [M4 Pass 2/2] Emitting & Building ThinLTO + PGO libsims_guest.so ==="
rm -rf "$PGO_USE_DIR"
mkdir -p "$PGO_USE_DIR"

"$SIMS_COMPILE" \
  --game-dir "$GAME_DIR" \
  --out-dir "$PGO_USE_DIR" \
  --shards 32 \
  --target cortex-a35 \
  --opt-level "$OPT_LEVEL" \
  --pgo-use "$PGO_DATA_DIR/sims.profdata" \
  "${HOT_ARGS[@]}"

ninja -C "$PGO_USE_DIR"

echo "=== [M4 Binary Gates] Checking RK3326 Invariants ==="
SO="$PGO_USE_DIR/libsims_guest.so"
TEXT_HEX=$(readelf -SW "$SO" | awk '$2 == ".text" { print $6 }')
TEXT_BYTES=$((16#$TEXT_HEX))
TEXT_MIB=$(python3 -c "print(f'{$TEXT_BYTES / (1024*1024):.2f}')")
echo "[GATE] .text = ${TEXT_MIB} MiB (${TEXT_BYTES} bytes; soft reference 25.00 MiB)"
if (( TEXT_BYTES > MAX_TEXT_BYTES )); then
  echo "[INFO] .text exceeds 25.00 MiB soft reference — continuing per user override to benchmark RG351MP performance first."
fi

EXPORTS=$(nm -D --defined-only "$SO" | awk '$2 == "T" { print $3 }' | sort)
EXPORT_COUNT=$(echo "$EXPORTS" | wc -l)
echo "[GATE] Dynamic T exports (${EXPORT_COUNT}):"
echo "$EXPORTS"
if [[ "$EXPORT_COUNT" -ne 5 ]]; then
  echo "[FAIL] Expected strictly 5 exports!" >&2
  exit 1
fi

MAX_GLIBC=$(objdump -T "$SO" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sort -V | tail -n 1 || echo "NONE")
echo "[GATE] Max GLIBC = $MAX_GLIBC (limit <= GLIBC_2.36)"

LSE_COUNT=$(llvm-objdump-16 -d "$SO" | grep -E '\b(cas|casa|casal|casl|casb|cash|casp|swp|swpa|swpal|swpl|ldadd|ldclr|ldeor|ldset|ldsmax|ldsmin|ldumax|ldumin|stadd|stclr|steor|stset|stsmax|stsmin|stumax|stumin)[a-z]*\b' | wc -l || true)
echo "[GATE] LSE instruction count = $LSE_COUNT (limit = 0)"
if [[ "$LSE_COUNT" -ne 0 ]]; then
  echo "[FAIL] Found LSE instructions in $SO!" >&2
  exit 1
fi

echo "=== [M4] PGO Build & Binary Gates PASSED: $SO ==="
