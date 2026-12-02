METAEMU_TRACE_STRINGS=1 \
METAEMU_BOOT_IMAGE=A METAEMU_USB_HOST=1 METAEMU_USB_UPLOAD=1 METAEMU_USB_UPLOAD_OUTPUT=out.sap.bin   ./target/release/metaemu-cli run-flash --flash "../dump/Roberts istream2 at45db 528 22nov24.BIN" 2>&1
