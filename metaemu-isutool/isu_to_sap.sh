#!/usr/bin/env bash
# isu_to_sap.sh — .isu.bin -> .sap.bin (sap = isu[hdrlen..], hdrlen = u32 @4,
# MD5(sap) stored in the 16 bytes before the payload). Usage: in.isu out.sap
set -e
python3 - "$1" "$2" <<'PY'
import sys, struct, hashlib
d = open(sys.argv[1], 'rb').read(); h = struct.unpack('<I', d[4:8])[0]; sap = d[h:]
if hashlib.md5(sap).digest() != d[h-16:h]: sys.exit("MD5 mismatch")
open(sys.argv[2], 'wb').write(sap); print(f"MD5 OK, wrote {sys.argv[2]} ({len(sap)} bytes)")
PY
