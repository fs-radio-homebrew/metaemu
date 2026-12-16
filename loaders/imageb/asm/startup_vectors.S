/* startup_vectors.S -- reset vector, exception vectors, on-chip ROM import thunks (0x8000xxxx / 0xC000xxxx)
 * imageB (init stage / LDR boot loader) 0xe0000000..0xe00000d4
 * Symbolic metag assembly of the original binary: byte-exact.
 * MOVA = unconditional unit-to-unit MOV (0xA3 U2U encoding); plain MOV would
 * pick the ALU form, so MOVA is used where the original has the U2U word. */
	.section .text.startup_vectors,"ax"


/* 0xe0000000 Vector 0: B 0x8 */
	.global reset_vector
	.type reset_vector,@function
reset_vector:
	B reset_entry
	NOP

/* 0xe0000008 Loads D1RtP=0xE0000000 then falls into vector table / crt0 */
	.global reset_entry
	.type reset_entry,@function
reset_entry:
	MOVT D1RtP,#0xe000
	ADD D1RtP,D1RtP,#0
	B crt0_start
	B thread_halt
	NOP
	B mmap_flash_read_cs1
	NOP
	B mmap_flash_read_cs0
	NOP

/* 0xe000002c ROM import: JUMP 0x8000003c */
	.global rom8000_003c_thunk
	.type rom8000_003c_thunk,@function
rom8000_003c_thunk:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x3c

/* 0xe0000034 ROM import: JUMP 0x80000014 */
	.global rom8000_0014_thunk
	.type rom8000_0014_thunk,@function
rom8000_0014_thunk:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x14

/* 0xe000003c ROM import: JUMP 0x80000018 */
	.global rom8000_0018_thunk
	.type rom8000_0018_thunk,@function
rom8000_0018_thunk:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x18
	B panic_blink_loop
	NOP
	B thread_halt
	NOP
	B thread_halt
	NOP

/* 0xe000005c ROM import: JUMP 0x80001034 */
	.global rom8000_1034_thunk
	.type rom8000_1034_thunk,@function
rom8000_1034_thunk:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x1034

/* 0xe0000064 ROM import: JUMP 0x80001038 */
	.global rom8000_1038_thunk
	.type rom8000_1038_thunk,@function
rom8000_1038_thunk:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x1038

/* 0xe000006c ROM import: JUMP 0x8000003c */
	.global rom8000_003c_thunk2
	.type rom8000_003c_thunk2,@function
rom8000_003c_thunk2:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x3c

/* 0xe0000074 ROM import: JUMP 0x80000014 */
	.global rom8000_0014_thunk2
	.type rom8000_0014_thunk2,@function
rom8000_0014_thunk2:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x14

/* 0xe000007c ROM import: JUMP 0x80000018 */
	.global rom8000_0018_thunk2
	.type rom8000_0018_thunk2,@function
rom8000_0018_thunk2:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x18

/* 0xe0000084 -> panic_blink_loop */
	.global vec_panic_loop_a
	.type vec_panic_loop_a,@function
vec_panic_loop_a:
	B panic_blink_loop
	NOP

/* 0xe000008c -> thread_halt */
	.global vec_thread_halt_a
	.type vec_thread_halt_a,@function
vec_thread_halt_a:
	B thread_halt
	NOP

/* 0xe0000094 -> thread_halt */
	.global vec_thread_halt_b
	.type vec_thread_halt_b,@function
vec_thread_halt_b:
	B thread_halt
	NOP

/* 0xe000009c ROM import: JUMP 0xC0000034 */
	.global romC000_0034_thunk
	.type romC000_0034_thunk,@function
romC000_0034_thunk:
	MOVT A0.3,#0xc000
	JUMP A0.3,#0x34

/* 0xe00000a4 ROM import: JUMP 0xC0000038 */
	.global romC000_0038_thunk
	.type romC000_0038_thunk,@function
romC000_0038_thunk:
	MOVT A0.3,#0xc000
	JUMP A0.3,#0x38

/* 0xe00000ac ROM import: JUMP 0xC000003c */
	.global romC000_003c_thunk
	.type romC000_003c_thunk,@function
romC000_003c_thunk:
	MOVT A0.3,#0xc000
	JUMP A0.3,#0x3c

/* 0xe00000b4 ROM import: JUMP 0xC0000014 */
	.global romC000_0014_thunk
	.type romC000_0014_thunk,@function
romC000_0014_thunk:
	MOVT A0.3,#0xc000
	JUMP A0.3,#0x14

/* 0xe00000bc ROM import: JUMP 0xC0000018 */
	.global romC000_0018_thunk
	.type romC000_0018_thunk,@function
romC000_0018_thunk:
	MOVT A0.3,#0xc000
	JUMP A0.3,#0x18

/* 0xe00000c4 -> panic_blink_loop */
	.global vec_panic_loop_b
	.type vec_panic_loop_b,@function
vec_panic_loop_b:
	B panic_blink_loop
	NOP

/* 0xe00000cc -> thread_halt */
	.global vec_thread_halt_c
	.type vec_thread_halt_c,@function
vec_thread_halt_c:
	B thread_halt
	NOP
