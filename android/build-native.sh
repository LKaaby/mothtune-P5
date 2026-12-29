#!/usr/bin/env bash
# Builds the engine for Android: app/src/main/jniLibs/<abi>/libmothtune_engine.so
#
# Needs: the Android SDK with NDK 29, rustup with the targets
# aarch64-linux-android and armv7-linux-androideabi, make, curl.
# FFmpeg (audio only, LGPL) and TagLib are downloaded and built on first use.
#
# Usage:  ./build-native.sh [arm64-v8a] [armeabi-v7a]     (default: both)
set -euo pipefail
cd "$(dirname "$0")"
ROOT=$PWD
DEPS=$ROOT/.deps
SDK=${ANDROID_HOME:-$HOME/Android/Sdk}
NDK=${ANDROID_NDK_HOME:-$SDK/ndk/29.0.14206865}
BIN=$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin
API=29
JOBS=${JOBS:-$(nproc)}
FFMPEG=9.0.3
TAGLIB=2.3.2
TAGLIB_SHA=3ca2d8afaa7f1cf7f6ed10e511ebc368bfacd6dcaa3dbfa690b89e502e8963dc
[ -d "$BIN" ] || { echo "Android NDK not found at $NDK"; exit 1; }
# a rustup toolchain, also where the system has its own Rust
export PATH="$HOME/.cargo/bin:$PATH"

DEMUXERS=aac,ac3,aiff,ape,asf,caf,dsf,dts,eac3,flac,iff,matroska,mov,mp3,mpc,mpc8,ogg,tak,tta,w64,wav,wv
DECODERS=aac,aac_latm,ac3,alac,ape,dca,dsd_lsbf,dsd_lsbf_planar,dsd_msbf,dsd_msbf_planar,eac3,flac,mp2float,mp3float,mpc7,mpc8,opus,speex,tak,tta,vorbis,wavpack,wmalossless,wmapro,wmav1,wmav2,wmavoice,adpcm_ima_wav,adpcm_ms,pcm_alaw,pcm_mulaw,pcm_f32be,pcm_f32le,pcm_f64be,pcm_f64le,pcm_s16be,pcm_s16le,pcm_s24be,pcm_s24le,pcm_s32be,pcm_s32le,pcm_s8,pcm_u8
PARSERS=aac,aac_latm,ac3,dca,flac,mpegaudio,opus,tak,vorbis

sources() {
  mkdir -p "$DEPS/dl" "$DEPS/src"
  cd "$DEPS/dl"
  [ -f ffmpeg-$FFMPEG.tar.xz ] || curl -fL --retry 3 -O https://ffmpeg.org/releases/ffmpeg-$FFMPEG.tar.xz
  [ -f taglib-$TAGLIB.tar.gz ] || curl -fL --retry 3 -O https://taglib.org/releases/taglib-$TAGLIB.tar.gz
  echo "$TAGLIB_SHA  taglib-$TAGLIB.tar.gz" | sha256sum -c --quiet
  [ -d "$DEPS/src/ffmpeg-$FFMPEG" ] || tar -C "$DEPS/src" -xf ffmpeg-$FFMPEG.tar.xz
  [ -d "$DEPS/src/taglib-$TAGLIB" ] || tar -C "$DEPS/src" -xf taglib-$TAGLIB.tar.gz
}

