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
	.extern _rom_date_to_mjd, _rom_mjd_to_date
	.extern _rom_strncat, _rom_strncpy, _rom_snprintf, _rom_bus_addr, _rom_cache_range
	.extern _rom_memset, _rom_strlen, _rom_memcpy, _rom_vsnprintf
	.extern _rom_strcmp, _rom_strchr, _rom_strcpy, _rom_memcmp, _rom_strncmp, _rom_sprintf, _rom_get_be32, _rom_put_be32, _rom_bitmap_op, _rom_get_be16, _rom_put_be16, _rom_strncasecmp, _rom_strrchr, _rom_strstr, _rom_strcasecmp, _rom_get_le16, _rom_get_le32, _rom_put_le16, _rom_put_le32
	.extern _rom_divsi3, _rom_udivsi3, _rom_modsi3, _rom_umodsi3
	.extern ___TBICtxRestore, ___TBICtxSave, _rom_gpio_pin_mode, _rom_gpio_pin_write
	.extern _rom_boot_trampoline, _rom_src_process
	.global _rom_start

_rom_start:
	.org 0x0000
	B	_rom_block_check	/* type-5 record block validation */
	.org 0x0014
	B	_rom_delay_unit		/* imageB callback slot +0x20 (record_cb); contract unknown, harmless */
	.org 0x0018
	B	_rom_delay_unit		/* imageB callback slot +0x28 (delay): boot-script DATA op 0, args (ctx, ctx[24], 0,0,0,4) */
	.org 0x003c
	B	_rom_delay_unit		/* imageB callback slot +0x18 (not used by ldr_boot) */
	.org 0x1034
	B	rom_unimpl_1034
	.org 0x1038
	B	rom_unimpl_1038

	/* ROM API branch table. Flash code fills the SRAM slots 0x80010000+off
	   with "B .-0xE004" (word 0xA0F8FFE0, imageA cache_mmu_init @0xe00010f0
	   writes it through the core-memory port for off = 0..0x314), so slot
	   `off` lands here at 0x80001FFC+off. One branch per slot. */
	.org 0x1ffc
	B	_rom_api_unimpl	/* slot 0x000 */
	B	_rom_api_unimpl	/* slot 0x004 */
	B	_rom_api_unimpl	/* slot 0x008 */
	B	_rom_api_unimpl	/* slot 0x00c */
	B	_rom_api_unimpl	/* slot 0x010 */
	B	_rom_api_unimpl	/* slot 0x014 */
	B	_rom_api_unimpl	/* slot 0x018 */
	B	_rom_api_unimpl	/* slot 0x01c */
	B	_rom_api_unimpl	/* slot 0x020 */
	B	_rom_api_unimpl	/* slot 0x024 */
	B	_rom_api_unimpl	/* slot 0x028 */
	B	_rom_api_unimpl	/* slot 0x02c */
	B	_rom_api_unimpl	/* slot 0x030 */
	B	_rom_api_unimpl	/* slot 0x034 */
	B	_rom_api_unimpl	/* slot 0x038 */
	B	_rom_api_unimpl	/* slot 0x03c */
	B	_rom_api_unimpl	/* slot 0x040 */
	B	_rom_api_unimpl	/* slot 0x044 */
	B	_rom_api_unimpl	/* slot 0x048 */
	B	_rom_api_unimpl	/* slot 0x04c */
	B	_rom_api_unimpl	/* slot 0x050 */
	B	_rom_api_unimpl	/* slot 0x054 */
	B	_rom_api_unimpl	/* slot 0x058 */
	B	_rom_api_unimpl	/* slot 0x05c */
	B	_rom_api_unimpl	/* slot 0x060 */
	B	_rom_api_unimpl	/* slot 0x064 */
	B	_rom_api_unimpl	/* slot 0x068 */
	B	_rom_api_unimpl	/* slot 0x06c */
	B	_rom_api_unimpl	/* slot 0x070 */
	B	_rom_api_unimpl	/* slot 0x074 */
	B	_rom_api_unimpl	/* slot 0x078 */
	B	_rom_api_unimpl	/* slot 0x07c */
	B	_rom_api_unimpl	/* slot 0x080 */
	B	_rom_api_unimpl	/* slot 0x084 */
	B	_rom_api_unimpl	/* slot 0x088 */
	B	_rom_api_unimpl	/* slot 0x08c */
	B	_rom_api_unimpl	/* slot 0x090 */
	B	_rom_api_unimpl	/* slot 0x094 */
	B	_rom_api_unimpl	/* slot 0x098 */
	B	_rom_api_unimpl	/* slot 0x09c */
	B	_rom_api_unimpl	/* slot 0x0a0 */
	B	_rom_api_unimpl	/* slot 0x0a4 */
	B	_rom_memset	/* slot 0x0a8 */
	B	_rom_strchr	/* slot 0x0ac */
	B	_rom_strcmp	/* slot 0x0b0 */
	B	_rom_api_unimpl	/* slot 0x0b4 */
	B	_rom_strcpy	/* slot 0x0b8 */
	B	_rom_isalnum	/* slot 0x0bc */
	B	_rom_isalpha	/* slot 0x0c0: isalpha (format-spec parser, rom_api.c) */
	B	_rom_api_unimpl	/* slot 0x0c4 */
	B	_rom_api_unimpl	/* slot 0x0c8 */
	B	_rom_api_unimpl	/* slot 0x0cc */
	B	_rom_api_unimpl	/* slot 0x0d0 */
	B	_rom_api_unimpl	/* slot 0x0d4 */
	B	_rom_isxdigit	/* slot 0x0d8: isxdigit (#x hex loop, rom_api.c) */
	B	_rom_api_unimpl	/* slot 0x0dc */
	B	_rom_tolower	/* slot 0x0e0: tolower (text_tolower_inplace, rom_api.c) */
	B	_rom_api_unimpl	/* slot 0x0e4 */
	B	_rom_api_unimpl	/* slot 0x0e8 */
	B	_rom_api_unimpl	/* slot 0x0ec */
	B	_rom_api_unimpl	/* slot 0x0f0 */
	B	_rom_api_unimpl	/* slot 0x0f4 */
	B	_rom_api_unimpl	/* slot 0x0f8 */
	B	_rom_api_unimpl	/* slot 0x0fc */
	B	_rom_api_unimpl	/* slot 0x100 */
	B	_rom_api_unimpl	/* slot 0x104 */
	B	_rom_api_unimpl	/* slot 0x108 */
	B	_rom_api_unimpl	/* slot 0x10c */
	B	_rom_api_unimpl	/* slot 0x110 */
	B	_rom_api_unimpl	/* slot 0x114 */
	B	_rom_memcmp	/* slot 0x118 */
	B	_rom_api_unimpl	/* slot 0x11c */
	B	_rom_strcasecmp	/* slot 0x120: case-insensitive compare (rom_api.c) */
	B	_rom_strcat	/* slot 0x124: strcat (append pattern, rom_api.c) */
	B	_rom_api_unimpl	/* slot 0x128 */
	B	_rom_strlen	/* slot 0x12c */
	B	_rom_api_unimpl	/* slot 0x130 */
	B	_rom_strncasecmp	/* slot 0x134 strncasecmp (ICY parser, list sort) */
	B	_rom_strncat	/* slot 0x138: strncat (rom_api.c) */
	B	_rom_strncmp	/* slot 0x13c */
	B	_rom_strncpy	/* slot 0x140 */
	B	_rom_api_unimpl	/* slot 0x144 */
	B	_rom_strrchr	/* slot 0x148: last occurrence of a char (extension) */
	B	_rom_api_unimpl	/* slot 0x14c */
	B	_rom_strstr	/* slot 0x150: substring search (URL parsing) */
	B	_rom_api_unimpl	/* slot 0x154 */
	B	_rom_api_unimpl	/* slot 0x158 */
	B	rom_audio_init_stub	/* slot 0x15c: SRC init (state, 4 bufs, 0x100, {16,2,48000,coef}) - no-op */
	B	_rom_src_process	/* slot 0x160: SRC process (rom_api.c) */
	B	_rom_api_unimpl	/* slot 0x164 */
	B	_rom_api_unimpl	/* slot 0x168 */
	B	_rom_memcpy	/* slot 0x16c */
	B	_rom_api_unimpl	/* slot 0x170 */
	B	_rom_api_unimpl	/* slot 0x174 */
	B	_rom_snprintf	/* slot 0x178 */
	B	_rom_api_unimpl	/* slot 0x17c */
	B	_rom_sprintf	/* slot 0x180 */
	B	_rom_vsnprintf	/* slot 0x184 */
	B	_rom_api_unimpl	/* slot 0x188 */
	B	_rom_api_unimpl	/* slot 0x18c */
	B	_rom_api_unimpl	/* slot 0x190 */
	B	_rom_get_be16	/* slot 0x194 */
	B	_rom_get_be32	/* slot 0x198 */
	B	_rom_put_be16	/* slot 0x19c (hyp) */
	B	_rom_put_be32	/* slot 0x1a0 */
	B	_rom_get_le16	/* slot 0x1a4: LE twin of get_be16 (UTF-16LE text walk) */
	B	_rom_get_le32	/* slot 0x1a8 (hyp: LE twin of get_be32) */
	B	_rom_put_le16	/* slot 0x1ac (hyp: LE twin of put_be16) */
	B	_rom_put_le32	/* slot 0x1b0 (hyp: LE twin of put_be32) */
	B	_rom_api_unimpl	/* slot 0x1b4 */
	B	_rom_crc16	/* slot 0x1b8 */
	B	_rom_date_to_mjd	/* slot 0x1bc date(d,m,y) -> day number (MJD) */
	B	_rom_mjd_to_date	/* slot 0x1c0 day number (MJD) -> y,m,d */
	B	_rom_api_unimpl	/* slot 0x1c4 */
	B	_rom_api_unimpl	/* slot 0x1c8 */
	B	_rom_api_unimpl	/* slot 0x1cc */
	B	_rom_api_unimpl	/* slot 0x1d0 */
	B	_rom_api_unimpl	/* slot 0x1d4 */
	B	_rom_api_unimpl	/* slot 0x1d8 */
	B	_rom_api_unimpl	/* slot 0x1dc */
	B	_rom_api_unimpl	/* slot 0x1e0 */
	B	_rom_api_unimpl	/* slot 0x1e4 */
	B	_rom_api_unimpl	/* slot 0x1e8 */
	B	_rom_api_unimpl	/* slot 0x1ec */
	B	_rom_api_unimpl	/* slot 0x1f0 */
	B	_rom_api_unimpl	/* slot 0x1f4 */
	B	_rom_api_unimpl	/* slot 0x1f8 */
	B	_rom_api_unimpl	/* slot 0x1fc */
	B	_rom_api_unimpl	/* slot 0x200 */
	B	_rom_api_unimpl	/* slot 0x204 */
	B	_rom_api_unimpl	/* slot 0x208 */
	B	_rom_api_unimpl	/* slot 0x20c */
	B	_rom_api_unimpl	/* slot 0x210 */
	B	_rom_api_unimpl	/* slot 0x214 */
	B	_rom_api_unimpl	/* slot 0x218 */
	B	_rom_api_unimpl	/* slot 0x21c */
	B	_rom_api_unimpl	/* slot 0x220 */
	B	_rom_api_unimpl	/* slot 0x224 */
	B	_rom_api_unimpl	/* slot 0x228 */
	B	_rom_api_unimpl	/* slot 0x22c */
	B	_rom_api_unimpl	/* slot 0x230 */
	B	_rom_api_unimpl	/* slot 0x234 */
	B	_rom_api_unimpl	/* slot 0x238 */
	B	_rom_api_unimpl	/* slot 0x23c */
	B	_rom_api_unimpl	/* slot 0x240 */
	B	_rom_api_unimpl	/* slot 0x244 */
	B	_rom_api_unimpl	/* slot 0x248 */
	B	_rom_api_unimpl	/* slot 0x24c */
	B	_rom_api_unimpl	/* slot 0x250 */
	B	_rom_api_unimpl	/* slot 0x254 */
	B	_rom_api_unimpl	/* slot 0x258 */
	B	_rom_api_unimpl	/* slot 0x25c */
	B	_rom_api_unimpl	/* slot 0x260 */
	B	_rom_api_unimpl	/* slot 0x264 */
	B	_rom_bus_addr	/* slot 0x268 (hyp: virt->bus addr) */
	B	_rom_cache_range	/* slot 0x26c (hyp: cache flush/invalidate (ptr,len) around DMA) */
	B	_rom_divsi3	/* slot 0x270 */
	B	_rom_udivsi3	/* slot 0x274 */
	B	_rom_modsi3	/* slot 0x278 */
	B	_rom_umodsi3	/* slot 0x27c */
	B	rom_host_req	/* slot 0x280 (hyp: host/DA request, not serviced) */
	B	___TBICtxRestore	/* slot 0x284 */
	B	___TBICtxSave	/* slot 0x288 */
	B	_rom_api_unimpl	/* slot 0x28c */
	B	_rom_api_unimpl	/* slot 0x290 */
	B	_rom_api_unimpl	/* slot 0x294 */
	B	_rom_api_unimpl	/* slot 0x298 */
	B	_rom_api_unimpl	/* slot 0x29c */
	B	_rom_api_unimpl	/* slot 0x2a0 */
	B	_rom_api_unimpl	/* slot 0x2a4 */
	B	_rom_api_unimpl	/* slot 0x2a8 */
	B	_rom_api_unimpl	/* slot 0x2ac */
	B	_rom_api_unimpl	/* slot 0x2b0 */
	B	_rom_api_unimpl	/* slot 0x2b4 */
	B	_rom_api_unimpl	/* slot 0x2b8 */
	B	_rom_api_unimpl	/* slot 0x2bc */
	B	_rom_api_unimpl	/* slot 0x2c0 */
	B	_rom_api_unimpl	/* slot 0x2c4 */
	B	_rom_api_unimpl	/* slot 0x2c8 */
	B	_rom_api_unimpl	/* slot 0x2cc */
	B	_rom_api_unimpl	/* slot 0x2d0 */
	B	_rom_api_unimpl	/* slot 0x2d4 */
	B	_rom_api_unimpl	/* slot 0x2d8 */
	B	_rom_bitmap_op	/* slot 0x2dc (hyp: bitmap test/write) */
	B	_rom_api_unimpl	/* slot 0x2e0 */
	B	_rom_api_unimpl	/* slot 0x2e4 */
	B	_rom_api_unimpl	/* slot 0x2e8 */
	B	_rom_api_unimpl	/* slot 0x2ec */
	B	_rom_api_unimpl	/* slot 0x2f0 */
	B	_rom_api_unimpl	/* slot 0x2f4 */
	B	_rom_api_unimpl	/* slot 0x2f8 */
	B	_rom_api_unimpl	/* slot 0x2fc */
	B	_rom_gpio_pin_mode	/* slot 0x300 */
	B	_rom_api_unimpl	/* slot 0x304 */
	B	_rom_api_unimpl	/* slot 0x308 */
	B	_rom_api_unimpl	/* slot 0x30c */
	B	_rom_api_unimpl	/* slot 0x310 */
	B	_rom_gpio_pin_write	/* slot 0x314 */

	/* Unimplemented ROM API slot: named spin so traces show it. */
	.global _rom_api_unimpl
