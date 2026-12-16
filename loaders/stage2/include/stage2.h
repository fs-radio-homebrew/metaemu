/* stage2.h — register map and constants for stage2 loader (FS2026-0500) */

#ifndef STAGE2_H
#define STAGE2_H

/* System registers accessed by stage2 */
#define REG_SYS_CLK_CTRL    0x04830030  /* clock control, bit2 = stage2 active */

/* Memory addresses */
#define LOAD_BASE           0xE0000000  /* where ROM loads the block chain */
#define STAGE2_SELF_BASE    0xE0030000  /* stage2 relocates itself here */
#define IMAGE_A_BASE        0xE0000000  /* imageA (DFU) at blob start + 0xEC0 */
#define IMAGE_B_BASE        0xE0020EC0  /* imageB (normal) at blob start + 0x20EC0 */
#define IMAGE_A_SIZE        0x20000     /* 128 KiB */
#define IMAGE_B_SIZE        0x2000      /* 8 KiB */
#define BLOB_END            0xE0022EC0  /* end of loaded blob */

/* Boot descriptor written by ROM */
#define BOOT_DESC           0xE00F0000

/* ROM_BLOB_END stored by ROM at 0x80010810 */
#define ROM_BLOB_END_ADDR   0x80010810

/* Boot flags (from EMU_STRAP, passed in D0Ar2 to stage2) */
#define BOOT_FLAGS_IMAGE_A  0x00100000  /* (flags>>20)&3 == 1 */
#define BOOT_FLAGS_IMAGE_B  0x00000000  /* otherwise image B */

/* Entry points after memcpy */
#define IMAGE_A_ENTRY       0xE0030108  /* stage2 self + 0x108 */
#define IMAGE_B_ENTRY       0xE0000010  /* imageB entry at +0x10 */

/* Assembler register aliases for readability (metag ABI) */
#define D1Ar1   0
#define D0Ar2   1
#define D1Ar3   2
#define D1RtP   3
#define D0Re0   4
#define A0StP   5
#define A0FrP   6
#define A1GbP   7

#endif /* STAGE2_H */
