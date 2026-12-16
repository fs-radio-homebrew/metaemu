/* stage2.ld — link stage2 at its run address 0xE0000000.
 * The image is exactly 0xEC0 bytes: code (0x000..0x11F) followed by zero
 * padding, emitted here by the linker (no post-processing step needed).
 */
OUTPUT_ARCH(metag)
ENTRY(_stage2_reset)
STAGE2_SIZE = 0xEC0;
SECTIONS
{
	. = 0xE0000000;
	.text : {
		*(.text.startup_vectors)
		*(.text.crt0)
		*(.text.dispatch_stub)
		*(.text.clock_init)
		*(.text.memcpy)
		*(.text.dispatch)
		*(.data.image)
		ASSERT(. - ADDR(.text) <= STAGE2_SIZE, "stage2: code exceeds 0xEC0 bytes");
		FILL(0x00000000);
		. = STAGE2_SIZE;
	}
	/DISCARD/ : { *(.comment) *(.note*) }
}
