/* Clean-room replacement for the FS2026 (Chorus 3) on-chip boot ROM.
 * The real ROM was never dumped. Entry points are the addresses the flash
 * code jumps to (image B trampolines: MOVT A0.3,#0x8000 ; JUMP A0.3,#off).
 * Each routine is reconstructed from its observed contract; unknown entries
 * park in rom_unimpl_<off> (a named spin) so traces show which one is hit.
 * Executed instruction-by-instruction by metaemu (LLE, no interception). */

	.text
	.extern _rom_block_check
	.extern _rom_delay_unit
	.extern _rom_crc16
	.extern _rom_boot_trampoline
	.global _rom_start

_rom_start:
	.org 0x0000
	B	_rom_block_check	/* type-5 record block validation */
	.org 0x0014
	B	_rom_delay_unit		/* script op 0: one delay unit */
	.org 0x003c
	B	rom_unimpl_003c
	.org 0x1034
	B	rom_unimpl_1034
	.org 0x1038
	B	rom_unimpl_1038

	/* ROM function area 0x80002000+ (reached through the RAM vector table
	   0x80010004+ and through pointers such as [A1GbP+0x20] in stage3). */
	.org 0x21b4
	B	_rom_crc16		/* crc16(buf, len, init): CCITT-FALSE */

	/* ROM API dispatch (0x80002270) - DFU/stage3 calls this. Return 0. */
	.org 0x2270
	B	rom_api_stub
rom_api_stub:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	/* ROM API area 0x80002300+ : the core jumps here through the SRAM
	   vector table. Keep every entry a "return 0" stub so the core does not
	   run off into the zero-filled tail of the ROM. */
	.org 0x2300
rom_api_2300: B rom_api_stub
	.org 0x2310
rom_api_2310: B rom_api_stub
	.org 0x2320
rom_api_2320: B rom_api_stub
	.org 0x2330
rom_api_2330: B rom_api_stub
	.org 0x2340
rom_api_2340: B rom_api_stub

	.org 0x3000
rom_kapi_00a8:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x3100
rom_kapi_012c:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x3200
rom_kapi_016c:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x3300
rom_kapi_0184:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x3400
rom_kapi_0270:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x3410
rom_kapi_0274:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x3420
rom_kapi_027c:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x3430
rom_kapi_0284:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x3440
rom_kapi_0288:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x3500
rom_kapi_0300:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x3600
rom_kapi_0314:
	MOV    D0Re0, #0
	MOV    PC, D1RtP

	.org 0x4000
rom_unimpl_0000: B rom_unimpl_0000
rom_unimpl_0018: B rom_unimpl_0018
rom_unimpl_003c: B rom_unimpl_003c
rom_unimpl_1034: B rom_unimpl_1034
rom_unimpl_1038: B rom_unimpl_1038

	/* True boot ROM entry point */
	.org 0x5000
rom_boot_entry:
	B	_rom_boot_trampoline
