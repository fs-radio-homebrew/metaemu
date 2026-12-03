/* Minimal assembly trampoline for ROM boot */

	.text
	.global _rom_boot_trampoline
	.extern _rom_boot

_rom_boot_trampoline:
	/* Call the C boot function for hardware init */
	B	_rom_boot

	/* Jump to stage2 entry (returned in D0Re0) */
	MOV    PC, D0Re0
