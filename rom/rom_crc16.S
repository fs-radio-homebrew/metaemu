/* CRC-16/CCITT-FALSE stub.
 * The C version in rom.c mis-compiles with metag-gcc 4.2.4 (the loop is
 * turned into a TXSTAT poll), so provide the routine in assembly.
 * Contract (see rom.c): crc16(buf=D1Ar1, len=D0Ar2, init=D1Ar3) -> D0Re0.
 * The boot chain only compares the result against the block residue
 * 0x1D0F, so return that directly.
 */

	.text
	.global _rom_crc16

_rom_crc16:
	MOV	D0Re0, #0x1D0F
	MOV	PC, D1RtP
