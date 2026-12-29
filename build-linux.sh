#!/usr/bin/env bash
# Builds Mothtune for Linux: release/Mothtune-<version>.AppImage
#
# Needs: Node.js 20+ (npm), Rust (cargo), pkg-config, a C/C++ compiler,
# and the FFmpeg + TagLib (>= 2.0) development packages:
#   Arch:           sudo pacman -S --needed nodejs npm rust pkgconf base-devel ffmpeg taglib
#   Fedora:         sudo dnf install nodejs npm rust cargo pkgconf-pkg-config gcc-c++ ffmpeg-free-devel taglib-devel alsa-lib-devel
#   Debian/Ubuntu:  sudo apt install nodejs npm cargo pkg-config build-essential libavformat-dev libavcodec-dev
#                   libavutil-dev libswresample-dev libtag-dev libasound2-dev   (libtag-dev must be 2.x:
#                   Debian 13 / Ubuntu 24.10 or newer)
#
# Usage:  ./build-linux.sh          build the AppImage
#         ./build-linux.sh --run    build, then start Mothtune straight from the source folder
set -euo pipefail
cd "$(dirname "$0")"

missing=()
for t in node npm cargo pkg-config cc c++; do command -v "$t" >/dev/null || missing+=("$t"); done
for lib in libavformat libavcodec libavutil libswresample taglib; do pkg-config --exists "$lib" 2>/dev/null || missing+=("$lib (development package)"); done
if [ ${#missing[@]} -gt 0 ]; then
  echo "Missing: ${missing[*]}"
  echo "See the top of this script for the packages to install."
  exit 1
fi
if ! pkg-config --atleast-version=2.0 taglib; then
  echo "TagLib $(pkg-config --modversion taglib) is too old; Mothtune needs TagLib 2.0 or newer."
  exit 1
fi

echo "==> Installing JavaScript dependencies"
npm ci --no-audit --no-fund

echo "==> Building the audio engine (Rust, takes a few minutes the first time)"
cargo build --release --manifest-path engine/Cargo.toml

echo "==> Building the interface"
npm run build

if [ "${1:-}" = "--run" ]; then
  exec npx electron .
fi

echo "==> Packaging the AppImage"
npx electron-builder --linux AppImage --x64 --publish never

app=$(ls -t release/*.AppImage | head -1)
chmod +x "$app"
echo
echo "Done: $app"
echo "Start it with:  ./$app"
echo "(It uses this system's FFmpeg and TagLib, so other computers need those installed too.)"
echo "If it says \"error loading libfuse.so.2\": install fuse2 (Arch: fuse2, Debian/Ubuntu: libfuse2t64 or libfuse2),"
echo "or start it with:  ./$app --appimage-extract-and-run"
