/* flash_read.S -- memory-mapped flash readers + LDR record reader
 * imageB (init stage / LDR boot loader) 0xe0000cc0..0xe0000e30
 * Symbolic metag assembly of the original binary: byte-exact.
 * MOVA = unconditional unit-to-unit MOV (0xA3 U2U encoding); plain MOV would
 * pick the ALU form, so MOVA is used where the original has the U2U word. */
	.section .text.flash_read,"ax"


/* 0xe0000cc0 memcpy from memory-mapped flash at (addr-0x40000000) ; returns 0x14 */
	.global mmap_flash_read_cs0
	.type mmap_flash_read_cs0,@function
mmap_flash_read_cs0:
	MOVA	D0Ar2,D1Ar5	! 0xa308c820: unit-to-unit MOV (U2U form)
	ADDT D0Ar2,D0Ar2,#0xc000
	AND D1Ar1,D0Ar4,#0x3
	AND D0Ar4,D0Ar4,#-4
	CMP D0Ar4,#0
	BLE loc_00d08
	SUB D0FrT,D0Ar4,#0x1
	LSR D0FrT,D0FrT,#0x2
	MOV TXRPT,D0FrT
	SUB D0FrT,D0Ar4,#0x4
	MOV D0Ar4,TXRPT
	CMP D0FrT,#-4
	MOV D0FrT,#0
	MOVGT D0FrT,D0Ar4
	MOV TXRPT,D0FrT
	.global loc_00cfc
loc_00cfc:
	GETD D0FrT,[D0Ar2++]
	SETD [D1Ar3++],D0FrT
	BR loc_00cfc
	.global loc_00d08
loc_00d08:
	CMP D1Ar1,#0
	BLE loc_00d24
	MOV D0Ar4,D0Ar2
	SUB TXRPT,D1Ar1,#0x1
	.global loc_00d18
loc_00d18:
	GETB D0FrT,[D0Ar4++]
	SETB [D1Ar3++],D0FrT
	BR loc_00d18
	.global loc_00d24
loc_00d24:
	MOV D0Re0,#0x14
	MOV PC,D1RtP

/* 0xe0000d2c memcpy from memory-mapped flash at (addr-0x3F000000) ; returns 0x14 */
	.global mmap_flash_read_cs1
	.type mmap_flash_read_cs1,@function
mmap_flash_read_cs1:
	MOVA	D0Ar2,D1Ar5	! 0xa308c820: unit-to-unit MOV (U2U form)
	ADDT D0Ar2,D0Ar2,#0xc100
	AND D1Ar1,D0Ar4,#0x3
	AND D0Ar4,D0Ar4,#-4
	CMP D0Ar4,#0
	BLE loc_00d74
	SUB D0FrT,D0Ar4,#0x1
	LSR D0FrT,D0FrT,#0x2
	MOV TXRPT,D0FrT
	SUB D0FrT,D0Ar4,#0x4
	MOV D0Ar4,TXRPT
	CMP D0FrT,#-4
	MOV D0FrT,#0
	MOVGT D0FrT,D0Ar4
	MOV TXRPT,D0FrT
	.global loc_00d68
loc_00d68:
	GETD D0FrT,[D0Ar2++]
	SETD [D1Ar3++],D0FrT
	BR loc_00d68
	.global loc_00d74
loc_00d74:
	CMP D1Ar1,#0
	BLE loc_00d90
	MOV D0Ar4,D0Ar2
	SUB TXRPT,D1Ar1,#0x1
	.global loc_00d84
loc_00d84:
	GETB D0FrT,[D0Ar4++]
	SETB [D1Ar3++],D0FrT
	BR loc_00d84
	.global loc_00d90
loc_00d90:
	MOV D0Re0,#0x14
	MOV PC,D1RtP

/* 0xe0000d98 Read LDR record via spi_flash_xfer then validate length (6..0x1000) and call read callback */
	.global ldr_read_record
	.type ldr_read_record,@function
ldr_read_record:
	MSETL [A0StP++],D0FrT,D0.5,D0.6
	MOVA	D0.6,D1Ar1	! 0xa3198820: unit-to-unit MOV (U2U form)
	MOV D1.6,D1Ar3
	MOV D0.5,D0Ar4
	MOVA	D1.5,D0Ar6	! 0xa3094440: unit-to-unit MOV (U2U form)
	GETD D0Ar2,[D1Ar1+#24]
	MOVA	D1Ar3,D0Ar4	! 0xa3108440: unit-to-unit MOV (U2U form)
	MOV D0Ar4,D0Ar6
	MOV D0Ar6,#0
	CALLR D1RtP,spi_flash_xfer
	MOVA	D1Ar3,D0.5	! 0xa3288440: unit-to-unit MOV (U2U form)
	MOV D0FrT,D0.5
	AND D0FrT,D0FrT,#-64
	ADD D0Ar4,D1Ar3,D1.5
	CMP D0FrT,D0Ar4
	BCC loc_00dec
	MOV D0Ar2,#0
	.global loc_00ddc
loc_00ddc:
	DCACHE [D0FrT],D0Ar2
	ADD D0FrT,D0FrT,#0x40
	CMP D0Ar4,D0FrT
	BHI loc_00ddc
	.global loc_00dec
loc_00dec:
	SUB D0FrT,D1.5,#0x6
	CMP D0FrT,#0xffa
	BLS loc_00e00
	MOV D0Re0,#0x1
	B loc_00e1c
	.global loc_00e00
loc_00e00:
	MOVA	D1Ar1,D0.6	! 0xa330c440: unit-to-unit MOV (U2U form)
	GETD D0Ar2,[D0.6+#24]
	MOVA	D0Ar4,D1.5	! 0xa3288820: unit-to-unit MOV (U2U form)
	MOV D1Ar5,#0
	MOVA	D0Ar6,D1Ar5	! 0xa3084820: unit-to-unit MOV (U2U form)
	MOV D1RtP,D1.6
	SWAP PC,D1RtP
	.global loc_00e1c
loc_00e1c:
	GETL D0FrT,D1RtP,[A0StP+#-24]
	GETL D0.5,D1.5,[A0StP+#-16]
	GETL D0.6,D1.6,[A0StP+#-8]
	SUB A0StP,A0StP,#0x18
	MOV PC,D1RtP
