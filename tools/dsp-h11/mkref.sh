#!/bin/bash
# Ricostruisce il riferimento minimp3 strumentato in /tmp/ref:
# tq.i32 (q Huffman), tdq.f32 (dequant), tst0/1/2.f32 (stereo, antialias, IMDCT), tpcm.s16
set -e; mkdir -p /tmp/ref; cd /tmp/ref
[ -f minimp3.h ] || curl -sSL -o minimp3.h https://raw.githubusercontent.com/lieff/minimp3/master/minimp3.h
D=$(dirname "$(readlink -f "$0")"); cp "$D/q.c" "$D/patch_minimp3.py" .
python3 patch_minimp3.py && gcc -O1 -o q q.c -lm && ./q "${1:-$D/../../usb/Toxicity by drummerbob.mp3}" tq.i32 tpcm.s16 2>/dev/null
