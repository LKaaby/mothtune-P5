#!/usr/bin/env bash
# Generates short tagged test files in every format FFmpeg can encode.
set -e
cd "$(dirname "$0")/fixtures"
M=(-metadata title=Tone -metadata artist=Tester -metadata album=8f4c2a5e-1111-4222-8333-944455556666 -metadata genre=Test -metadata track=3)
gen() { local out=$1; shift; ffmpeg -v error -y -f lavfi -i "sine=frequency=440:duration=3:sample_rate=${RATE:-44100}" -ac 2 "${M[@]}" "$@" "$out"; }
gen t.flac
gen t_alac.m4a -c:a alac
gen t.wav
gen t.aiff -write_id3v2 1
gen t.wv
gen t.mp3 -c:a libmp3lame -b:a 192k
gen t_aac.m4a -c:a aac -b:a 160k
gen t.ogg -c:a libvorbis
RATE=48000 gen t.opus -c:a libopus
gen t.wma -c:a wmav2
# 24-bit / 96 kHz FLAC
RATE=96000 gen t_hires.flac -sample_fmt s32 -bits_per_raw_sample 24
