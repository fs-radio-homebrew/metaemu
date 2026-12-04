rustc -O ./isu_to_flash.rs -o isu_to_flash && echo "Build OK"
# donor default: "Roberts istream2 at45db 528 22nov24.BIN" next to the tool
./isu_to_flash ir-mmi-FS2026-0500-0037_V2.10.13.EX65638-1A11.isu.bin converted.bin
