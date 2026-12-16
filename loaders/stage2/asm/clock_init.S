/* clock_init.S — mode dispatch logic (0x0084 - 0x0108) */

	.section .text.clock_init
	.global _stage2_dispatch

#include "stage2.h"

/* Dispatch at 0x84 — called after self-relocation memcpy returns */
_stage2_dispatch:
	/* D0.5 holds boot flags (saved from D0Ar2) */
	LSR	D0.8,D0.5,#0x14		/* 0x84: 52416840 */
	AND	D0.8,D0.8,#0x3		/* 0x88: 22400018 */
	CMP	D0.8,#0x1		/* 0x8C: 72400008 */
	BEQ	_stage2_mode_a		/* 0x90: a00000a2 */

	LSR	D0.8,D0.5,#0x12		/* 0x94: 52416440 */
	AND	D0.8,D0.8,#0x3		/* 0x98: 22400018 */
	CMP	D0.8,#0x3		/* 0x9C: 72400018 */
	BNE	_stage2_mode_b		/* 0xA0: a0000184 */

/* Mode A: USB DFU recovery (0xA4 - 0xCC)
 * Copy imageA (0x20000 bytes) from 0xE0000EC0 to 0xE0020EC0
 * Then jump to 0xE0030108 (imageA entry)
 */
_stage2_mode_a:
	MOVT	D1Ar1,#0xE000		/* 0xA4: 031f0005 */
	ADD	D1Ar1,D1Ar1,#0		/* 0xA8: 03180000 */
	MOVT	D0Ar2,#0xE000		/* 0xAC: 021f0005 */
	ADD	D0Ar2,D0Ar2,#0xEC0	/* 0xB0: 02187600 */
	MOVT	D1Ar3,#0x2		/* 0xB4: 03100015 */
	ADD	D1Ar3,D1Ar3,#0		/* 0xB8: 03100000 */
	MOVT	D1RtP,#0xE000		/* 0xBC: 03270005 */
	ADD	D1RtP,D1RtP,#0		/* 0xC0: 03200000 */
	MOVT	D0.8,#0xE003		/* 0xC4: 0247001d */
	ADD	D0.8,D0.8,#0x108	/* 0xC8: 02400840 */
	MOV	PC,D0.8			/* 0xCC: a34004a0 */

/* Mode B: Normal boot (0xD0 - 0x108)
 * Copy imageB (D0.7 bytes) from 0xE0020EC0 to 0xE0020EC0
 * Call 0xE0030108, then restore regs and jump to 0xE0000010 (imageB entry)
 */
_stage2_mode_b:
	MOVT	D1Ar1,#0xE000		/* 0xD0: 031f0005 */
	ADD	D1Ar1,D1Ar1,#0		/* 0xD4: 03180000 */
	MOVT	D0Ar2,#0xE002		/* 0xD8: 021f0015 */
	ADD	D0Ar2,D0Ar2,#0xEC0	/* 0xDC: 02187600 */
	/* MOV D1Ar3,D0.7 (cross D0->D1) doesn't re-encode identically */
	MOVA	D1Ar3,D0.7	/* 0xa3388440: unit-to-unit MOV (U2U form) */
	MOVT	D1RtP,#0xE003		/* 0xE4: 0327001d */
	ADD	D1RtP,D1RtP,#0x108	/* 0xE8: 03200840 */
	SWAP	PC,D1RtP		/* 0xEC: a3200aa0 */

	/* After memcpy returns, restore original args and jump to imageB entry */
	/* MOV D1Ar1,D0.6 (cross D0->D1) doesn't re-encode identically */
	MOVA	D1Ar1,D0.6	/* 0xa330c440: unit-to-unit MOV (U2U form) */
	MOV	D0Ar2,D0.5		/* 0xF4: 00180a04 */
	MOV	D1RtP,D1.7		/* 0xF8: 01200e04 */
	MOVT	D0.8,#0xE000		/* 0xFC: 02470005 */
	ADD	D0.8,D0.8,#0x10		/* 0x100: 02400080 */
	MOV	PC,D0.8			/* 0x104: a34004a0 */
