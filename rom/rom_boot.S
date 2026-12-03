/* Reset entry of the clean-room boot ROM (full LLE, no emulator hand-off).
 *
 * 1. set up a ROM stack in on-chip SRAM
 * 2. call _rom_boot() (rom.c): hardware init, load the block chain at
 *    0xE0000000, write the boot-device descriptor; it returns the boot flags
 *    read from the board boot-mode straps (EMU_STRAP, see rom.c)
 * 3. jump to the stage2 loader at 0xE0000000 with the ROM->stage2 ABI
 *    (reconstructed from stage2_loader 0x00-0x104):
 *      D1Ar1 = boot-device descriptor   (0xE00F0000)
 *      D0Ar2 = boot flags: (f>>20)&3 == 1 or (f>>18)&3 == 3 -> image A (DFU)
 *                          otherwise                       -> image B
 *      D1Ar3 = end of the loaded blob   (stored by rom_boot at ROM_BLOB_END)
 */

	.text
	.global _rom_boot_trampoline
	.extern _rom_boot

#define ROM_STACK	0x8001C000	/* SRAM, grows up                    */

_rom_boot_trampoline:
	MOVT	A0StP,#HI(ROM_STACK)
	ADD	A0StP,A0StP,#LO(ROM_STACK)
	CALLR	D1RtP,_rom_boot
	/* D0Re0 = boot flags */
	MOV	D0Ar2,D0Re0
	MOVT	D1Ar1,#0xE00F		/* boot descriptor 0xE00F0000 */
	ADD	D1Ar1,D1Ar1,#0
	MOVT	D1Ar3,#0x8001		/* ROM_BLOB_END = 0x80010810   */
	ADD	D1Ar3,D1Ar3,#0x0810
	GETD	D1Ar3,[D1Ar3]
	MOVT	D1RtP,#0xE000		/* stage2 loader entry          */
	ADD	D1RtP,D1RtP,#0
	MOV	PC,D1RtP
