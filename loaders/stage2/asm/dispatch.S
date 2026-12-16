/* dispatch.S — end-of-code marker at 0x0120.
 * The original stage2 (dump/boot_0286/stage2_loader.bin) has no code past
 * 0x011C (memcpy's MOV PC,D1RtP); 0x0120..0x0EC0 is zero padding.
 */

	.section .text.dispatch
	.global _stage2_dispatch_entry

_stage2_dispatch_entry:
