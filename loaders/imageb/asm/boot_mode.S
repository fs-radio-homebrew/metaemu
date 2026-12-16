/* boot_mode.S -- boot scratch register, AUX ADC, key-combination boot-mode detect
 * imageB (init stage / LDR boot loader) 0xe0001910..0xe0001a48
 * Symbolic metag assembly of the original binary: byte-exact.
 * MOVA = unconditional unit-to-unit MOV (0xA3 U2U encoding); plain MOV would
 * pick the ALU form, so MOVA is used where the original has the U2U word. */
	.section .text.boot_mode,"ax"


/* 0xe0001910 Write 0x02000008 (boot mode / scratch) */
	.global boot_scratch_write
	.type boot_scratch_write,@function
boot_scratch_write:
	XSDW D1Ar1,D1Ar1
	MOVT D0FrT,#0x200
	ADD D0FrT,D0FrT,#0x8
	SETD [D0FrT],D1Ar1
	MOV PC,D1RtP

/* 0xe0001924 Read sign-extended 0x02000008 */
	.global boot_scratch_read
	.type boot_scratch_read,@function
boot_scratch_read:
	MOVT D0Re0,#0x200
	ADD D0Re0,D0Re0,#0x8
	GETD D0Re0,[D0Re0]
	XSDW D0Re0,D0Re0
	MOV PC,D1RtP

/* 0xe0001938 Start AUX ADC channel n (0x02047048) and poll result 0x0204704C -> 10-bit value */
	.global aux_adc_read
	.type aux_adc_read,@function
aux_adc_read:
	LSL D1Ar1,D1Ar1,#0x3
	OR D1Ar1,D1Ar1,#0xc002
	MOVT D0Ar4,#0x204
	ADD D0Ar4,D0Ar4,#0x7048
	SETD [D0Ar4],D1Ar1
	OR D0FrT,D1Ar1,#0x40
	SETD [D0Ar4],D0FrT
	SETD [D0Ar4],D1Ar1
	MOVT D1Ar3,#0x204
	ADD D1Ar3,D1Ar3,#0x704c
	MOV D0FrT,#0
	SETD [D1Ar3],D0FrT
	SETD [D0Ar4],D1Ar1
	OR D1Ar1,D1Ar1,#0x1
	SETD [D0Ar4],D1Ar1
	SETD [D1Ar3],D0FrT
	MOVA	D0FrT,D1Ar3	! 0xa3110820: unit-to-unit MOV (U2U form)
	.global loc_0197c
loc_0197c:
	GETD D0Re0,[D0FrT]
	TST D0Re0,#0x1
	BEQ loc_0197c
	LSR D0Re0,D0Re0,#0x1
	AND D0Re0,D0Re0,#0x3ff
	MOV PC,D1RtP

/* 0xe0001994 Sample ADC ch1/ch2 (1000 ticks apart): ch1 450-488 & ch2 0xDB-0x101 -> 1 (DFU?); scratch bit6 clear, ch1 3-41 & ch2 0xDB-0x101 -> 3; else 0 [0286: ch1 threshold changed vs 0037] */
	.global boot_key_mode_detect
	.type boot_key_mode_detect,@function
boot_key_mode_detect:
	MSETL [A0StP++],D0FrT,D0.5
	MOVT D0FrT,#0x204
	ADD D0FrT,D0FrT,#0x7158
	GETD D0Ar4,[D0FrT]
	OR D0Ar4,D0Ar4,#0x20
	SETD [D0FrT],D0Ar4
	MOV D1Ar1,#0x1
	CALLR D1RtP,aux_adc_read
	MOVA	D1.5,D0Re0	! 0xa3014440: unit-to-unit MOV (U2U form)
	MOVT D0FrT,#0x480
	ADD D0FrT,D0FrT,#0x20
	GETD D0Ar4,[D0FrT]
	MOVA	D1Ar3,D0FrT	! 0xa3208440: unit-to-unit MOV (U2U form)
	.global loc_019c8
loc_019c8:
	GETD D0FrT,[D1Ar3]
	SUB D0FrT,D0FrT,D0Ar4
	CMP D0FrT,#0x3e7
	BLS loc_019c8
	MOV D1Ar1,#0x2
	CALLR D1RtP,aux_adc_read
	MOV D0.5,D0Re0
	MOVA	D0FrT,D1.5	! 0xa3290820: unit-to-unit MOV (U2U form)
	ADD D0FrT,D0FrT,#-450
	CMP D0FrT,#0x26
	BHI loc_01a08
	SUB D0FrT,D0Re0,#0xdb
	CMP D0FrT,#0x26
	BHI loc_01a08
	MOV D0Re0,#0x1
	B loc_01a38
	.global loc_01a08
loc_01a08:
	CALLR D1RtP,boot_scratch_read
	TST D0Re0,#0x40
	BNE loc_01a34
	SUB D0FrT,D1.5,#0x3
	CMP D0FrT,#0x26
	BHI loc_01a34
	SUB D0FrT,D0.5,#0xdb
	CMP D0FrT,#0x26
	BHI loc_01a34
	MOV D0Re0,#0x3
	B loc_01a38
	.global loc_01a34
loc_01a34:
	MOV D0Re0,#0
	.global loc_01a38
loc_01a38:
	GETL D0FrT,D1RtP,[A0StP+#-16]
	GETL D0.5,D1.5,[A0StP+#-8]
	SUB A0StP,A0StP,#0x10
	MOV PC,D1RtP
