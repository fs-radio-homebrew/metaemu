/* ldr_boot.S -- boot-mode dispatch + Meta LDR record interpreter
 * imageB (init stage / LDR boot loader) 0xe0000e30..0xe0001910
 * Symbolic metag assembly of the original binary: byte-exact.
 * MOVA = unconditional unit-to-unit MOV (0xA3 U2U encoding); plain MOV would
 * pick the ALU form, so MOVA is used where the original has the U2U word. */
	.section .text.ldr_boot,"ax"


/* 0xe0000e30 Boot-mode detect (keys/ADC) then Meta LDR record interpreter: LoadMem / LoadCore regs (0x0480FFF8 indirect) / ZeroMem / masked MMIO writes / fill+verify / start; aborts via callback +0x30 */
	.global ldr_boot_main
	.type ldr_boot_main,@function
ldr_boot_main:
	MSETL [A0StP++],D0FrT,D0.5,D0.6,D0.7
	ADD A0StP,A0StP,#0x70
	SETD [A0StP+#-40],D1Ar1
	SETD [A0StP+#-36],D1Ar5
	SETD [A0StP+#-56],D0Ar6
	SETD [A0StP+#-32],D0Ar6
	ADD D0Ar6,D1Ar3,#0x20
	SETD [A0StP+#-60],D0Ar6
	ADD D1Ar5,D1Ar3,#0x28
	SETD [A0StP+#-64],D1Ar5
	ADD D1Ar3,D1Ar3,#0x30
	SETD [A0StP+#-68],D1Ar3
	MOVA	D0Re0,D1Ar1	! 0xa3180820: unit-to-unit MOV (U2U form)
	GETD D0.5,[D0Re0+#136]
	MOVT D0FrT,#0x483
	ADD D0FrT,D0FrT,#0x28
	GETD D0FrT,[D0FrT]
	SETD [A0StP+#-112],D0FrT
	CALLR D1RtP,boot_key_mode_detect
	CMP D0Re0,#0x2
	BEQ loc_00eb0
	CMP D0Re0,#0x3
	BEQ loc_00ecc
	CMP D0Re0,#0x1
	BNE loc_00ee4
	MOV D1Ar1,#0x10
	CALLR D1RtP,boot_scratch_write
	MOV D1Ar1,#0
	GETD D0Ar6,[A0StP+#-68]
	MOVA	D1RtP,D0Ar6	! 0xa3090440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	B loc_00ee4
	.global loc_00eb0
loc_00eb0:
	MOV D1Ar1,#0x30
	CALLR D1RtP,boot_scratch_write
	MOV D1Ar1,#0
	GETD D1Ar5,[A0StP+#-68]
	MOV D1RtP,D1Ar5
	SWAP PC,D1RtP
	B loc_00ee4
	.global loc_00ecc
loc_00ecc:
	MOV D1Ar1,#0x40
	CALLR D1RtP,boot_scratch_write
	MOV D1Ar1,#0
	GETD D0Ar4,[A0StP+#-68]
	MOVA	D1RtP,D0Ar4	! 0xa3110440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_00ee4
loc_00ee4:
	MOV D0Ar6,#0
	MOV D1Ar5,#0
	SETL [A0StP+#-48],D0Ar6,D1Ar5
	SUB D1Ar5,A0StP,#0x6c
	SETD [A0StP+#-8],D1Ar5
	AND D1Ar5,D1Ar5,#-64
	SETD [A0StP+#-28],D1Ar5
	SUB D0Ar4,A0StP,#0x6c
	ADD D0Ar4,D0Ar4,#0x2
	SETD [A0StP+#-24],D0Ar4
	GETD D1Ar3,[A0StP+#-56]
	ADD D1Ar3,D1Ar3,#0x4
	SETD [A0StP+#-20],D1Ar3
	MOVT D1.6,#0x480
	ADD D1.6,D1.6,#0xfff8
	AND D1Ar3,D1Ar3,#0x3
	SETD [A0StP+#-16],D1Ar3
	.global loc_00f28
loc_00f28:
	GETD D1Ar1,[A0StP+#-40]
	GETD D0Ar2,[D1Ar1+#24]
	SUB D1Ar3,A0StP,#0x6c
	MOV D0Ar4,#0x20
	MOVA	D1Ar5,D0.5	! 0xa3284440: unit-to-unit MOV (U2U form)
	MOV D0Ar6,#0
	CALLR D1RtP,spi_flash_xfer
	GETD D0FrT,[A0StP+#-28]
	SUB D0Ar4,A0StP,#0x6c
	ADD D0Ar4,D0Ar4,#0x20
	CMP D0FrT,D0Ar4
	BCC loc_00f6c
	MOV D1Ar3,#0
	.global loc_00f5c
loc_00f5c:
	DCACHE [D0FrT],D1Ar3
	ADD D0FrT,D0FrT,#0x40
	CMP D0Ar4,D0FrT
	BHI loc_00f5c
	.global loc_00f6c
loc_00f6c:
	GETD D0Ar2,[A0StP+#-24]
	GETW D0.5,[D0Ar2]
	SUB D0FrT,D0.5,#0x10
	AND D0FrT,D0FrT,#0xffff
	CMP D0FrT,#0x10
	BLS loc_00f94
	MOV D1Ar1,#0
	GETD D0FrT,[A0StP+#-68]
	MOVA	D1RtP,D0FrT	! 0xa3210440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_00f94
loc_00f94:
	SUB D0Re0,A0StP,#0x6c
	ADD D0FrT,D0Re0,D0.5
	GETD D0Ar6,[D0FrT+#-8]
	GETW D1.5,[D0FrT+#-4]
	GETW D0FrT,[A0StP+#-108]
	CMP D0FrT,#0x10
	BHI loc_018d4
	LSL A0.2,D0FrT,#0x3
	ADD A0.2,A0.2,#0x8
	ADD PC,CPC0,A0.2
	NOP
	B loc_01048
	NOP
	B loc_01160
	NOP
	B loc_01290
	NOP
	B loc_01310
	NOP
	B loc_01464
	NOP
	B loc_01550
	NOP
	B loc_018d4
	NOP
	B loc_018d4
	NOP
	B loc_018d4
	NOP
	B loc_018d4
	NOP
	B loc_018d4
	NOP
	B loc_018d4
	NOP
	B loc_018d4
	NOP
	B loc_018d4
	NOP
	B loc_018d4
	NOP
	B loc_018d4
	NOP
	B loc_0142c
	NOP
	.global loc_01048
loc_01048:
	GETD D1Ar5,[A0StP+#-8]
	GETD D0.5,[D1Ar5+#8]
	GETD D1Ar1,[A0StP+#-40]
	MOV D0Ar2,#0
	GETD D1Ar3,[A0StP+#-60]
	GETD D0Ar4,[A0StP+#-56]
	MOVA	D1Ar5,D0Ar6	! 0xa3084440: unit-to-unit MOV (U2U form)
	MOVA	D0Ar6,D1.5	! 0xa3284820: unit-to-unit MOV (U2U form)
	CALLR D1RtP,ldr_read_record
	CMP D0Re0,#0
	BEQ loc_01084
	MOV D1Ar1,#0
	GETD D0Ar4,[A0StP+#-68]
	MOVA	D1RtP,D0Ar4	! 0xa3110440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_01084
loc_01084:
	SUB D0Ar2,D1.5,#0x6
	GETD D1Ar1,[A0StP+#-20]
	SUBS D0FrT,D0.5,#0
	BGE loc_010b4
	MOVT D1Ar3,#0x81ff
	ADD D1Ar3,D1Ar3,#0xffff
	CMP D0.5,D1Ar3
	BHI loc_010b4
	MOVA	D1Ar1,D0.5	! 0xa328c440: unit-to-unit MOV (U2U form)
	GETD D1Ar3,[A0StP+#-20]
	CALLR D1RtP,core_mem_write
	B loc_018e4
	.global loc_010b4
loc_010b4:
	TST D0FrT,#0x3
	BNE loc_0114c
	GETD D0FrT,[A0StP+#-16]
	CMP D0FrT,#0
	BNE loc_0114c
	CMP D0Ar2,#0x20
	BLS loc_0114c
	SUB D0FrT,D0Ar2,#0x21
	LSR D0FrT,D0FrT,#0x5
	MOV TXRPT,D0FrT
	SUB D0FrT,D0Ar2,#0x20
	MOV D0Ar4,TXRPT
	CMP D0FrT,#0
	MOV D0FrT,#0
	MOVHI D0FrT,D0Ar4
	MOV TXRPT,D0FrT
	.global loc_010f4
loc_010f4:
	MOVA	D0Ar4,D1Ar1	! 0xa3188820: unit-to-unit MOV (U2U form)
	GETD D1Ar3,[D0Ar4++]
	MOV D0FrT,D0.5
	SETD [D0FrT++],D1Ar3
	GETD D0Ar4,[D0Ar4]
	SETD [D0FrT],D0Ar4
	GETD D0FrT,[D1Ar1+#8]
	SETD [D0.5+#8],D0FrT
	GETD D0FrT,[D1Ar1+#12]
	SETD [D0.5+#12],D0FrT
	GETD D0FrT,[D1Ar1+#16]
	SETD [D0.5+#16],D0FrT
	GETD D0FrT,[D1Ar1+#20]
	SETD [D0.5+#20],D0FrT
	GETD D0FrT,[D1Ar1+#24]
	SETD [D0.5+#24],D0FrT
	GETD D0FrT,[D1Ar1+#28]
	SETD [D0.5+#28],D0FrT
	ADD D0.5,D0.5,#0x20 ! 0xe0000020
	ADD D1Ar1,D1Ar1,#0x20
	SUB D0Ar2,D0Ar2,#0x20
	BR loc_010f4
	.global loc_0114c
loc_0114c:
	SUB TXRPT,D0Ar2,#0x1
	.global loc_01150
loc_01150:
	GETB D0FrT,[D1Ar1++]
	SETB [D0.5++],D0FrT
	BR loc_01150
	B loc_018e4
	.global loc_01160
loc_01160:
	GETD D1Ar1,[A0StP+#-40]
	MOV D0Ar2,#0
	GETD D1Ar3,[A0StP+#-60]
	GETD D0Ar4,[A0StP+#-56]
	MOVA	D1Ar5,D0Ar6	! 0xa3084440: unit-to-unit MOV (U2U form)
	MOVA	D0Ar6,D1.5	! 0xa3284820: unit-to-unit MOV (U2U form)
	CALLR D1RtP,ldr_read_record
	CMP D0Re0,#0
	BEQ loc_01194
	MOV D1Ar1,#0
	GETD D0Re0,[A0StP+#-68]
	MOVA	D1RtP,D0Re0	! 0xa3010440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_01194
loc_01194:
	SUBS D0FrT,D1.5,#0x6
	BNE loc_011ac
	B loc_018e4
	.global loc_011a0
loc_011a0:
	SUB D0Ar4,D0Ar4,#0x1
	BR loc_011c0
	B loc_011e4
	.global loc_011ac
loc_011ac:
	MOVA	D1.5,D0FrT	! 0xa3214440: unit-to-unit MOV (U2U form)
	GETD D0.5,[A0StP+#-20]
	MOV D0.6,#0x9
	.global loc_011b8
loc_011b8:
	MOV D0Ar4,D0.6
	MOV TXRPT,D0.6
	.global loc_011c0
loc_011c0:
	GETD D0FrT,[D1.6]
	CMP D0FrT,#0
	BGE loc_011a0
	CMP D0Ar4,#0
	BNE loc_011e4
	MOV D1Ar1,#-5
	GETD D0Ar6,[A0StP+#-68]
	MOVA	D1RtP,D0Ar6	! 0xa3090440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_011e4
loc_011e4:
	GETD D0FrT,[D0.5]
	MOVT D0Ar4,#0x1
	OR D0FrT,D0FrT,D0Ar4
	SETD [D1.6],D0FrT
	MOV D0Ar4,D0.6
	MOV TXRPT,D0.6
	B loc_0120c
	.global loc_01200
loc_01200:
	SUB D0Ar4,D0Ar4,#0x1
	BR loc_0120c
	B loc_01230
	.global loc_0120c
loc_0120c:
	GETD D0FrT,[D1.6]
	CMP D0FrT,#0
	BGE loc_01200
	CMP D0Ar4,#0
	BNE loc_01230
	MOV D1Ar1,#-5
	GETD D1Ar3,[A0StP+#-68]
	MOV D1RtP,D1Ar3
	SWAP PC,D1RtP
	.global loc_01230
loc_01230:
	MOVT D0Ar2,#0x480
	ADD D0Ar2,D0Ar2,#0xfff0
	GETD D0FrT,[D0Ar2]
	SETD [A0StP+#-76],D0FrT
	GETD D0Ar4,[D0.5+#4]
	GETD D1Ar3,[A0StP+#-76]
	MOV D0FrT,#-1
	XOR D0FrT,D0FrT,D0Ar4
	AND D0FrT,D0FrT,D1Ar3
	SETD [A0StP+#-76],D0FrT
	GETD D0FrT,[D0.5+#8]
	GETD D1Ar3,[A0StP+#-76]
	AND D0Ar4,D0Ar4,D0FrT
	OR D0Ar4,D0Ar4,D1Ar3
	SETD [A0StP+#-76],D0Ar4
	GETD D0FrT,[A0StP+#-76]
	SETD [D0Ar2],D0FrT
	GETD D0FrT,[D0.5]
	ANDMT D0FrT,D0FrT,#0xfffe
	SETD [D1.6],D0FrT
	SUBS D1.5,D1.5,#0xc
	BEQ loc_018e4
	ADD D0.5,D0.5,#0xc ! 0xe000000c
	B loc_011b8
	.global loc_01290
loc_01290:
	GETD D1Ar1,[A0StP+#-40]
	MOV D0Ar2,#0
	GETD D1Ar3,[A0StP+#-60]
	GETD D0Ar4,[A0StP+#-56]
	MOVA	D1Ar5,D0Ar6	! 0xa3084440: unit-to-unit MOV (U2U form)
	MOVA	D0Ar6,D1.5	! 0xa3284820: unit-to-unit MOV (U2U form)
	CALLR D1RtP,ldr_read_record
	CMP D0Re0,#0
	BEQ loc_012c4
	MOV D1Ar1,#0
	GETD D0FrT,[A0StP+#-68]
	MOVA	D1RtP,D0FrT	! 0xa3210440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_012c4
loc_012c4:
	SUBS D0FrT,D1.5,#0x6
	BEQ loc_018e4
	MOV D0Ar6,D0FrT
	GETD D1Ar1,[A0StP+#-20]
	.global loc_012d4
loc_012d4:
	MOVA	D0FrT,D1Ar1	! 0xa3190820: unit-to-unit MOV (U2U form)
	GETD D0Ar2,[D0FrT++]
	GETD D1Ar3,[D0Ar2]
	GETD D0FrT,[D0FrT]
	MOV D0Ar4,#-1
	XOR D0Ar4,D0Ar4,D0FrT
	AND D0Ar4,D0Ar4,D1Ar3
	GETD D1Ar3,[D1Ar1+#8]
	AND D0FrT,D0FrT,D1Ar3
	OR D0Ar4,D0Ar4,D0FrT
	SETD [D0Ar2],D0Ar4
	ADD D1Ar1,D1Ar1,#0xc
	SUBS D0Ar6,D0Ar6,#0xc
	BEQ loc_018e4
	B loc_012d4
	.global loc_01310
loc_01310:
	GETD D1Ar1,[A0StP+#-40]
	MOV D0Ar2,#0
	GETD D1Ar3,[A0StP+#-60]
	GETD D0Ar4,[A0StP+#-56]
	MOVA	D1Ar5,D0Ar6	! 0xa3084440: unit-to-unit MOV (U2U form)
	MOVA	D0Ar6,D1.5	! 0xa3284820: unit-to-unit MOV (U2U form)
	CALLR D1RtP,ldr_read_record
	CMP D0Re0,#0
	BEQ loc_01344
	MOV D1Ar1,#0
	GETD D0Re0,[A0StP+#-68]
	MOVA	D1RtP,D0Re0	! 0xa3010440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_01344
loc_01344:
	SUBS D0FrT,D1.5,#0x6
	BEQ loc_018e4
	MOVA	D1Ar5,D0FrT	! 0xa3204440: unit-to-unit MOV (U2U form)
	GETD D1Ar1,[A0StP+#-32]
	ADD D1Ar1,D1Ar1,#0x8
	GETD D0Ar6,[A0StP+#-32]
	ADD D0Ar6,D0Ar6,#0xc
	MOV D1Re0,#0x1
	.global loc_01364
loc_01364:
	MOV D1Ar3,D1Ar1
	GETD D0Ar2,[D1Ar1+#-4]
	CMP D0Ar2,#0
	BNE loc_0138c
	GETD A0.2,[D1Ar1]
	GETD D0Ar4,[D0Ar6]
	OR D0Ar4,D0Ar2,D0Ar4
	SETD [A0StP+#-48],D0Ar4
	SETD [A0StP+#-44],A0.2
	B loc_01418
	.global loc_0138c
loc_0138c:
	GETD D0FrT,[D1.6]
	CMP D0FrT,#0
	BGE loc_0138c
	GETD D0FrT,[D1Ar3]
	MOVT D1Ar3,#0x480
	ADD D1Ar3,D1Ar3,#0xfff0
	SETD [D1Ar3],D0FrT
	LSL D1Ar3,D0Ar2,#0xc
	OR D0FrT,D1Ar3,#0x3
	SETD [A0StP+#-76],D0FrT
	GETD D0FrT,[A0StP+#-76]
	ANDMT D0FrT,D0FrT,#0xfffe
	SETD [D1.6],D0FrT
	.global loc_013c0
loc_013c0:
	GETD D0FrT,[D1.6]
	CMP D0FrT,#0
	BGE loc_013c0
	GETD D0FrT,[D0Ar6]
	MOVT D0Re0,#0x480
	ADD D0Re0,D0Re0,#0xfff0
	SETD [D0Re0],D0FrT
	OR D0FrT,D1Ar3,#0x5
	SETD [A0StP+#-76],D0FrT
	GETD D0FrT,[A0StP+#-76]
	ANDMT D0FrT,D0FrT,#0xfffe
	SETD [D1.6],D0FrT
	.global loc_013f0
loc_013f0:
	GETD D0FrT,[D1.6]
	CMP D0FrT,#0
	BGE loc_013f0
	LOCK2
	LSL D0FrT,D0Ar2,#0xc
	MOVT D0Ar4,#0x480
	ADD D0FrT,D0FrT,D0Ar4
	SETD [A0StP+#-76],D0FrT
	GETD D0FrT,[A0StP+#-76]
	SETD [D0FrT],D1Re0
	.global loc_01418
loc_01418:
	ADD D1Ar1,D1Ar1,#0x10
	ADD D0Ar6,D0Ar6,#0x10
	SUBS D1Ar5,D1Ar5,#0x10
	BEQ loc_018e4
	B loc_01364
	.global loc_0142c
loc_0142c:
	GETD D1Ar1,[A0StP+#-40]
	MOV D0Ar2,#0
	GETD D1Ar3,[A0StP+#-60]
	GETD D0Ar4,[A0StP+#-56]
	MOVA	D1Ar5,D0Ar6	! 0xa3084440: unit-to-unit MOV (U2U form)
	MOVA	D0Ar6,D1.5	! 0xa3284820: unit-to-unit MOV (U2U form)
	CALLR D1RtP,ldr_read_record
	CMP D0Re0,#0
	BEQ loc_018e4
	MOV D1Ar1,#0
	GETD D1Ar3,[A0StP+#-68]
	MOV D1RtP,D1Ar3
	SWAP PC,D1RtP
	B loc_018e4
	.global loc_01464
loc_01464:
	GETD D0Ar2,[A0StP+#-8]
	GETD D0Ar4,[D0Ar2+#8]
	GETD D1Ar3,[D0Ar2+#12]
	SUBS D0FrT,D0Ar4,#0
	BGE loc_0149c
	MOVT D0Re0,#0x81ff
	ADD D0Re0,D0Re0,#0xffff
	CMP D0Ar4,D0Re0
	BHI loc_0149c
	MOVA	D1Ar1,D0Ar4	! 0xa310c440: unit-to-unit MOV (U2U form)
	MOVA	D0Ar2,D1Ar3	! 0xa310c820: unit-to-unit MOV (U2U form)
	MOV D1Ar3,#0
	CALLR D1RtP,core_mem_write
	B loc_018e4
	.global loc_0149c
loc_0149c:
	TST D0FrT,#0x7
	BNE loc_014c8
	CMP D1Ar3,#0x3f
	BLS loc_014c8
	ADD D0FrT,D0Ar4,D1Ar3
	GETD D0Ar6,[A0StP+#-36]
	CMP D0FrT,D0Ar6
	BLS loc_014d4
	GETD D1Ar5,[A0StP+#-56]
	CMP D0Ar4,D1Ar5
	BHI loc_014d4
	.global loc_014c8
loc_014c8:
	CMP D1Ar3,#0
	BNE loc_0151c
	B loc_018e4
	.global loc_014d4
loc_014d4:
	MOV D0Ar6,#0
	MOV D1Ar5,#0
	SUB D0FrT,D1Ar3,#0x40
	LSR D0FrT,D0FrT,#0x6
	MOV TXRPT,D0FrT
	.global loc_014e8
loc_014e8:
	MOV D0FrT,D0Ar4
	SETL [D0FrT++],D0Ar6,D1Ar5
	SETL [D0FrT],D0Ar6,D1Ar5
	SETL [D0Ar4+#16],D0Ar6,D1Ar5
	SETL [D0Ar4+#24],D0Ar6,D1Ar5
	SETL [D0Ar4+#32],D0Ar6,D1Ar5
	SETL [D0Ar4+#40],D0Ar6,D1Ar5
	SETL [D0Ar4+#48],D0Ar6,D1Ar5
	SETL [D0Ar4+#56],D0Ar6,D1Ar5
	ADD D0Ar4,D0Ar4,#0x40
	SUB D1Ar3,D1Ar3,#0x40
	BR loc_014e8
	B loc_014c8
	.global loc_0151c
loc_0151c:
	MOV D0FrT,#0
	SUB TXRPT,D1Ar3,#0x1
	.global loc_01524
loc_01524:
	GETD D1Ar3,[A0StP+#-36]
	CMP D0Ar4,D1Ar3
	BCS loc_0153c
	GETD D0Ar2,[A0StP+#-56]
	CMP D0Ar4,D0Ar2
	BCS loc_01540
	.global loc_0153c
loc_0153c:
	SETB [D0Ar4],D0FrT
	.global loc_01540
loc_01540:
	BR loc_01548
	B loc_018e4
	.global loc_01548
loc_01548:
	ADD D0Ar4,D0Ar4,#0x1
	B loc_01524
	.global loc_01550
loc_01550:
	GETD D1Ar1,[A0StP+#-40]
	MOV D0Ar2,#0
	GETD D1Ar3,[A0StP+#-60]
	GETD D0Ar4,[A0StP+#-56]
	MOVA	D1Ar5,D0Ar6	! 0xa3084440: unit-to-unit MOV (U2U form)
	MOVA	D0Ar6,D1.5	! 0xa3284820: unit-to-unit MOV (U2U form)
	CALLR D1RtP,ldr_read_record
	CMP D0Re0,#0
	BEQ loc_01584
	MOV D1Ar1,#0
	GETD D0FrT,[A0StP+#-68]
	MOVA	D1RtP,D0FrT	! 0xa3210440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_01584
loc_01584:
	SUB D1.5,D1.5,#0x6
	SETD [A0StP+#-72],D1.5
	CMP D1.5,#0
	BLE loc_018e4
	GETD D0.7,[A0StP+#-20]
	.global loc_01598
loc_01598:
	MOV D0FrT,D0.7
	GETD D0Ar4,[D0FrT++]
	GETD D1.5,[D0FrT]
	CMP D0Ar4,#0x4
	BHI loc_018b4
	LSL A0.2,D0Ar4,#0x3
	ADD A0.2,A0.2,#0x8
	ADD PC,CPC0,A0.2
	NOP
	B loc_015e4
	NOP
	B loc_01634
	NOP
	B loc_01648
	NOP
	B loc_01780
	NOP
	B loc_017fc
	NOP
	.global loc_015e4
loc_015e4:
	CMP D1.5,#0
	BEQ loc_01620
	MOV D0.5,#0
	.global loc_015f0
loc_015f0:
	GETD D1Ar1,[A0StP+#-40]
	GETD D0Ar2,[D1Ar1+#24]
	MOV D1Ar3,#0
	MOVA	D0Ar4,D1Ar3	! 0xa3108820: unit-to-unit MOV (U2U form)
	MOV D1Ar5,D1Ar3
	MOV D0Ar6,#0x4
	GETD D0FrT,[A0StP+#-64]
	MOVA	D1RtP,D0FrT	! 0xa3210440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	ADD D0.5,D0.5,#0x1 ! 0xe0000001
	CMP D0.5,D1.5
	BNE loc_015f0
	.global loc_01620
loc_01620:
	GETD D0Re0,[A0StP+#-72]
	SUB D0Re0,D0Re0,#0x8
	SETD [A0StP+#-72],D0Re0
	ADD D0.7,D0.7,#0x8
	B loc_018c4
	.global loc_01634
loc_01634:
	GETD D0Ar6,[A0StP+#-72]
	SUB D0Ar6,D0Ar6,#0x8
	SETD [A0StP+#-72],D0Ar6
	ADD D0.7,D0.7,#0x8
	B loc_018c4
	.global loc_01648
loc_01648:
	GETD D0Ar4,[D0.7+#8]
	MOVT D1Ar5,#0x483
	ADD D1Ar5,D1Ar5,#0x20
	CMP D1.5,D1Ar5
	BEQ loc_01704
	MOVT D1Ar3,#0x483
	ADD D1Ar3,D1Ar3,#0x28
	CMP D1.5,D1Ar3
	BEQ loc_01684
	MOVT D0Ar2,#0x483
	ADD D0Ar2,D0Ar2,#0x18
	CMP D1.5,D0Ar2
	SETDNE [D1.5],D0Ar4
	BNE loc_0176c
	B loc_016ac
	.global loc_01684
loc_01684:
	MOVT D0Re0,#0x483
	ADD D0Re0,D0Re0,#0x28
	GETD D0FrT,[D0Re0]
	SETD [A0StP+#-76],D0FrT
	GETD D0FrT,[A0StP+#-76]
	CMP D0FrT,#0
	BNE loc_0176c
	CMP D0Ar4,#0
	SETDNE [D0Re0],D0Ar4
	B loc_0176c
	.global loc_016ac
loc_016ac:
	MOVT D0Ar6,#0x483
	ADD D0Ar6,D0Ar6,#0x18
	GETD D0FrT,[D0Ar6]
	SETD [A0StP+#-76],D0FrT
	GETD D0FrT,[A0StP+#-76]
	TST D0FrT,#0x1
	BNE loc_0176c
	CMP D0Ar4,#0
	BEQ loc_0176c
	MOVT D1Ar5,#0x483
	ADD D1Ar5,D1Ar5,#0x38
	MOV D1Ar3,#0x1
	SETD [D1Ar5],D1Ar3
	.global loc_016e0
loc_016e0:
	MOVT D0Ar2,#0x483
	ADD D0Ar2,D0Ar2,#0x38
	GETD D0FrT,[D0Ar2]
	CMP D0FrT,#0
	BEQ loc_016e0
	MOVT D0FrT,#0x483
	ADD D0FrT,D0FrT,#0x18
	SETD [D0FrT],D0Ar4
	B loc_0176c
	.global loc_01704
loc_01704:
	MOVT D0Re0,#0x483
	ADD D0Re0,D0Re0,#0x20
	GETD D0FrT,[D0Re0]
	SETD [A0StP+#-76],D0FrT
	GETD D0FrT,[A0StP+#-76]
	TST D0FrT,#0x1
	BNE loc_0176c
	CMP D0Ar4,#0
	BEQ loc_0176c
	MOV D0Ar6,#-8192
	MOV TXTIMER,D0Ar6
	MOV D0FrT,TXMASK
	SETD [A0StP+#-76],D0FrT
	GETD D0FrT,[A0StP+#-76]
	OR D0FrT,D0FrT,#0x1
	MOV TXMASK,D0FrT
	MOV D1Ar5,#0x1
	MOV TXSTAT,D1Ar5
	MOVT D1Ar3,#0x483
	ADD D1Ar3,D1Ar3,#0x40
	SETD [D1Ar3],D1Ar5
	MOV D0FrT,TXSTAT
	MOV TXSTAT,D1Ar5
	GETD D0FrT,[A0StP+#-76]
	MOV TXMASK,D0FrT
	SETD [D0Re0],D0Ar4
	.global loc_0176c
loc_0176c:
	GETD D0Ar2,[A0StP+#-72]
	SUB D0Ar2,D0Ar2,#0xc
	SETD [A0StP+#-72],D0Ar2
	ADD D0.7,D0.7,#0xc
	B loc_018c4
	.global loc_01780
loc_01780:
	GETD D0.5,[D0.7+#8]
	GETD D0.6,[D0.7+#12]
	GETD D1.7,[D0.7+#16]
	GETD D0FrT,[A0StP+#-72]
	SUB D0FrT,D0FrT,#0x14
	SETD [A0StP+#-72],D0FrT
	ADD D0.7,D0.7,#0x14
	CMP D1.7,#0
	BNE loc_017c0
	CMP D0.5,#0
	BEQ loc_018c4
	AND D0FrT,D0.6,#0xff
	SUB TXRPT,D0.5,#0x1
	.global loc_017b4
loc_017b4:
	SETB [D1.5++],D0FrT
	BR loc_017b4
	B loc_018c4
	.global loc_017c0
loc_017c0:
	TST D1.5,#0x3
	BNE loc_017d0
	TST D0.5,#0x3
	BEQ loc_017e0
	.global loc_017d0
loc_017d0:
	MOV D1Ar1,#-2
	GETD D0Re0,[A0StP+#-68]
	MOVA	D1RtP,D0Re0	! 0xa3010440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_017e0
loc_017e0:
	CMP D0.5,#0
	BEQ loc_018c4
	.global loc_017e8
loc_017e8:
	SETD [D1.5++],D0.6
	ADD D0.6,D0.6,D1.7
	SUBS D0.5,D0.5,#0x4
	BEQ loc_018c4
	B loc_017e8
	.global loc_017fc
loc_017fc:
	GETD D0.5,[D0.7+#8]
	GETD D0.6,[D0.7+#12]
	GETD D1.7,[D0.7+#16]
	GETD D0Ar6,[A0StP+#-72]
	SUB D0Ar6,D0Ar6,#0x14
	SETD [A0StP+#-72],D0Ar6
	ADD D0.7,D0.7,#0x14
	CMP D1.7,#0
	BNE loc_0185c
	AND D0FrT,D0.6,#0xff
	CMP D0.5,#0
	BEQ loc_018c4
	AND D0.6,D0FrT,#0xff
	.global loc_01830
loc_01830:
	GETB D0FrT,[D1.5]
	CMP D0FrT,D0.6
	BEQ loc_0184c
	MOV D1Ar1,#-6
	GETD D1Ar5,[A0StP+#-68]
	MOV D1RtP,D1Ar5
	SWAP PC,D1RtP
	.global loc_0184c
loc_0184c:
	SUBS D0.5,D0.5,#0x1
	BEQ loc_018c4
	ADD D1.5,D1.5,#0x1
	B loc_01830
	.global loc_0185c
loc_0185c:
	TST D1.5,#0x3
	BNE loc_0186c
	TST D0.5,#0x3
	BEQ loc_0187c
	.global loc_0186c
loc_0186c:
	MOV D1Ar1,#-2
	GETD D0Ar4,[A0StP+#-68]
	MOVA	D1RtP,D0Ar4	! 0xa3110440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_0187c
loc_0187c:
	CMP D0.5,#0
	BEQ loc_018c4
	.global loc_01884
loc_01884:
	GETD D0FrT,[D1.5]
	CMP D0FrT,D0.6
	BEQ loc_018a0
	MOV D1Ar1,#-6
	GETD D1Ar3,[A0StP+#-68]
	MOV D1RtP,D1Ar3
	SWAP PC,D1RtP
	.global loc_018a0
loc_018a0:
	SUBS D0.5,D0.5,#0x4
	BEQ loc_018c4
	ADD D1.5,D1.5,#0x4
	ADD D0.6,D0.6,D1.7
	B loc_01884
	.global loc_018b4
loc_018b4:
	MOV D1Ar1,#-2
	GETD D0Ar2,[A0StP+#-68]
	MOVA	D1RtP,D0Ar2	! 0xa3190440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_018c4
loc_018c4:
	GETD D0FrT,[A0StP+#-72]
	CMP D0FrT,#0
	BLE loc_018e4
	B loc_01598
	.global loc_018d4
loc_018d4:
	MOV D1Ar1,#-2
	GETD D0Re0,[A0StP+#-68]
	MOVA	D1RtP,D0Re0	! 0xa3010440: unit-to-unit MOV (U2U form)
	SWAP PC,D1RtP
	.global loc_018e4
loc_018e4:
	GETD D0Ar6,[A0StP+#-8]
	GETD D0.5,[D0Ar6+#4]
	CMP D0.5,#-1
	BNE loc_00f28
	GETL D0Re0,D1Re0,[A0StP+#-48]
	GETL D0FrT,D1RtP,[A0StP+#-144]
	GETL D0.5,D1.5,[A0StP+#-136]
	GETL D0.6,D1.6,[A0StP+#-128]
	GETL D0.7,D1.7,[A0StP+#-120]
	SUB A0StP,A0StP,#0x90
	MOV PC,D1RtP
