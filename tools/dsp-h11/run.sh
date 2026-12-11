#!/bin/bash
# usage: run.sh name [ENV=val ...]
cd "/home/eddi/Technisat DigitRadio 580/metaemu"
n=$1; shift
U="$(pwd)/usb"; F="Roberts istream2 at45db 528 22nov24.BIN"
KEYS="110000000:100:-1,111000000:100:-1,112000000:100:-1,113000000:100:-1,115000000:11:3,116000000:11:-1,120000000:100:-1,121000000:100:-1,122000000:100:-1,125000000:11:3,126000000:11:-1"
env "$@" METAEMU_USB_DIR="$U" METAEMU_NO_DSP_SKIP=1 METAEMU_TMPL=${TMPL:-h11} METAEMU_KEYS="$KEYS" \
 METAEMU_KDUMP="$KD" \
 timeout 300 ./target/release/metaemu-cli run-flash -f "$F" -m ${M:-131153000} > /tmp/kd/$n.log 2>&1
grep KDUMP /tmp/kd/$n.log | sed 's/.*\[KDUMP\]/[KDUMP]/'
