/* crt0.S -- PIC crt0: IRQ mask, stack, self-relocation, call ldr_boot_main; thread halt/trap stubs
 * imageB (init stage / LDR boot loader) 0xe00000d4..0xe0000280
 * Symbolic metag assembly of the original binary: byte-exact.
 * MOVA = unconditional unit-to-unit MOV (0xA3 U2U encoding); plain MOV would
 * pick the ALU form, so MOVA is used where the original has the U2U word. */
	.section .text.crt0,"ax"


/* 0xe00000d4 Mask IRQs; set bit2 @0x04830030; PIC base calc; stack setup; copy image to RAM; build arg block; call ldr_boot_main(0xE30); then TXMASK/TXPOLL wait */
	.global crt0_start
	.type crt0_start,@function
crt0_start:
	XOR TXMASKI,D0Re0,D0Re0
	MOVT A0.2,#0x483
	ADD A0.2,A0.2,#0x30
	GETD D0.5,[A0.2]
	OR D0.5,D0.5,#0x4
	SETD [A0.2],D0.5
	MOV D1.6,PC
	ANDT D1.6,D1.6,#0xffff
	MOVT D1.5,#0xe000
	ADD D1.5,D1.5,#0
	MOVT D0.5,#0xe000
	ADD D0.5,D0.5,#0x1a48 ! 0xe0001a48
	ADD D0.5,D0.5,#0x4 ! 0xe0000004
	ANDMB D0.5,D0.5,#0xfff8
	SUB D0.5,D0.5,D1.5
	ADD D0.5,D1.6,D0.5
	MOVA	A0StP,D0.5	! 0xa3280460: unit-to-unit MOV (U2U form)
	MOVT D0.5,#0xe000
	ADD D0.5,D0.5,#0x1d88 ! 0xe0001d88
	SUB D0.5,D0.5,D1.5
	ADD D0.6,D0.5,#0x8 ! &reset_entry
	ANDMB D0.6,D0.6,#0xfff8
	MOVA	A0.2,D1.6	! 0xa3308860: unit-to-unit MOV (U2U form)
	MOVA	A1.2,D1RtP	! 0xa3208880: unit-to-unit MOV (U2U form)
	MOV D0.5,D0.6
	.global loc_00138
loc_00138:
	GETD D0Re0,[A0.2++]
	ADD D0.5,D0.5,#-4
	SETD [A1.2++],D0Re0
	CMP D0.5,#0
	BNE loc_00138
	MOVA	A0.3,D1.6	! 0xa330c860: unit-to-unit MOV (U2U form)
	MOVA	A0.2,D1RtP	! 0xa3208860: unit-to-unit MOV (U2U form)
	SUB A0.3,A0.2,A0.3
	ADD A0StP,A0StP,A0.3
	ADD A0.2,CPC0,A0.3
	ADD PC,A0.2,#0x8
	MOVA	A0.2,D1Ar1	! 0xa3188860: unit-to-unit MOV (U2U form)
	MOVA	A1.2,A0StP	! 0xa3008c80: unit-to-unit MOV (U2U form)
	MOV D0.5,#0x100
	.global loc_00170
loc_00170:
	GETD D0Re0,[A0.2++]
	ADD D0.5,D0.5,#-4
	SETD [A1.2++],D0Re0
	CMP D0.5,#0
	BNE loc_00170
	MOVA	D1Ar1,A0StP	! 0xa300cc40: unit-to-unit MOV (U2U form)
	ADD A0StP,A0StP,#0x100
	MOVA	D0FrT,A0StP	! 0xa3010c20: unit-to-unit MOV (U2U form)
	MOV A0FrP,A0StP
	SETL [A0StP++],D0FrT,D1RtP
	MOVT D0.5,#0xe000
	ADD D0.5,D0.5,#0x14 ! 0xe0000014
	SUB D0.5,D0.5,D1.5
	ADD D0.5,D0.5,D1RtP
	CMP D0Ar2,#0x2
	ADDEQ D0.5,D0.5,#0x80
	MOVA	D1Ar3,D0.5	! 0xa3288440: unit-to-unit MOV (U2U form)
	MOV D0Ar4,D0Ar2
	AND D0Ar4,D0Ar4,#0x3
	LSR D0Ar4,D0Ar4,#0
	LSL D0Ar4,D0Ar4,#0x3
	MOV D1Ar5,D1RtP
	ADD D0Ar6,D1RtP,D0.6
	MOV D1RtP,PC
	ADD D1RtP,D1RtP,#0x8
	B ldr_boot_main
	MOV D0.5,TXMASK
	OR D0.6,D0.5,#0x2
	MOV TXMASK,D0.6
	MOVA	A0StP,D1Re0	! 0xa3000860: unit-to-unit MOV (U2U form)
	MOV A0FrP,A0StP
	NOP
	NOP
	NOP
	MOV D0.6,TXPOLL
	TST D0.6,#0x2
	BEQ loc_00224
	MOV D0.6,TXSTAT
	NOP
	NOP
	NOP
	.global loc_00214
loc_00214:
	MOV D0.6,TXPOLL
	TST D0.6,#0x2
	BEQ loc_00214
	MOV D0.6,TXSTAT
	.global loc_00224
loc_00224:
	MOV TXMASK,D0.5
	CMP D0Re0,#0
	BNE lock_and_jump
	MOV TXMASKI,D0Re0
	LOCK0

/* 0xe0000238 XOR TXENABLE (stop this hardware thread) and loop */
	.global thread_halt
	.type thread_halt,@function
thread_halt:
	XOR TXENABLE,D0Re0,D0Re0
	B thread_halt

/* 0xe0000240 LOCK0 then MOV PC D0Re0 */
	.global lock_and_jump
	.type lock_and_jump,@function
lock_and_jump:
	LOCK0
	MOV PC,D0Re0

/* 0xe0000248 D1Ar1=0xABBAABBA magic; push args; SWITCH (debug trap) forever */
	.global fatal_trap_abba
	.type fatal_trap_abba,@function
fatal_trap_abba:
	MOV D1Ar1,#0xabba
	ADDT D1Ar1,D1Ar1,#0xabba
	MOVA	D0Re0,D1Ar1	! 0xa3180820: unit-to-unit MOV (U2U form)
	MOV D0Ar6,#0
	MSETL [A0StP++],D0Ar6,D0Ar4,D0Ar2

/* 0xe000025c SWITCH #0xC30006 forever */
	.global switch_trap_loop
	.type switch_trap_loop,@function
switch_trap_loop:
	SWITCH #0xc30006
	B switch_trap_loop

/* 0xe0000264 Toggle 0x02000004 (GPIO/LED) 1/0 forever */
	.global panic_blink_loop
	.type panic_blink_loop,@function
panic_blink_loop:
	MOVT D0FrT,#0x200
	ADD D0FrT,D0FrT,#0x4
	MOV D0Re0,#0x1
	SETD [D0FrT],D0Re0
	MOV D0Re0,#0
	SETD [D0FrT],D0Re0
	B panic_blink_loop
