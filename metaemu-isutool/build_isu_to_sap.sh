#!/usr/bin/env bash
set -e
cd "$(dirname "$0")"
rustc -O isu_to_sap.rs -o isu_to_sap && echo "Build OK"
./isu_to_sap ir-mmi-FS2026-0500-0037_V2.10.13.EX65638-1A11.isu.bin ir-mmi-FS2026-0500-0037_V2.10.13.EX65638-1A11.sap.bin
xxd -l 32 ir-mmi-FS2026-0500-0037_V2.10.13.EX65638-1A11.sap.bin
