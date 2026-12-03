F="Roberts istream2 at45db 528 22nov24.BIN"
METAEMU_BOOT_IMAGE=B METAEMU_DEBUG_UART=1 timeout 300 \
./target/release/metaemu-cli run-flash-rom -f "$F" -m 30000000