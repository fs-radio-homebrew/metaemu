/* Clean-room replacement for the FS2026 (Chorus 3) on-chip boot ROM.
 * The real ROM was never dumped. Entry points are the addresses the flash
 * code jumps to (image B trampolines: MOVT A0.3,#0x8000 ; JUMP A0.3,#off).
 * Each routine is reconstructed from its observed contract; unknown entries
 * park in rom_unimpl_<off> (a named spin) so traces show which one is hit.
 * Executed instruction-by-instruction by metaemu (LLE, no interception). */
	.text
	.extern _rom_block_check
	.extern _rom_delay_unit
	.extern _rom_crc16
	.global _rom_start
_rom_start:
	.org 0x0000
	MOV    D0.3, #0              /* D0Ar2 = 0 -> Image B (normal boot) */
	MOVT   A0.3, #0xE000        /* A0.3 = 0xE0000000 (stage2_loader base) */
	ADD    A0.3, A0.3, #0x0     /* A0.3 = 0xE0000000 */
	; READ GPIO pin 0x02047154 bit0 for boot mode (Image A DFU vs normal)
	GETW   D0.5, [A0.2]
	CMP   D0.5, #0
	JNE   D0.3, D0.5            /* if GPIO bit0 == 1 -> Image A (DFU) */
	B	_rom_block_check	/* type-5 record block validation */
	.org 0x0014
	B	_rom_delay_unit		/* script op 0: one delay unit */
	.org 0x003c
	B	rom_unimpl_003c
	.org 0x1034
	B	rom_unimpl_1034
	.org 0x1038
	B	rom_unimpl_1038

	/* ROM function area 0x80002000+ (reached through the RAM vector table
	   0x80010004+ and through pointers such as [A1GbP+0x20] in stage3). */
	.org 0x21b4
	B	_rom_crc16		/* crc16(buf, len, init): CCITT-FALSE */

	.org 0x4000
rom_unimpl_0000: B rom_unimpl_0000
rom_unimpl_0018: B rom_unimpl_0018
rom_unimpl_003c: B rom_unimpl_003c
rom_unimpl_1034: B rom_unimpl_1034
rom_unimpl_1038: B rom_unimpl_1038
