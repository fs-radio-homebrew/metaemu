/* imageB.ld -- link imageB at its run address 0xE0000000 */
OUTPUT_ARCH(metag)
ENTRY(_reset_vector)
SECTIONS
{
	. = 0xE0000000;
	.text : {
		*(.text.startup_vectors)
		*(.text.crt0)
		*(.text.core_mem)
		*(.text.spi_flash)
		*(.text.flash_read)
		*(.text.ldr_boot)
		*(.text.boot_mode)
	}
	.data : { *(.data.image) }
	/DISCARD/ : { *(.comment) *(.note*) }
}
