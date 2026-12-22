#!/usr/bin/env bash
set -euo pipefail

# Idempotent setup script for Debian 12 (Bookworm) ARM64 (GCP t2a) build/test VM.
# Enforces Rust 1.88.0 (Cargo.toml MSRV) and verifies ARMv8.0-A / Cortex-A35 codegen.

RUST_VERSION="1.88.0"
GAMEDATA_DIR="/srv/sims-gamedata"
CACHE_ROOT="/srv/sims-cache"
WORK_DIR="/srv/sims-work"
PROFILE_ENV_FILE="/etc/profile.d/sims-env.sh"

export CARGO_HOME="${CACHE_ROOT}/cargo"
export RUSTUP_HOME="${CACHE_ROOT}/rustup"
export CCACHE_DIR="${CACHE_ROOT}/ccache"

if [[ "$(id -u)" -eq 0 ]]; then
    SUDO=""
else
    SUDO="sudo"
fi

log() {
    printf '[gcp_vm_setup] %s\n' "$*"
}

install_apt_packages() {
    log "Updating apt index and installing build toolchain dependencies..."
    ${SUDO} apt-get update -y
    DEBIAN_FRONTEND=noninteractive ${SUDO} apt-get install -y --no-install-recommends \
        build-essential \
        clang \
        lld \
        llvm \
        ninja-build \
        cmake \
        ccache \
        pkg-config \
        binutils \
        git \
        curl \
        python3 \
        nodejs \
        rclone \
        libsdl2-dev \
        ca-certificates
}

setup_directories() {
    local target_user
    target_user="${USER:-$(id -un)}"

    log "Creating persistent directories under /srv..."
    ${SUDO} mkdir -p \
        "${GAMEDATA_DIR}" \
        "${CACHE_ROOT}/cargo" \
        "${CACHE_ROOT}/rustup" \
        "${CACHE_ROOT}/ccache" \
        "${CACHE_ROOT}/target" \
        "${WORK_DIR}"

    ${SUDO} chown -R "${target_user}:${target_user}" \
        "${GAMEDATA_DIR}" \
        "${CACHE_ROOT}" \
        "${WORK_DIR}"
}

configure_env_files() {
    local user_profile="${HOME}/.profile"
    local env_block

    env_block=$(cat <<EOF
# >>> sims-rk3326-port env >>>
export CARGO_HOME="${CARGO_HOME}"
export RUSTUP_HOME="${RUSTUP_HOME}"
export CCACHE_DIR="${CCACHE_DIR}"
case ":\${PATH}:" in
    *":${CARGO_HOME}/bin:"*) ;;
    *) export PATH="${CARGO_HOME}/bin:\${PATH}" ;;
esac
# <<< sims-rk3326-port env <<<
EOF
)

    log "Configuring ${PROFILE_ENV_FILE} and ${user_profile} idempotently..."
    ${SUDO} tee "${PROFILE_ENV_FILE}" >/dev/null <<EOF
# Managed by tools/gcp_vm_setup.sh
export CARGO_HOME="${CARGO_HOME}"
export RUSTUP_HOME="${RUSTUP_HOME}"
export CCACHE_DIR="${CCACHE_DIR}"
case ":\${PATH}:" in
    *":${CARGO_HOME}/bin:"*) ;;
    *) export PATH="${CARGO_HOME}/bin:\${PATH}" ;;
esac
EOF
    ${SUDO} chmod 0644 "${PROFILE_ENV_FILE}"

    touch "${user_profile}"
    if ! grep -qF '# >>> sims-rk3326-port env >>>' "${user_profile}"; then
        printf '\n%s\n' "${env_block}" >> "${user_profile}"
    fi

    export PATH="${CARGO_HOME}/bin:${PATH}"
}

install_rust_toolchain() {
    if ! command -v rustup >/dev/null 2>&1; then
        log "Installing rustup non-interactively into ${RUSTUP_HOME} / ${CARGO_HOME}..."
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
            | sh -s -- -y --no-modify-path --profile minimal --default-toolchain "${RUST_VERSION}"
    else
        log "rustup already installed at $(command -v rustup)."
    fi

    export PATH="${CARGO_HOME}/bin:${PATH}"

    log "Ensuring Rust ${RUST_VERSION} with clippy, rustfmt, and wasm32-unknown-unknown..."
    rustup toolchain install "${RUST_VERSION}" --profile minimal
    rustup default "${RUST_VERSION}"
    rustup component add clippy rustfmt --toolchain "${RUST_VERSION}"
    rustup target add wasm32-unknown-unknown --toolchain "${RUST_VERSION}"
}

verify_toolchain() {
    export PATH="${CARGO_HOME}/bin:${PATH}"
    log "Verifying installed toolchain versions..."

    local arch
    arch="$(uname -m)"
    if [[ "${arch}" != "aarch64" ]]; then
        log "WARNING: Expected aarch64 host, found ${arch}."
    fi

    rustc --version
    cargo --version
    clang --version
    ld.lld --version

    local ldd_out glibc_ver
    ldd_out="$(ldd --version | sed -n '1p')"
    printf '%s\n' "${ldd_out}"
    glibc_ver="$(printf '%s\n' "${ldd_out}" | grep -oE '[0-9]+\.[0-9]+$' || true)"
    if [[ -n "${glibc_ver}" ]]; then
        if awk -v v="${glibc_ver}" 'BEGIN { exit !(v <= 2.36) }'; then
            log "GLIBC check OK: ${glibc_ver} <= 2.36"
        else
            log "ERROR: GLIBC ${glibc_ver} > 2.36 (violates Debian 12 Bookworm ceiling)"
            return 1
        fi
    else
        log "WARNING: Could not parse GLIBC version from: ${ldd_out}"
    fi

    log "Verifying Cortex-A35 / ARMv8.0-A C compilation and disassembly..."
    local tmpdir
    tmpdir="$(mktemp -d)"
    trap 'rm -rf "${tmpdir:-}"' RETURN

    cat > "${tmpdir}/a35_smoke.c" <<'EOF'
#include <stdint.h>
#include <stdatomic.h>

uint32_t add_atomic(_Atomic uint32_t *ptr, uint32_t val) {
    return atomic_fetch_add_explicit(ptr, val, memory_order_relaxed);
}

uint32_t jenkins_step(uint32_t h, uint8_t b) {
    h += b;
    h += (h << 10);
    h ^= (h >> 6);
    return h;
}
EOF

    clang -Os -mcpu=cortex-a35 -march=armv8-a -c "${tmpdir}/a35_smoke.c" -o "${tmpdir}/a35_smoke.o"

    if command -v llvm-objdump >/dev/null 2>&1; then
        llvm-objdump -d "${tmpdir}/a35_smoke.o"
    else
        objdump -d "${tmpdir}/a35_smoke.o"
    fi

    if objdump -d "${tmpdir}/a35_smoke.o" | grep -qiE '\b(ldadd|swp|cas|stadd|ldclr|ldset|ldeora)\b'; then
        log "ERROR: Detected ARMv8.1+ LSE atomic instruction in Cortex-A35 build!"
        return 1
    fi

    rm -rf "${tmpdir}"
    trap - RETURN
    log "Cortex-A35 / ARMv8.0-A smoke test passed (no LSE instructions emitted)."
}

main() {
    if [[ "${1:-}" == "--verify-only" ]]; then
        verify_toolchain
        exit 0
    fi

    install_apt_packages
    setup_directories
    configure_env_files
    install_rust_toolchain
    verify_toolchain

    log "Setup complete. Reminder: stage copyrighted game files read-only (chmod -R a-w ${GAMEDATA_DIR})."
}

main "$@"
