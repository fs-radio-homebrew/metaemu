/* startup_vectors.S -- reset vector + three boot callback tables (slots jump to imageB code or on-chip ROM 0x8000xxxx / 0xC000xxxx)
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

/* ---- Boot callback tables ------------------------------------------------
 * Three identical 8-slot tables (8 bytes per slot). crt0 passes the base of one
 * to ldr_boot_main in D1Ar3 (0xE0000014, or 0xE0000094 if the ROM passes
 * D0Ar2 == 2); ldr_boot uses slots +0x20 (record callback), +0x28 (delay) and
 * +0x30 (abort). Slots that jump into the on-chip ROM (never dumped) are named
 * after their role here; the ROM side is the clean-room loaders/rom.
 *
 *   slot  role       tab0 @0x14            tab1 @0x54     tab2 @0x94
 *   +00   halt       thread_halt           thread_halt    thread_halt
 *   +08   read1      mmap_flash_read_cs1   ROM 80001034   ROM C0000034
 *   +10   read0      mmap_flash_read_cs0   ROM 80001038   ROM C0000038
 *   +18   rom_3c     ROM 8000003C          ROM 8000003C   ROM C000003C
 *   +20   record_cb  ROM 80000014          ROM 80000014   ROM C0000014
 *   +28   delay      ROM 80000018          ROM 80000018   ROM C0000018
 *   +30   abort      panic_blink_loop      panic_blink_loop  panic_blink_loop
 *   +38   halt2      thread_halt           thread_halt    thread_halt
 */

/* tab0 @0x14: imageB flash readers (selected by crt0: default) */
/* 0xe0000014 tab0+0x00: unused slot: stop thread -> thread_halt */
	.global tab0_halt
	.type tab0_halt,@function
tab0_halt:
	B thread_halt
	NOP
/* 0xe000001c tab0+0x08: reader 1 (tab0: memory-mapped flash CS1) -> mmap_flash_read_cs1 */
	.global tab0_read1
	.type tab0_read1,@function
tab0_read1:
	B mmap_flash_read_cs1
	NOP
/* 0xe0000024 tab0+0x10: reader 0 (tab0: memory-mapped flash CS0) -> mmap_flash_read_cs0 */
	.global tab0_read0
	.type tab0_read0,@function
tab0_read0:
	B mmap_flash_read_cs0
	NOP
/* 0xe000002c tab0+0x18: not used by ldr_boot -> ROM 0x8000003C */
	.global tab0_rom_3c
	.type tab0_rom_3c,@function
tab0_rom_3c:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x3c
/* 0xe0000034 tab0+0x20: record callback, passed to ldr_read_record [hyp: CRC check / consume] -> ROM 0x80000014 */
	.global tab0_record_cb
	.type tab0_record_cb,@function
tab0_record_cb:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x14
/* 0xe000003c tab0+0x28: delay unit, called N times by boot-script DATA op 0 -> ROM 0x80000018 */
	.global tab0_delay
	.type tab0_delay,@function
tab0_delay:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x18
/* 0xe0000044 tab0+0x30: abort (error codes 0,-2,-5,-6; boot-key exit) -> panic_blink_loop */
	.global tab0_abort
	.type tab0_abort,@function
tab0_abort:
	B panic_blink_loop
	NOP
/* 0xe000004c tab0+0x38: unused slot: stop thread -> thread_halt */
	.global tab0_halt2
	.type tab0_halt2,@function
tab0_halt2:
	B thread_halt
	NOP

/* tab1 @0x54: ROM 0x8000_1034/1038 readers (not selected by this crt0) */
/* 0xe0000054 tab1+0x00: unused slot: stop thread -> thread_halt */
	.global tab1_halt
	.type tab1_halt,@function
tab1_halt:
	B thread_halt
	NOP
/* 0xe000005c tab1+0x08: reader 1 (tab0: memory-mapped flash CS1) -> ROM 0x80001034 */
	.global tab1_read1
	.type tab1_read1,@function
tab1_read1:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x1034
/* 0xe0000064 tab1+0x10: reader 0 (tab0: memory-mapped flash CS0) -> ROM 0x80001038 */
	.global tab1_read0
	.type tab1_read0,@function
tab1_read0:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x1038
/* 0xe000006c tab1+0x18: not used by ldr_boot -> ROM 0x8000003C */
	.global tab1_rom_3c
	.type tab1_rom_3c,@function
tab1_rom_3c:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x3c
/* 0xe0000074 tab1+0x20: record callback, passed to ldr_read_record [hyp: CRC check / consume] -> ROM 0x80000014 */
	.global tab1_record_cb
	.type tab1_record_cb,@function
tab1_record_cb:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x14
/* 0xe000007c tab1+0x28: delay unit, called N times by boot-script DATA op 0 -> ROM 0x80000018 */
	.global tab1_delay
	.type tab1_delay,@function
tab1_delay:
	MOVT A0.3,#0x8000
	JUMP A0.3,#0x18
/* 0xe0000084 tab1+0x30: abort (error codes 0,-2,-5,-6; boot-key exit) -> panic_blink_loop */
	.global tab1_abort
	.type tab1_abort,@function
tab1_abort:
	B panic_blink_loop
	NOP
/* 0xe000008c tab1+0x38: unused slot: stop thread -> thread_halt */
	.global tab1_halt2
	.type tab1_halt2,@function
tab1_halt2:
	B thread_halt
	NOP

/* tab2 @0x94: ROM window 0xC000_0000 (selected when ROM passes D0Ar2 == 2) */
/* 0xe0000094 tab2+0x00: unused slot: stop thread -> thread_halt */
	.global tab2_halt
	.type tab2_halt,@function
tab2_halt:
	B thread_halt
	NOP
/* 0xe000009c tab2+0x08: reader 1 (tab0: memory-mapped flash CS1) -> ROM 0xC0000034 */
	.global tab2_read1
	.type tab2_read1,@function
tab2_read1:
	MOVT A0.3,#0xc000
	JUMP A0.3,#0x34
/* 0xe00000a4 tab2+0x10: reader 0 (tab0: memory-mapped flash CS0) -> ROM 0xC0000038 */
	.global tab2_read0
	.type tab2_read0,@function
tab2_read0:
	MOVT A0.3,#0xc000
	JUMP A0.3,#0x38
/* 0xe00000ac tab2+0x18: not used by ldr_boot -> ROM 0xC000003C */
	.global tab2_rom_3c
	.type tab2_rom_3c,@function
tab2_rom_3c:
	MOVT A0.3,#0xc000
	JUMP A0.3,#0x3c
/* 0xe00000b4 tab2+0x20: record callback, passed to ldr_read_record [hyp: CRC check / consume] -> ROM 0xC0000014 */
	.global tab2_record_cb
	.type tab2_record_cb,@function
tab2_record_cb:
	MOVT A0.3,#0xc000
	JUMP A0.3,#0x14
/* 0xe00000bc tab2+0x28: delay unit, called N times by boot-script DATA op 0 -> ROM 0xC0000018 */
	.global tab2_delay
	.type tab2_delay,@function
tab2_delay:
	MOVT A0.3,#0xc000
	JUMP A0.3,#0x18
/* 0xe00000c4 tab2+0x30: abort (error codes 0,-2,-5,-6; boot-key exit) -> panic_blink_loop */
	.global tab2_abort
	.type tab2_abort,@function
tab2_abort:
	B panic_blink_loop
	NOP
/* 0xe00000cc tab2+0x38: unused slot: stop thread -> thread_halt */
	.global tab2_halt2
	.type tab2_halt2,@function
tab2_halt2:
	B thread_halt
	NOP
