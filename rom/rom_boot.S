/* Assembly trampoline for the clean-room boot ROM.
 * _rom_boot() (rom.c) performs all hardware init and returns with D1RtP
 * still holding the stage2 loader entry (0xE0000000, pre-loaded by the
 * loader), so the return itself lands on stage2. The explicit jump is a
 * fallback for the case where the C code clobbers D1RtP.
 */

	.text
	.global _rom_boot_trampoline
	.extern _rom_boot

_rom_boot_trampoline:
	B	_rom_boot
	MOV	PC,D1RtP
