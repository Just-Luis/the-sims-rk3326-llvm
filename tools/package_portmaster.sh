#!/usr/bin/env bash
# Build and stage a clean, copyright-free RK3326 PortMaster package (ADR-003, ADR-006, ADR-007).
# Enforces Cortex-A35 ARMv8.0-A flags, GLIBC <= 2.36 ceiling, Unix LF scripts, and excludes
# all copyrighted game files and user-recompiled libsims_guest.so.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-$REPO_ROOT/dist}"
STAGE_DIR="$OUT_DIR/portmaster_stage"
ZIP_PATH="$OUT_DIR/thesims-rk3326-portmaster.zip"

cd "$REPO_ROOT"

echo "=== 1. Building sims-host (ARM64 Cortex-A35 release) ==="
RUSTFLAGS="-C target-cpu=cortex-a35" cargo build --release -p sims-host
HOST_BIN="${CARGO_TARGET_DIR:-$REPO_ROOT/target}/release/sims-host"

echo "=== 2. Running binary & script gates ==="
bash -n "$REPO_ROOT/portmaster/The Sims.sh"
for f in "$REPO_ROOT/portmaster/The Sims.sh" "$REPO_ROOT/portmaster/thesims/sims.cfg" "$REPO_ROOT/portmaster/thesims/controls.cfg"; do
    if grep -q $'\r' "$f"; then
        echo "ERROR: $f contains CRLF (\\r)" >&2
        exit 1
    fi
done

BAD_GLIBC="$(readelf --version-info "$HOST_BIN" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sort -u | awk -F_ '{
    split($2, v, ".");
    if (v[1] > 2 || (v[1] == 2 && v[2] > 36)) print $0;
}')"
if [ -n "$BAD_GLIBC" ]; then
    echo "ERROR: sims-host exceeds GLIBC 2.36 ceiling: $BAD_GLIBC" >&2
    exit 1
fi

if nm -u "$HOST_BIN" 2>/dev/null | grep -qiE 'wasmtime|cranelift'; then
    echo "ERROR: sims-host links Wasmtime/Cranelift symbols" >&2
    exit 1
fi

echo "=== 3. Staging clean PortMaster tree (no copyrighted assets) ==="
rm -rf "$STAGE_DIR" "$ZIP_PATH"
mkdir -p "$STAGE_DIR/thesims/libs.aarch64" \
         "$STAGE_DIR/thesims/gamedata" \
         "$STAGE_DIR/thesims/saves"

cp "$REPO_ROOT/portmaster/port.json" "$STAGE_DIR/port.json"
cp "$REPO_ROOT/portmaster/The Sims.sh" "$STAGE_DIR/The Sims.sh"
chmod +x "$STAGE_DIR/The Sims.sh"
cp "$HOST_BIN" "$STAGE_DIR/thesims/sims-host.aarch64"
chmod +x "$STAGE_DIR/thesims/sims-host.aarch64"
strip --strip-unneeded "$STAGE_DIR/thesims/sims-host.aarch64" 2>/dev/null || true
cp "$REPO_ROOT/portmaster/thesims/sims.cfg" "$STAGE_DIR/thesims/sims.cfg"
cp "$REPO_ROOT/portmaster/thesims/controls.cfg" "$STAGE_DIR/thesims/controls.cfg"
cp "$REPO_ROOT/portmaster/thesims/README.md" "$STAGE_DIR/thesims/README.md"

echo "=== 4. Creating PortMaster archive ==="
if command -v zip >/dev/null 2>&1; then
    (cd "$STAGE_DIR" && zip -qr "$ZIP_PATH" "port.json" "The Sims.sh" "thesims")
else
    python3 -c "
import os, zipfile
stage = '$STAGE_DIR'
with zipfile.ZipFile('$ZIP_PATH', 'w', zipfile.ZIP_DEFLATED) as zf:
    for root, dirs, files in os.walk(stage):
        for f in sorted(files):
            full = os.path.join(root, f)
            rel = os.path.relpath(full, stage)
            zf.write(full, rel)
"
fi

ls -lh "$ZIP_PATH" "$STAGE_DIR/thesims/sims-host.aarch64"
echo "PortMaster package staged cleanly at: $ZIP_PATH"
