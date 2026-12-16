/* crt0.S — stage2 main entry, clock init, length computation, register save
 * Runs at 0xE000001C after entry trampolines
 */

	.section .text.crt0
	.global _stage2_main

#include "stage2.h"

_stage2_main:
	/* Set bit2 of system clock control at 0x04830030 */
	MOVT	A0.2,#0x483		/* 0x1C: 8210241d */
	ADD	A0.2,A0.2,#0x30		/* 0x20: 82100180 */
	GETD	D0.8,[A0.2]		/* 0x24: c6408062 */
	OR	D0.8,D0.8,#0x4		/* 0x28: 32400020 */
	SETD	[A0.2],D0.8		/* 0x2C: b6408062 */

	/* Compute imageA length: D0.7 = D1Ar3 (blob end) - 0xE002EC0 (imageA end) */
	MOVT	D0.8,#0xE002		/* 0x30: 02470015 */
	ADD	D0.8,D0.8,#0xEC0	/* 0x34: 02407600 */
	SUB	D0.7,D0.7,D0.8		/* 0x38: 1039d000 */

	/* Save boot arguments from ROM trampoline:
	 * D1Ar1 = boot descriptor (0xE00F0000)
	 * D0Ar2 = boot flags (EMU_STRAP value)
	 * D1Ar3 = blob end (from ROM_BLOB_END)
	 * 
	 * Note: MOV D0.6,D1Ar1 (cross D1->D0) doesn't re-encode identically,
	 * so we emit the exact original opcode.
	 * Original: 0x3C = a3198820 (MOV D0.6,D1Ar1)
	 */
	MOVA	D0.6,D1Ar1	/* 0xa3198820: unit-to-unit MOV (U2U form) */
	MOV	D0.5,D0Ar2		/* 0x40: 00280604 */
	MOV	D1.7,D1RtP		/* 0x44: 01380804 */

	/* Set up imageA copy params:
	 * D1Ar1 = dest (0xE0030000) = stage2 self-reloc target
	 * D0Ar2 = src (0xE0000000)
	 * D1Ar3 = len (0xEC0) = stage2 size
	 */
	MOVT	D1Ar1,#0xE003		/* 0x48: 031f001d */
	ADD	D1Ar1,D1Ar1,#0		/* 0x4C: 03180000 */
	MOVT	D0Ar2,#0xE000		/* 0x50: 021f0005 */
	ADD	D0Ar2,D0Ar2,#0		/* 0x54: 02180000 */
	MOVT	D1Ar3,#0		/* 0x58: 03100005 */
	ADD	D1Ar3,D1Ar3,#0xEC0	/* 0x5C: 03107600 */

	/* Jump to memcpy at 0xE0030108 (PC-relative via D1RtP) */
	MOVT	D1RtP,#0xE000		/* 0x60: 03270005 */
	ADD	D1RtP,D1RtP,#0x108	/* 0x64: 03200840 */
	SWAP	PC,D1RtP		/* 0x68: a3200aa0 */