build() {
  local abi=$1 triple arch cpu rust
  case $abi in
    arm64-v8a) triple=aarch64-linux-android arch=aarch64 cpu=armv8-a rust=aarch64-linux-android ;;
    armeabi-v7a) triple=armv7a-linux-androideabi arch=arm cpu=armv7-a rust=armv7-linux-androideabi ;;
    *) echo "unknown ABI $abi"; exit 1 ;;
  esac
  local cc=$BIN/$triple$API-clang out=$DEPS/$abi
  mkdir -p "$out/lib/pkgconfig"

  if [ ! -f "$out/.ffmpeg-$FFMPEG" ]; then
    echo "==> [$abi] FFmpeg"
    mkdir -p "$out/ffmpeg" && cd "$out/ffmpeg"
    "$DEPS/src/ffmpeg-$FFMPEG/configure" --prefix="$out" --target-os=android --enable-cross-compile \
      --arch=$arch --cpu=$cpu --cc="$cc" --cxx="$cc++" --ar="$BIN/llvm-ar" --nm="$BIN/llvm-nm" --ranlib="$BIN/llvm-ranlib" --strip="$BIN/llvm-strip" \
      --enable-static --disable-shared --enable-pic --enable-neon --disable-debug --disable-doc --disable-programs --disable-autodetect \
      --disable-everything --disable-network --disable-avdevice --disable-avfilter --disable-swscale \
      --enable-protocol=file --enable-demuxer=$DEMUXERS --enable-decoder=$DECODERS --enable-parser=$PARSERS > configure.log
    make -j"$JOBS" > make.log 2>&1 || { tail -30 make.log; exit 1; }
    make install > /dev/null
    touch "$out/.ffmpeg-$FFMPEG"
  fi

  if [ ! -f "$out/.taglib-$TAGLIB" ]; then
    # compiled directly: a plain list of files, not worth needing CMake for
    echo "==> [$abi] TagLib"
    local src=$DEPS/src/taglib-$TAGLIB obj=$out/taglib
    mkdir -p "$obj" "$out/include/taglib"
    printf '%s\n' '#define HAVE_ZLIB 1' '#define HAVE_GCC_BYTESWAP 1' > "$obj/config.h"
    printf '%s\n' '#define TAGLIB_WITH_APE 1' '#define TAGLIB_WITH_ASF 1' '#define TAGLIB_WITH_DSF 1' '#define TAGLIB_WITH_MATROSKA 1' '#define TAGLIB_WITH_MOD 1' \
      '#define TAGLIB_WITH_MP4 1' '#define TAGLIB_WITH_RIFF 1' '#define TAGLIB_WITH_SHORTEN 1' '#define TAGLIB_WITH_TRUEAUDIO 1' '#define TAGLIB_WITH_VORBIS 1' > "$obj/taglib_config.h"
    local inc="-I$obj -I$src/3rdparty/utfcpp/source"
    while read -r d; do inc="$inc -I$d"; done < <(find "$src/taglib" -type d)
    (cd "$src/taglib" && find . -name '*.cpp' | sed 's,^\./,,') |
      CXX="$cc++" INC="$inc" SRC="$src/taglib" OBJ="$obj" xargs -P "$JOBS" -I{} sh -c \
      '$CXX -std=c++17 -O2 -fPIC -DHAVE_CONFIG_H -DTAGLIB_STATIC $INC -c "$SRC/{}" -o "$OBJ/$(echo {} | tr / _).o"'
    rm -f "$out/lib/libtag.a"
    "$BIN/llvm-ar" rcs "$out/lib/libtag.a" "$obj"/*.o
    find "$src/taglib" \( -name '*.h' -o -name '*.tcc' \) -exec cp {} "$out/include/taglib/" \;
    cp "$obj/taglib_config.h" "$out/include/taglib/"
    printf 'Name: TagLib\nDescription: tags\nVersion: %s\nLibs: -L%s -ltag\nCflags: -I%s -I%s\n' \
      $TAGLIB "$out/lib" "$out/include" "$out/include/taglib" > "$out/lib/pkgconfig/taglib.pc"
    touch "$out/.taglib-$TAGLIB"
  fi

  echo "==> [$abi] engine"
  # -Bsymbolic: FFmpeg's assembly refers to its own tables directly
  local U=${rust//-/_} V
  V=$(echo "$U" | tr a-z A-Z)
  env "CC_$U=$cc" "CXX_$U=$cc++" "AR_$U=$BIN/llvm-ar" "CARGO_TARGET_${V}_LINKER=$cc" \
    PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_LIBDIR="$out/lib/pkgconfig" CARGO_TARGET_DIR="$DEPS/target-$abi" CXXFLAGS="-DTAGLIB_STATIC" \
    RUSTFLAGS="-L native=$out/lib -C link-arg=-Wl,-Bsymbolic" \
    cargo rustc --release --lib --crate-type cdylib --target $rust --manifest-path "$ROOT/../engine/Cargo.toml" -j "$JOBS"
  mkdir -p "$ROOT/app/src/main/jniLibs/$abi"
  "$BIN/llvm-strip" -o "$ROOT/app/src/main/jniLibs/$abi/libmothtune_engine.so" "$DEPS/target-$abi/$rust/release/libmothtune_engine.so"
}

sources
[ $# -gt 0 ] || set -- arm64-v8a armeabi-v7a
for abi in "$@"; do (build "$abi"); done
