#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PKG_NAME="stalker-launcher-rs"
PKG_DIR="$ROOT/packaging"
DIST_DIR="$ROOT/dist"
TARGET_DIR="$ROOT/target"
WIN_TARGET="x86_64-pc-windows-gnu"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n1)"
PKGBUILD_VERSION="$(sed -n 's/^pkgver=//p' "$PKG_DIR/PKGBUILD" | head -n1)"
SOURCE_ARCHIVE="$PKG_DIR/$PKG_NAME-$VERSION.tar.gz"

usage() {
    cat <<USAGE
Usage: $(basename "$0") [options]

With no options everything is built:
  - the executable for this OS      dist/$PKG_NAME (Linux) or dist/$PKG_NAME.exe (Windows)
  - the Windows executable          dist/windows/ (cross-compiled on Linux when mingw-w64 is installed)
  - the Arch Linux package          dist/*.pkg.tar.zst (Linux with makepkg only)
Targets that cannot be built on this machine are skipped with a warning.

Options (selecting any target builds only the selected ones; each must succeed):
  --bin      Build the standalone executable for this OS into dist/
  --win      Build the Windows executable into dist/windows/
  --arch     Build the Arch Linux package into dist/ (run on Arch/CachyOS)
  --install  With --arch: install the built package with pacman
  --test     Run the unit test suite before building
  --clean    Remove target/, dist/ and packaging build artifacts (alone: clean and exit)
  -h, --help Show this message
USAGE
}

require() {
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "error: '$1' is required but was not found in PATH" >&2
        exit 1
    fi
}

host_os() {
    case "$(uname -s)" in
        Linux*) echo linux ;;
        MINGW*|MSYS*|CYGWIN*) echo windows ;;
        *) echo unsupported ;;
    esac
}

check_versions() {
    if [[ "$VERSION" != "$PKGBUILD_VERSION" ]]; then
        echo "error: Cargo.toml version ($VERSION) does not match packaging/PKGBUILD pkgver ($PKGBUILD_VERSION)" >&2
        exit 1
    fi
}

clean_all() {
    echo "==> Removing target/ and dist/"
    rm -rf "$TARGET_DIR" "$DIST_DIR" "$PKG_DIR/pkg" "$PKG_DIR/src"
    rm -f "$PKG_DIR/$PKG_NAME"-*.tar.gz "$PKG_DIR"/*.pkg.tar.*
}

run_tests() {
    require cargo
    echo "==> Running tests"
    (cd "$ROOT" && cargo test --locked)
}

build_host() {
    require cargo
    local os binary
    os="$(host_os)"
    echo "==> Building $PKG_NAME $VERSION for $os (release)"
    (cd "$ROOT" && cargo build --release --locked)
    mkdir -p "$DIST_DIR"
    case "$os" in
        linux)
            binary="$TARGET_DIR/release/$PKG_NAME"
            install -m755 "$binary" "$DIST_DIR/$PKG_NAME"
            echo "==> Binary: $DIST_DIR/$PKG_NAME"
            ;;
        windows)
            binary="$TARGET_DIR/release/$PKG_NAME.exe"
            install -m755 "$binary" "$DIST_DIR/$PKG_NAME.exe"
            echo "==> Binary: $DIST_DIR/$PKG_NAME.exe"
            ;;
        *)
            echo "error: unsupported host OS '$(uname -s)'" >&2
            exit 1
            ;;
    esac
}

win_toolchain_available() {
    if [[ "$(host_os)" == "windows" ]]; then
        return 0
    fi
    command -v rustup >/dev/null 2>&1 && command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1
}

build_win() {
    require cargo
    local binary
    local stage="$DIST_DIR/windows"
    if [[ "$(host_os)" == "windows" ]]; then
        echo "==> Building $PKG_NAME $VERSION for Windows (native)"
        (cd "$ROOT" && cargo build --release --locked)
        binary="$TARGET_DIR/release/$PKG_NAME.exe"
    else
        require rustup
        require x86_64-w64-mingw32-gcc
        echo "==> Building $PKG_NAME $VERSION for Windows (cross, $WIN_TARGET)"
        rustup target add "$WIN_TARGET"
        (cd "$ROOT" && cargo build --release --locked --target "$WIN_TARGET")
        binary="$TARGET_DIR/$WIN_TARGET/release/$PKG_NAME.exe"
    fi
    rm -rf "$stage"
    mkdir -p "$stage"
    install -m755 "$binary" "$stage/$PKG_NAME.exe"
    install -m644 "$ROOT/README.md" "$stage/README.md"
    install -m644 "$ROOT/LICENSE" "$stage/LICENSE"
    echo "==> Windows folder: $stage (keep the .exe and its config next to each other)"
}

create_source_archive() {
    check_versions
    mkdir -p "$PKG_DIR"
    rm -f "$PKG_DIR/$PKG_NAME"-*.tar.gz
    echo "==> Creating source archive $(basename "$SOURCE_ARCHIVE")"
    tar -C "$ROOT" \
        --exclude='./target' \
        --exclude='./dist' \
        --exclude='./.git' \
        --exclude='./packaging/pkg' \
        --exclude='./packaging/src' \
        --exclude='./packaging/*.tar.gz' \
        --exclude='./packaging/*.pkg.tar.*' \
        --exclude='./config.toml' \
        --exclude='./instances.toml' \
        --exclude='./instances' \
        --transform "s,^\.,$PKG_NAME-$VERSION," \
        -czf "$SOURCE_ARCHIVE" .
}

build_arch() {
    if [[ "$(host_os)" != "linux" ]]; then
        echo "error: --arch must be run on Linux (Arch/CachyOS)" >&2
        exit 1
    fi
    require makepkg
    require pacman
    create_source_archive
    echo "==> Running makepkg"
    (cd "$PKG_DIR" && makepkg --force --syncdeps --needed)
    mkdir -p "$DIST_DIR"
    mv "$PKG_DIR"/"$PKG_NAME"-"$VERSION"-*.pkg.tar.* "$DIST_DIR/"
    echo "==> Package:"
    ls -1 "$DIST_DIR"/"$PKG_NAME"-"$VERSION"-*.pkg.tar.*
}

install_arch() {
    local package_file
    package_file="$(ls -1 "$DIST_DIR"/"$PKG_NAME"-"$VERSION"-*.pkg.tar.* | head -n1)"
    echo "==> Installing $(basename "$package_file")"
    sudo pacman -U --needed "$package_file"
}

DO_BIN=0
DO_WIN=0
DO_ARCH=0
DO_TEST=0
DO_INSTALL=0
DO_CLEAN=0
EXPLICIT=0

for arg in "$@"; do
    case "$arg" in
        --bin) DO_BIN=1; EXPLICIT=1 ;;
        --win) DO_WIN=1; EXPLICIT=1 ;;
        --arch) DO_ARCH=1; EXPLICIT=1 ;;
        --install) DO_INSTALL=1 ;;
        --test) DO_TEST=1 ;;
        --clean) DO_CLEAN=1 ;;
        -h|--help) usage; exit 0 ;;
        *)
            echo "error: unknown option '$arg'" >&2
            usage >&2
            exit 2
            ;;
    esac
done

if [[ "$DO_INSTALL" -eq 1 && "$DO_ARCH" -eq 0 && "$EXPLICIT" -eq 1 ]]; then
    echo "error: --install requires --arch" >&2
    exit 2
fi

if [[ "$DO_CLEAN" -eq 1 ]]; then
    clean_all
fi

if [[ "$EXPLICIT" -eq 0 && "$DO_CLEAN" -eq 1 && "$DO_TEST" -eq 0 && "$DO_INSTALL" -eq 0 ]]; then
    exit 0
fi

HOST="$(host_os)"
DEFAULT_RUN=0
if [[ "$EXPLICIT" -eq 0 ]]; then
    DEFAULT_RUN=1
    DO_BIN=1
    if [[ "$HOST" == "linux" ]]; then
        DO_WIN=1
        DO_ARCH=1
    fi
    if [[ "$DO_INSTALL" -eq 1 ]]; then
        DO_ARCH=1
    fi
fi

if [[ "$DO_TEST" -eq 1 ]]; then
    run_tests
fi

if [[ "$DO_BIN" -eq 1 ]]; then
    build_host
fi

if [[ "$DO_WIN" -eq 1 ]]; then
    if [[ "$DEFAULT_RUN" -eq 1 ]] && ! win_toolchain_available; then
        echo "==> skipping Windows build: rustup target / x86_64-w64-mingw32-gcc not found" >&2
    else
        build_win
    fi
fi

if [[ "$DO_ARCH" -eq 1 ]]; then
    if [[ "$DEFAULT_RUN" -eq 1 ]] && ! command -v makepkg >/dev/null 2>&1; then
        echo "==> skipping Arch package: makepkg not found" >&2
    else
        build_arch
        if [[ "$DO_INSTALL" -eq 1 ]]; then
            install_arch
        fi
    fi
fi
