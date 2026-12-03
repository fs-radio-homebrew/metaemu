/* Assembly trampoline for ROM boot - sets up registers and jumps to stage2 */

	.text
	.global _rom_boot_trampoline
	.extern _rom_boot

_rom_boot_trampoline:
	/* Call the C boot function for hardware init */
	B	_rom_boot

	/* After rom_boot returns, stage2 entry is in D0Re0.
	 * Boot mode is in D0Ar2 (set by loader: 0 = normal, 0x100000 = DFU).
	 * D1RtP should be 0xE0001D88 for imageB .data destination.
	 * D1.7 should be 0xE0001D88 for stage2 restore.
	 */

	/* D0Ar2 is already set by loader (0 = normal, 0x100000 = DFU) */

	/* D1RtP = imageB .data destination (0xE0001D88) */
	MOVT   D1RtP, #0xE000
	ADD    D1RtP, #0x1D88

	/* D1.7 = save D1RtP for stage2 restore */
	MOVT   D1_7, #0xE000
	ADD    D1_7, #0x1D88

	/* TXENABLE = 1, TXMODE = 0xC */
	MOVT   D0_8, #0
	ADD    D0_8, #0x0C01
	MOV    TXENABLE, D0_8

	/* Jump to stage2 entry (returned in D0Re0) */
	MOV    PC, D0Re0
