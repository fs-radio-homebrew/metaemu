/* core_mem.S -- Meta core memory (0x80000000..0x800007FF) write port
 * imageB (init stage / LDR boot loader) 0xe0000280..0xe00003e4
 * Symbolic metag assembly of the original binary: byte-exact.
 * MOVA = unconditional unit-to-unit MOV (0xA3 U2U encoding); plain MOV would
 * pick the ALU form, so MOVA is used where the original has the U2U word. */
	.section .text.core_mem,"ax"


/* 0xe0000280 Write words to Meta core memory 0x80000000-0x800007FF via data port 0x04830308 (busy 0x04830318) */
	.global core_mem_write
	.type core_mem_write,@function
core_mem_write:
	ADD A0StP,A0StP,#0x8
	MOV D1Ar5,D1Ar3
	MOVA	D0FrT,D1Ar1	! 0xa3190820: unit-to-unit MOV (U2U form)
	ADDT D0FrT,D0FrT,#0x8000
	CMPMT D0FrT,#0x7ff
	BLS loc_002a0
	MOV D0Re0,#-1
	B loc_003dc
	.global loc_002a0
loc_002a0:
	CMPMT D0FrT,#0x1ff
	BLS loc_002b0
	MOV D1Re0,#-1
	B loc_002cc
	.global loc_002b0
loc_002b0:
	MOVA	D0FrT,D1Ar1	! 0xa3190820: unit-to-unit MOV (U2U form)
	ANDT D0FrT,D0FrT,#0x7
	LSR D0FrT,D0FrT,#0x10
	ADDS D1Re0,D0FrT,#0x10
	BNE loc_002cc
	MOVA	D0Re0,D1Re0	! 0xa3000820: unit-to-unit MOV (U2U form)
	B loc_003dc
	.global loc_002cc
loc_002cc:
	MOVT D1Ar3,#0x483
	ADD D1Ar3,D1Ar3,#0x310
	GETD D0FrT,[D1Ar3]
	SETD [A0StP+#-4],D0FrT
	MOV D0FrT,#0
	SETD [A0StP+#-8],D0FrT
	GETD D0FrT,[A0StP+#-8]
	OR D0FrT,D0FrT,#0x2
	SETD [A0StP+#-8],D0FrT
	GETD D0Ar4,[A0StP+#-8]
	LSL D0FrT,D1Re0,#0x14
	ANDT D0FrT,D0FrT,#0xff0
	OR D0FrT,D0FrT,D0Ar4
	SETD [A0StP+#-8],D0FrT
	GETD D0Ar4,[A0StP+#-8]
	MOVA	D0FrT,D1Ar1	! 0xa3190820: unit-to-unit MOV (U2U form)
	AND D0FrT,D0FrT,#0xfffc
	OR D0FrT,D0FrT,D0Ar4
	SETD [A0StP+#-8],D0FrT
	GETD D0FrT,[A0StP+#-8]
	SETD [D1Ar3],D0FrT
	MOVT D0Ar4,#0x483
	ADD D0Ar4,D0Ar4,#0x318
	.global loc_00328
loc_00328:
	GETD D0FrT,[D0Ar4]
	TST D0FrT,#0x1
	BEQ loc_00328
	CMP D0Ar2,#0
	BEQ loc_003c8
	MOV D0Ar6,#0
	MOVT D0Re0,#0x483
	ADD D0Re0,D0Re0,#0x308
	MOVA	A1.3,D0Ar6	! 0xa308c480: unit-to-unit MOV (U2U form)
	MOVT D1Ar3,#0x483
	ADD D1Ar3,D1Ar3,#0x318
	MOV A1.2,#0x2
	MOVT A0.3,#0xff0
	MOVT A0.2,#0x483
	ADD A0.2,A0.2,#0x310
	.global loc_00364
loc_00364:
	CMP D1Ar5,#0
	BEQ loc_0037c
	MOVA	D0Ar4,D1Ar5	! 0xa3088820: unit-to-unit MOV (U2U form)
	GETD D0FrT,[D0Ar6+D0Ar4]
	SETD [D0Re0],D0FrT
	B loc_00380
	.global loc_0037c
loc_0037c:
	SETD [D0Re0],A1.3
	.global loc_00380
loc_00380:
	ADD D0Ar6,D0Ar6,#0x4
	.global loc_00384
loc_00384:
	GETD D0FrT,[D1Ar3]
	TST D0FrT,#0x1
	BEQ loc_00384
	ADD D1Ar1,D1Ar1,#0x4
	TST D1Ar1,#0xffff
	BNE loc_003c0
	ADD D1Re0,D1Re0,#0x1
	SETD [A0StP+#-8],A1.2
	GETD D0FrT,[A0StP+#-8]
	LSL D0Ar4,D1Re0,#0x14
	AND D0Ar4,D0Ar4,A0.3
	OR D0Ar4,D0Ar4,D0FrT
	SETD [A0StP+#-8],D0Ar4
	GETD D0FrT,[A0StP+#-8]
	SETD [A0.2],D0FrT
	.global loc_003c0
loc_003c0:
	CMP D0Ar2,D0Ar6
	BHI loc_00364
	.global loc_003c8
loc_003c8:
	GETD D0Ar4,[A0StP+#-4]
	MOVT D0FrT,#0x483
	ADD D0FrT,D0FrT,#0x310
	SETD [D0FrT],D0Ar4
	MOV D0Re0,#0
	.global loc_003dc
loc_003dc:
	SUB A0StP,A0StP,#0x8
	MOV PC,D1RtP