_rom_api_unimpl:
	B	_rom_api_unimpl

	.org 0x4000
rom_unimpl_0000: B rom_unimpl_0000
rom_unimpl_0018: B rom_unimpl_0018
rom_unimpl_003c: B rom_unimpl_003c

/* ROM API slot 0x280 - HYPOTHESIS: debug-adapter/host request channel.
 * Callers (MEOS kernel 0x800238A8..0x8002463C, 12 sites) spill
 * {D0Ar4, D1Ar3, D0Ar2, D1Ar1} to A0StP-16..-4 (the SWITCH host-call frame
 * layout of tbilogf.S / tbiunexp.S), D0Ar4 = TBID thread/istat bits | op
 * (0x1201, 0x0A01, 0x1E01, 0x2201, 0x2E01, +0x400), and handle the TBIRES
 * {D0Re0 = 0, D1Re0 != 0} as "request not serviced" (state restored / -1 / -5).
 * Without a debug adapter attached nothing services the request: return that.
 * Returns TBIRES D0Re0 = 0, D1Re0 = -1. */
rom_host_req:
	MOV	D0Re0, #0
	MOV	D1Re0, #-1
	MOV	PC, D1RtP
/* ROM API slot 0x15C - audio channel setup, contract only partly known.
 * Caller (0037 core 0xB00A0DE0, 0286 core 0xB0102AF4): D1Ar1 = channel+0x1C,
 * D0Ar2..D1Ar5 = four buffer pointers (0x82005D88/EA8/60E8/6168 in both
 * firmwares), D0Ar6 = 0x100, stack = {GbP-relative ptr, 48000, 0, 2, 16}
 * (48 kHz, 2 channels, 16 bit). The return value is not used. Returning 0
 * without side effects lets both firmwares continue (verified with
 * METAEMU_ROM_UNIMPL_RET0); the real routine probably also programs the
 * audio hardware, which is not modelled yet. */
rom_audio_init_stub:
	MOV	D0Re0, #0
	MOV	PC, D1RtP


rom_unimpl_1034: B rom_unimpl_1034
rom_unimpl_1038: B rom_unimpl_1038

	/* True boot ROM entry point */
	.org 0x5000
rom_boot_entry:
	B	_rom_boot_trampoline
