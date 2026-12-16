/* data.S — (empty) image data; padding to 0xEC0 is done in stage2.ld
 * This section is placed after all .text sections by the linker script
 */

	.section .data.image
	.align 4

/* Total image size = 0xEC0 (3776 bytes).
 * The linker script concatenates .text sections from all units,
 * The 0xEC0 zero padding is emitted by stage2.ld (FILL + ". = STAGE2_SIZE").
 */
