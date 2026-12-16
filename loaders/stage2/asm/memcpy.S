/* memcpy.S — word copy loop at 0xE0030108 (0x0108 - 0x0120) */

	.section .text.memcpy
	.global _stage2_memcpy

#include "stage2.h"

_stage2_memcpy:
	GETD	D0Re0,[D0Ar2++]		/* 0x108: c600c1a3 */
	ADD	D1Ar3,D1Ar3,#-4		/* 0x10C: 0317ffe2 */
	SETD	[D1Ar1++],D0Re0		/* 0x110: b600c1c3 */
	CMP	D1Ar3,#0		/* 0x114: 73100000 */
	BNE	_stage2_memcpy		/* 0x118: a0ffff84 */
	MOV	PC,D1RtP			/* 0x11C: a32008a0 */
