/* startup_vectors.S — reset vector and alt entry (0x0000 - 0x001C) */

	.section .text.startup_vectors
	.global _stage2_reset
	.global _stage2_entry_alt

/* Primary entry at 0x0: branch to 0x14 with delay-slot NOP */
_stage2_reset:
	B	_stage2_save_end		/* 0x0: a00000a0 */
	NOP				/* 0x4: a0fffffe */

/* Alternative entry at 0x8: sets D1RtP=0xE0000000 and falls through to main */
_stage2_entry_alt:
	MOVT	D1RtP,#0xE000		/* 0x8: 03270005 */
	ADD	D1RtP,D1RtP,#0		/* 0xc: 03200000 */
	B	_stage2_main		/* 0x10: a0000060 */

/* 0x14: reset path. Save the ROM's load-end address (D1Ar3) in D0.7 (used by
 * the dispatcher to size the imageB copy), then continue at the alt entry.
 * MOVA = unconditional unit-to-unit MOV (0xA3 U2U encoding, as in the ROM
 * build); plain MOV would pick the ALU form 0x00381405.
 */
_stage2_save_end:
	MOVA	D0.7,D1Ar3		/* 0x14: a311c820 */
	B	_stage2_entry_alt	/* 0x18: a0ffff80 */

/* Main entry at 0x1C */
_stage2_main:
