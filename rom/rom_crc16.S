/* CRC-16/CCITT-FALSE (poly 0x1021, MSB first, no reflection, no xorout).
 * Contract: crc16(buf=D1Ar1, len=D0Ar2, init=D1Ar3) -> D0Re0.
 * Users:
 *  - rom_block_check: CRC over a whole AT45 record incl. its CRC field;
 *    a valid record yields the residue 0x1D0F (checked on all 24 records
 *    of the 0037 dump).
 *  - stage3 (ROM API slot 0x1b8): crc16(0xB0000000, size, 0xFFFF) over the
 *    "FSH1" image payload, compared with the 16-bit CRC in its header.
 * Written in assembly: the C version mis-compiles with metag-gcc 4.2.4
 * (the loop is turned into a TXSTAT poll).
 */

	.text
	.global _rom_crc16

_rom_crc16:
	MOV	D0Re0, D1Ar3		/* crc = init */
	CMP	D0Ar2, #0
	BEQ	$Ldone
$Lbyte:
	GETB	D0Ar4, [D1Ar1++]
	LSL	D0Ar4, D0Ar4, #8
	XOR	D0Re0, D0Re0, D0Ar4	/* crc ^= byte << 8 */
	MOV	D0Ar6, #8
$Lbit:
	LSL	D0Re0, D0Re0, #1
	TSTT	D0Re0, #0x1		/* bit 16 = shifted-out MSB */
	BZ	$Lnox
	XOR	D0Re0, D0Re0, #0x1021
$Lnox:
	LSL	D0Re0, D0Re0, #16	/* keep 16 bits */
	LSR	D0Re0, D0Re0, #16
	SUBS	D0Ar6, D0Ar6, #1
	BNE	$Lbit
	SUBS	D0Ar2, D0Ar2, #1
	BNE	$Lbyte
$Ldone:
	MOV	PC, D1RtP
