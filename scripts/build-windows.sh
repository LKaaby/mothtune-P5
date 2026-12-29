#!/usr/bin/env bash
# Cross-build the Windows version of Mothtune on Linux, without root:
#   - llvm-mingw (Windows C/C++ compiler), standalone CMake, Windows FFmpeg (LGPL, shared)
#     and TagLib sources are expected unpacked in $W (see the download step below);
#   - Rust's Windows target comes from a user-local rustup in ~/.rustup / ~/.cargo.
# Output: release/Mothtune-<version>-portable.exe and release/Mothtune-<version>-win.zip
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
W="${MOTHTUNE_WINBUILD:-$HOME/.cache/mothtune-winbuild}"
LLVM="$(ls -d "$W"/llvm-mingw-*-x86_64 | head -1)"
CMAKE="$(ls -d "$W"/cmake-*-linux-x86_64 | head -1)"
FF="$(ls -d "$W"/ffmpeg-n9.1-*-win64-lgpl-shared-9.1 | head -1)"
TARGET=x86_64-pc-windows-gnullvm
export PATH="$LLVM/bin:$CMAKE/bin:$HOME/.cargo/bin:$PATH"

# 1. TagLib, static
if [ ! -f "$W/taglib-win/lib/libtag.a" ]; then
  cmake -S "$W/taglib-2.3.2" -B "$W/taglib-build" -DCMAKE_SYSTEM_NAME=Windows \
    -DCMAKE_C_COMPILER=x86_64-w64-mingw32-clang -DCMAKE_CXX_COMPILER=x86_64-w64-mingw32-clang++ \
    -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DBUILD_TESTING=OFF -DBUILD_EXAMPLES=OFF \
    -DBUILD_BINDINGS=OFF -DWITH_ZLIB=OFF -DCMAKE_INSTALL_PREFIX="$W/taglib-win"
  cmake --build "$W/taglib-build" -j"$(nproc)"
  cmake --install "$W/taglib-build"
fi

# 2. Rust Windows target (user-local rustup; the system Rust has no Windows std)
if ! command -v rustup >/dev/null; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal
fi
rustup target add "$TARGET"

# 3. engine.exe
sed -i "s|^prefix=.*|prefix=$FF|" "$FF"/lib/pkgconfig/*.pc
# TagLib was built without zlib, but its .pc file still lists it
sed -i -E "/^Requires/ s/\bzlib\b,? ?//" "$W/taglib-win/lib/pkgconfig/taglib.pc"
export PKG_CONFIG_ALLOW_CROSS=1
export PKG_CONFIG_PATH="$FF/lib/pkgconfig:$W/taglib-win/lib/pkgconfig"
export PKG_CONFIG_LIBDIR="$PKG_CONFIG_PATH"
export CC_x86_64_pc_windows_gnullvm=x86_64-w64-mingw32-clang
export CXX_x86_64_pc_windows_gnullvm=x86_64-w64-mingw32-clang++
export AR_x86_64_pc_windows_gnullvm=llvm-ar
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=x86_64-w64-mingw32-clang
# static C++ runtime so the engine needs no libc++/libunwind DLLs
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS="-C link-arg=-static-libstdc++ -C link-arg=-static"
(cd "$ROOT/engine" && rustup run stable cargo build --release --target "$TARGET")

# 4. stage engine + FFmpeg DLLs, build the UI, package
rm -rf "$ROOT/build/win-engine" && mkdir -p "$ROOT/build/win-engine"
cp "$ROOT/engine/target/$TARGET/release/mothtune-engine.exe" "$ROOT/build/win-engine/"
cp "$FF"/bin/{avcodec,avformat,avutil,swresample}-*.dll "$ROOT/build/win-engine/"
cp "$FF/LICENSE.txt" "$ROOT/build/win-engine/FFMPEG-LICENSE.txt"
# C++ runtime from llvm-mingw (libc++ itself depends on libunwind)
if x86_64-w64-mingw32-objdump -p "$ROOT/build/win-engine/mothtune-engine.exe" | grep -qi "libc++.dll"; then
  cp "$LLVM/x86_64-w64-mingw32/bin/"{libc++.dll,libunwind.dll} "$ROOT/build/win-engine/"
fi
echo "engine imports:"; x86_64-w64-mingw32-objdump -p "$ROOT/build/win-engine/mothtune-engine.exe" | grep "DLL Name"
cd "$ROOT"
npx vite build
# usocket (optional, Linux-only, pulled in by dbus-next) cannot be cross-compiled and is not needed
npx electron-builder --win --x64 --publish never -c.npmRebuild=false
rm -rf release/win-unpacked
ls -la release/*.exe release/*.zip
