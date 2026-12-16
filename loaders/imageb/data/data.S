/* data.S -- imageB rodata + initialised data + bss image (0xe0001a48..0xe0002000)
 * Byte-exact. Pointers are absolute (link base 0xE0000000). */
	.section .data.image,"aw"

	.space 832
	SWAP	PC,D1.5		! 0xe0001d84: a3280aa0 (lone instruction word in the data image)
	.space 628
