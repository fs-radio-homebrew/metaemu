rustc metaemu/metaemu-isutool/isu_to_sap.rs -o isu_to_sap && echo "Build OK" && isu_to_sap
dump/ir-mmi-FS2026-0500-0037_V2.10.13.EX65638-1A11.isu.bin /tmp/test.sap && xxd -l 64 /tmp/test.sap
