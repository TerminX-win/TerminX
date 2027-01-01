#!/usr/bin/env bash
# TerminX installer for Linux and macOS.
#
# Builds TerminX from source with Cargo and installs the binary to
# ~/.local/bin (override with --prefix or $TERMINX_PREFIX).
# Installs a Rust toolchain via rustup if one is missing, and installs
# system build dependencies through your package manager when needed.
#
# Usage:
#   ./install.sh [OPTIONS]
#
# Options:
#   --prefix DIR   Install location (default: ~/.local/bin)
#   --no-deps      Skip system dependency installation
#   --no-path      Do not offer to add the prefix to PATH
#   --uninstall    Remove the installed terminx binary and exit
#   -h, --help     Show this help
set -euo pipefail

REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${TERMINX_PREFIX:-"$HOME/.local/bin"}"
INSTALL_DEPS=1
MANAGE_PATH=1
UNINSTALL=0

usage() {
    sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --prefix)
            [ $# -ge 2 ] || { echo "error: --prefix needs a directory" >&2; exit 2; }
            PREFIX="$2"; shift 2 ;;
        --prefix=*) PREFIX="${1#*=}"; shift ;;
        --no-deps)  INSTALL_DEPS=0; shift ;;
        --no-path)  MANAGE_PATH=0; shift ;;
        --uninstall) UNINSTALL=1; shift ;;
        -h|--help)  usage; exit 0 ;;
        *) echo "error: unknown option '$1' (see --help)" >&2; exit 2 ;;
    esac
done

# Colors only when attached to a terminal.
if [ -t 1 ]; then
    G=$'\033[1;32m'; Y=$'\033[1;33m'; R=$'\033[1;31m'; N=$'\033[0m'
else
    G=''; Y=''; R=''; N=''
fi
log()  { printf '%s==>%s %s\n' "$G" "$N" "$*"; }
warn() { printf '%swarn:%s %s\n' "$Y" "$N" "$*" >&2; }
die()  { printf '%serror:%s %s\n' "$R" "$N" "$*" >&2; exit 1; }

run_root() {
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    elif command -v sudo >/dev/null 2>&1; then
        sudo "$@"
    else
        die "need root to install packages; rerun with --no-deps if they are already present"
    fi
}

OS="$(uname -s)"

# --------------------------------------------------------------------------
# Uninstall
# --------------------------------------------------------------------------
if [ "$UNINSTALL" -eq 1 ]; then
    if [ -e "$PREFIX/terminx" ]; then
        if [ -w "$PREFIX" ]; then
            rm -f "$PREFIX/terminx"
        else
            run_root rm -f "$PREFIX/terminx"
        fi
        log "removed $PREFIX/terminx"
    else
        warn "nothing installed at $PREFIX/terminx"
    fi
    exit 0
fi

