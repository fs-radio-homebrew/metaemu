/* dispatch_stub.S — PC-relative jump to dispatch (0x006C - 0x0080)
 * Executed after memcpy returns via SWAP PC,D1RtP from crt0.
 * Computes PC-relative jump to _stage2_dispatch at 0x84.
 */

	.section .text.dispatch_stub
	.global _stage2_dispatch_stub

_stage2_dispatch_stub:
	/* D0.8 = 3 + 8 = 0xB? Original: MOVT D0.8,#0x3; ADD #0; ADD #0x8 */
	MOVT	D0.8,#0x3		/* 0x6C: 0240001d */
	ADD	D0.8,D0.8,#0		/* 0x70: 02400000 */
	ADD	D0.8,D0.8,#0x8		/* 0x74: 02400040 */

	/* D0.9 = PC (which is 0x7C at this instruction) */
	MOV	D0.9,PC		/* 0x78: a3025420 */

	/* D0.8 = D0.8 + D0.9 = 0xB + PC = 0x84 (dispatch address) */
	ADD	D0.8,D0.8,D0.9		/* 0x7C: 00421200 */

	/* Jump to dispatch */
	MOV	PC,D0.8		/* 0x80: a34004a0 */
