#!/usr/bin/env bash
# isu_to_sap.sh — Convert FS2026 .isu.bin firmware to .sap.bin
# Usage: ./isu_to_sap.sh input.isu output.sap
set -e
in="$1"; out="$2"; data=$(wc -c < "$in"); 
if [ "$data" -lt 128 ]; then echo "Input too small"; exit 1; fi
header=76; body_len=$((data - header - 16)); body=$(dd if="$in" bs=1 skip=$header count=$body_len 2>/dev/null); 
md5=$(python3 -c "import hashlib; d=open('$in','rb').read(); print(hashlib.md5(d[header:header+body_len]).hexdigest())"); 
printf '%s' "$body" > "$out"; printf '%s' "$md5" >> "$out"; echo "Wrote $out ($body_len + 16 = $((body_len + 16)) bytes)"
