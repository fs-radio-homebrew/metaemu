/* core_mem.c -- Meta core memory (0x80000000..0x800007FF) write port
 * imageB (FS2026 bootloader init stage / LDR loader), code 0xe0000280..0xe00003e4
 *
 * Readable C reconstruction from the metag decompilation. It compiles with metag GCC 4.2.4
 * but is NOT byte-identical: the exact image is built from asm/core_mem.S.
 */
#include "imageB.h"

/*
 * 0xe0000280  core_mem_write()
 *   Write words to Meta core memory 0x80000000-0x800007FF via data port 0x04830308 (busy 0x04830318)
 */
int core_mem_write(param_1, param_2, param_3)
  uint param_1; uint param_2; int param_3;
{
  int bank;          /* iVar1: core-memory bank (D1Re0), also the return value */
  uint addr_off;     /* uVar2 (1st use): param_1 - 0x80000000 */
  uint off;          /* uVar2 (2nd use): byte offset in the source buffer (D0Ar6) */
  int *busy_reg;     /* piVar3 */

  addr_off = param_1 + 0x80000000;
  if (addr_off < 0x800) {
    if (addr_off < 0x200) {
      bank = ((param_1 & 0x70000) >> 0x10) + 0x10;
      if (addr_off == 0x1ff) {
        return bank;
      }
    }
    else {
      bank = -1;
    }
    do {
    } while (REG_04830318 == 1);
    if (param_2 != 0) {
      off = 0;
      busy_reg = (int *)(&REG_04830318);
      do {
        if (param_3 == 0) {
          REG_04830308 = 0;
        }
        else {
          REG_04830308 = *(undefined4 *)(off + param_3);
        }
        off = off + 4;
        do {
        } while (*busy_reg == 1);
        param_1 = param_1 + 4;
        if (param_1 == 0xffff) {
          bank = bank + 1;
          busy_reg = (int *)(bank * 0x100000);
        }
      } while (off < param_2);
    }
    bank = 0;
  }
  else {
    bank = -1;
  }
  return bank;
}