# --------------------------------------------------------------------------
# 1. Rust toolchain
# --------------------------------------------------------------------------
if ! command -v cargo >/dev/null 2>&1; then
    log "Rust toolchain not found — installing rustup"
    RUSTUP_SH="$(mktemp)"
    trap 'rm -f "$RUSTUP_SH"' EXIT
    if command -v curl >/dev/null 2>&1; then
        curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs -o "$RUSTUP_SH"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$RUSTUP_SH" https://sh.rustup.rs
    else
        die "need curl or wget to install Rust — install rustup yourself: https://rustup.rs"
    fi
    sh "$RUSTUP_SH" -y --profile minimal --default-toolchain stable
    # shellcheck disable=SC1091
    [ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
    export PATH="$HOME/.cargo/bin:$PATH"
fi
command -v cargo >/dev/null 2>&1 || \
    die "cargo still not found — open a new shell (or add ~/.cargo/bin to PATH) and rerun"

# --------------------------------------------------------------------------
# 2. System build dependencies
# --------------------------------------------------------------------------
if [ "$INSTALL_DEPS" -eq 1 ]; then
    if [ "$OS" = "Darwin" ]; then
        # macOS: clang + SDK come from the Xcode Command Line Tools.
        if ! xcode-select -p >/dev/null 2>&1; then
            die "Xcode Command Line Tools are required. Run:  xcode-select --install
     (a dialog opens; when it finishes, rerun this script)"
        fi
    else
        missing=""
        command -v cc >/dev/null 2>&1 || command -v gcc >/dev/null 2>&1 || \
            command -v clang >/dev/null 2>&1 || missing="gcc"
        command -v pkg-config >/dev/null 2>&1 || missing="$missing pkg-config"
        missing="${missing# }"
        if [ -n "$missing" ]; then
            log "missing build tools ($missing) — installing via package manager"
            if command -v pacman >/dev/null 2>&1; then
                run_root sh -c "pacman -S --needed --noconfirm base-devel pkgconf"
            elif command -v apt-get >/dev/null 2>&1; then
                run_root sh -c "apt-get update && apt-get install -y build-essential pkg-config"
            elif command -v dnf >/dev/null 2>&1; then
                run_root sh -c "dnf install -y gcc make pkgconf-pkg-config"
            elif command -v zypper >/dev/null 2>&1; then
                run_root sh -c "zypper --non-interactive install gcc make pkg-config"
            elif command -v apk >/dev/null 2>&1; then
                run_root sh -c "apk add build-base pkgconf"
            else
                die "missing ($missing) and no supported package manager found —
     install a C toolchain and pkg-config manually, then rerun with --no-deps"
            fi
        fi
    fi
fi

# --------------------------------------------------------------------------
# 3. Build (release)
# --------------------------------------------------------------------------
log "building TerminX (release) — first build takes a few minutes"
cd "$REPO_ROOT"
cargo build --release -p terminx
BIN="$REPO_ROOT/target/release/terminx"
[ -x "$BIN" ] || die "build reported success but $BIN is missing"

# --------------------------------------------------------------------------
# 4. Install the binary
# --------------------------------------------------------------------------
log "installing to $PREFIX"
if mkdir -p "$PREFIX" 2>/dev/null && [ -w "$PREFIX" ]; then
    install -m 755 "$BIN" "$PREFIX/terminx"
else
    run_root mkdir -p "$PREFIX"
    run_root install -m 755 "$BIN" "$PREFIX/terminx"
fi

# --------------------------------------------------------------------------
# 5. PATH
# --------------------------------------------------------------------------
case ":$PATH:" in
    *":$PREFIX:"*) PREFIX_IN_PATH=1 ;;
    *)             PREFIX_IN_PATH=0 ;;
esac

if [ "$PREFIX_IN_PATH" -eq 0 ]; then
    SHELL_NAME="$(basename -- "${SHELL:-/bin/sh}")"
    case "$SHELL_NAME" in
        zsh)  RC="$HOME/.zshrc" ;;
        bash) if [ -f "$HOME/.bashrc" ]; then RC="$HOME/.bashrc"; else RC="$HOME/.profile"; fi ;;
        fish) RC="$HOME/.config/fish/conf.d/terminx.fish" ;;
        *)    RC="$HOME/.profile" ;;
    esac

    if [ "$MANAGE_PATH" -eq 1 ] && [ -t 0 ]; then
        printf 'Add %s to PATH in %s? [y/N] ' "$PREFIX" "$RC"
        read -r answer || answer=""
        case "$answer" in
            y|Y|yes|YES)
                if [ "$SHELL_NAME" = "fish" ]; then
                    mkdir -p "$(dirname "$RC")"
                    printf '\n# Added by TerminX install.sh\nfish_add_path %s\n' "$PREFIX" >> "$RC"
                else
                    printf '\n# Added by TerminX install.sh\nexport PATH="%s:$PATH"\n' "$PREFIX" >> "$RC"
                fi
                log "updated $RC — open a new shell, then run: terminx"
                ;;
            *)
                log "PATH left untouched; add $PREFIX to PATH to run 'terminx' from anywhere"
                ;;
        esac
    else
        warn "$PREFIX is not on your PATH. Add this to your shell profile:"
        printf '  export PATH="%s:$PATH"\n' "$PREFIX" >&2
    fi
fi

# --------------------------------------------------------------------------
# 6. Verify
# --------------------------------------------------------------------------
VERSION="$("$PREFIX/terminx" --version)" || die "installed binary failed to run"
log "installed and verified: $VERSION"

printf '\n'
printf '%sTerminX installed.%s\n' "$G" "$N"
printf '  run:      terminx\n'
printf '  config:   %s\n' "$(case "$OS" in
    Darwin) printf '%s' "$HOME/Library/Application Support/terminx/config.toml" ;;
    *)      printf '%s' "${XDG_CONFIG_HOME:-$HOME/.config}/terminx/config.toml" ;;
esac)"
printf '  remove:   ./install.sh --uninstall\n'
printf '\n'
