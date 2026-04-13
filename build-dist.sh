#!/usr/bin/env bash
# =============================================================================
# FYDB 跨平台构建脚本 — 一键编译 macOS / Linux / Windows
# =============================================================================
#
# 用法:
#   bash build-dist.sh              # 编译全部三个平台
#   bash build-dist.sh macos        # 只编译 macOS
#   bash build-dist.sh linux        # 只编译 Linux
#   bash build-dist.sh windows      # 只编译 Windows
#
# 前置依赖:
#   brew install zig
#   cargo install cargo-zigbuild
#   rustup target add x86_64-unknown-linux-gnu x86_64-pc-windows-gnu
#
# 输出目录:
#   dist/
#   ├── macos-arm64/        ← macOS Apple Silicon (M1/M2/M3)
#   │   ├── fydb-server
#   │   ├── fydb-cli
#   │   ├── fydb-setup
#   │   ├── server.toml.example
#   │   └── README.md
#   ├── linux-x86_64/       ← Linux (Ubuntu/Debian/CentOS...)
#   │   ├── fydb-server
#   │   ├── fydb-cli
#   │   ├── fydb-setup
#   │   ├── server.toml.example
#   │   └── README.md
#   └── windows-x86_64/     ← Windows 10/11
#       ├── fydb-server.exe
#       ├── fydb-cli.exe
#       ├── fydb-setup.exe
#       ├── server.toml.example
#       └── README.md
# =============================================================================

set -euo pipefail

GREEN='\033[32m'
YELLOW='\033[33m'
CYAN='\033[36m'
BOLD='\033[1m'
DIM='\033[2m'
RESET='\033[0m'

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

CRATES="-p fydb-server -p fydb-cli -p fydb-setup"
DIST_DIR="dist"
BUILD_TARGETS="${1:-all}"

echo ""
echo -e "${BOLD}${CYAN}════════════════════════════════════════════════════════${RESET}"
echo -e "${BOLD}${CYAN}    FYDB Cross-Platform Build Script${RESET}"
echo -e "${BOLD}${CYAN}════════════════════════════════════════════════════════${RESET}"
echo ""

# ── Check tools ──────────────────────────────────────────────────────────────

check_tool() {
    if ! command -v "$1" &>/dev/null; then
        echo -e "  ${YELLOW}[!] $1 not found. $2${RESET}"
        return 1
    fi
    return 0
}

check_tool cargo "Install from https://rustup.rs" || exit 1

NEED_ZIGBUILD=false
if [[ "$BUILD_TARGETS" == "all" || "$BUILD_TARGETS" == "linux" || "$BUILD_TARGETS" == "windows" ]]; then
    NEED_ZIGBUILD=true
fi

if $NEED_ZIGBUILD; then
    if ! check_tool cargo-zigbuild "Install: cargo install cargo-zigbuild"; then
        echo -e "  ${YELLOW}Installing cargo-zigbuild...${RESET}"
        cargo install cargo-zigbuild
    fi
    if ! check_tool zig "Install: brew install zig (macOS) or see https://ziglang.org"; then
        echo -e "  ${YELLOW}Installing zig via brew...${RESET}"
        brew install zig
    fi
fi

echo -e "  ${GREEN}[OK]${RESET} Build tools ready"
echo ""

# ── Build functions ──────────────────────────────────────────────────────────

build_macos() {
    echo -e "  ${BOLD}Building: macOS (Apple Silicon arm64)${RESET}"
    cargo build --release $CRATES 2>&1 | grep -E '^(Compiling|Finished|error)' | tail -5 || true
    
    local dir="$DIST_DIR/macos-arm64"
    rm -rf "$dir" && mkdir -p "$dir"
    cp target/release/fydb-server  "$dir/"
    cp target/release/fydb-cli     "$dir/"
    cp target/release/fydb-setup   "$dir/"
    cp config/server.toml.example  "$dir/"
    cp README.md                   "$dir/"
    chmod +x "$dir"/fydb-*
    
    echo -e "  ${GREEN}[OK]${RESET} macOS arm64 → $dir/"
    ls -lh "$dir"/fydb-server | awk '{print "       fydb-server  " $5}'
    echo ""
}

build_linux() {
    local target="x86_64-unknown-linux-gnu"
    echo -e "  ${BOLD}Building: Linux (x86_64)${RESET}"
    
    # Ensure target installed
    rustup target add "$target" 2>/dev/null || true
    cargo zigbuild --release --target "$target" $CRATES 2>&1 | grep -E '^(Compiling|Finished|error)' | tail -5 || true
    
    local dir="$DIST_DIR/linux-x86_64"
    rm -rf "$dir" && mkdir -p "$dir"
    cp "target/$target/release/fydb-server"  "$dir/"
    cp "target/$target/release/fydb-cli"     "$dir/"
    cp "target/$target/release/fydb-setup"   "$dir/"
    cp config/server.toml.example            "$dir/"
    cp README.md                             "$dir/"
    chmod +x "$dir"/fydb-*
    
    echo -e "  ${GREEN}[OK]${RESET} Linux x86_64 → $dir/"
    ls -lh "$dir"/fydb-server | awk '{print "       fydb-server  " $5}'
    echo ""
}

build_windows() {
    local target="x86_64-pc-windows-gnu"
    echo -e "  ${BOLD}Building: Windows (x86_64)${RESET}"
    
    # Ensure target installed
    rustup target add "$target" 2>/dev/null || true
    cargo zigbuild --release --target "$target" $CRATES 2>&1 | grep -E '^(Compiling|Finished|error)' | tail -5 || true
    
    local dir="$DIST_DIR/windows-x86_64"
    rm -rf "$dir" && mkdir -p "$dir"
    cp "target/$target/release/fydb-server.exe"  "$dir/"
    cp "target/$target/release/fydb-cli.exe"     "$dir/"
    cp "target/$target/release/fydb-setup.exe"   "$dir/"
    cp config/server.toml.example                "$dir/"
    cp README.md                                 "$dir/"
    
    echo -e "  ${GREEN}[OK]${RESET} Windows x86_64 → $dir/"
    ls -lh "$dir"/fydb-server.exe | awk '{print "       fydb-server.exe  " $5}'
    echo ""
}

# ── Execute builds ───────────────────────────────────────────────────────────

mkdir -p "$DIST_DIR"

case "$BUILD_TARGETS" in
    all)
        build_macos
        build_linux
        build_windows
        ;;
    macos)
        build_macos
        ;;
    linux)
        build_linux
        ;;
    windows)
        build_windows
        ;;
    *)
        echo -e "  ${YELLOW}Unknown target: $BUILD_TARGETS${RESET}"
        echo "  Usage: bash build-dist.sh [all|macos|linux|windows]"
        exit 1
        ;;
esac

# ── Summary ──────────────────────────────────────────────────────────────────

echo -e "${BOLD}${GREEN}════════════════════════════════════════════════════════${RESET}"
echo -e "${BOLD}${GREEN}    Build Complete!${RESET}"
echo -e "${BOLD}${GREEN}════════════════════════════════════════════════════════${RESET}"
echo ""
echo -e "  输出目录: ${BOLD}$DIST_DIR/${RESET}"
echo ""

if [ -d "$DIST_DIR/macos-arm64" ]; then
    echo -e "  ${CYAN}macOS (Apple Silicon):${RESET}"
    echo "    cd dist/macos-arm64 && ./fydb-setup"
    echo ""
fi

if [ -d "$DIST_DIR/linux-x86_64" ]; then
    echo -e "  ${CYAN}Linux (x86_64):${RESET}"
    echo "    scp -r dist/linux-x86_64/ user@server:~/fydb/"
    echo "    ssh user@server 'cd ~/fydb && ./fydb-setup'"
    echo ""
fi

if [ -d "$DIST_DIR/windows-x86_64" ]; then
    echo -e "  ${CYAN}Windows (x86_64):${RESET}"
    echo "    把 dist/windows-x86_64/ 文件夹复制到 Windows 电脑"
    echo "    右键 PowerShell → 以管理员身份运行 → .\\fydb-setup.exe"
    echo ""
fi

echo -e "  ${DIM}打包发布: cd dist && tar czf fydb-macos-arm64.tar.gz macos-arm64/${RESET}"
echo -e "  ${DIM}         cd dist && tar czf fydb-linux-x86_64.tar.gz linux-x86_64/${RESET}"
echo -e "  ${DIM}         cd dist && zip -r fydb-windows-x86_64.zip windows-x86_64/${RESET}"
echo ""
