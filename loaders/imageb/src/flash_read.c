/*
 * flash_read.c -- memory-mapped flash readers + LDR record reader
 * imageB (FS2026 bootloader init stage / LDR loader), code 0xe0000cc0..0xe0000e30
 *
 * Readable C reconstruction from the metag decompilation. It compiles with metag GCC 4.2.4
 * but is NOT byte-identical: the exact image is built from asm/flash_read.S.
 */
#include "imageB.h"

/*
 * 0xe0000cc0  mmap_flash_read_cs0()
 *   memcpy from memory-mapped flash at (addr-0x40000000) ; returns 0x14
 */
undefined4 mmap_flash_read_cs0(param_1, param_2, param_3, param_4, param_5)
  undefined4 param_1; undefined4 param_2; undefined4 *param_3; uint param_4; int param_5;
{
  undefined1 uVar1;
  uint uVar2;
  undefined4 *puVar3;
  undefined4 uVar4;
  uint uVar5;
  int iVar6;
  
  puVar3 = (undefined4 *)(param_5 + -0x40000000);
  uVar2 = param_4 & 0xfffffffc;
  if (0 < (int)uVar2) {
    uVar5 = 0;
    if (-4 < (int)(uVar2 - 4)) {
      uVar5 = uVar2 - 1 >> 2;
    }
    do {
      uVar4 = *puVar3;
      puVar3 = puVar3 + 1;
      *param_3 = uVar4;
      param_3 = param_3 + 1;
      uVar5 = uVar5 - 1;
    } while (uVar5 != 0);
  }
  if ((param_4 & 3) != 0) {
    iVar6 = (param_4 & 3) - 1;
    do {
      uVar1 = *(undefined1 *)puVar3;
      puVar3 = (undefined4 *)((int)puVar3 + 1);
      *(undefined1 *)param_3 = uVar1;
      param_3 = (undefined4 *)((int)param_3 + 1);
      iVar6 = iVar6 + -1;
    } while (iVar6 != 0);
  }
  return 0x14;
}

/*
 * 0xe0000d2c  mmap_flash_read_cs1()
 *   memcpy from memory-mapped flash at (addr-0x3F000000) ; returns 0x14
 */
undefined4 mmap_flash_read_cs1(param_1, param_2, param_3, param_4, param_5)
  undefined4 param_1; undefined4 param_2; undefined4 *param_3; uint param_4; int param_5;
{
  undefined1 uVar1;
  uint uVar2;
  undefined4 *puVar3;
  undefined4 uVar4;
  uint uVar5;
  int iVar6;
  
  puVar3 = (undefined4 *)(param_5 + -0x3f000000);
  uVar2 = param_4 & 0xfffffffc;
  if (0 < (int)uVar2) {
    uVar5 = 0;
    if (-4 < (int)(uVar2 - 4)) {
      uVar5 = uVar2 - 1 >> 2;
    }
    do {
      uVar4 = *puVar3;
      puVar3 = puVar3 + 1;
      *param_3 = uVar4;
      param_3 = param_3 + 1;
      uVar5 = uVar5 - 1;
    } while (uVar5 != 0);
  }
  if ((param_4 & 3) != 0) {
    iVar6 = (param_4 & 3) - 1;
    do {
      uVar1 = *(undefined1 *)puVar3;
      puVar3 = (undefined4 *)((int)puVar3 + 1);
      *(undefined1 *)param_3 = uVar1;
      param_3 = (undefined4 *)((int)param_3 + 1);
      iVar6 = iVar6 + -1;
    } while (iVar6 != 0);
  }
  return 0x14;
}

/*
 * 0xe0000d98  ldr_read_record()
 *   Read LDR record via spi_flash_xfer then validate length (6..0x1000) and call read callback
 */
undefined4 ldr_read_record(param_1, param_2, param_3, param_4, param_5, param_6)
  int param_1; undefined4 param_2; code *param_3; uint param_4; undefined4 param_5; int param_6;
{
  undefined4 uVar1;
  uint uVar2;
  
  spi_flash_xfer(param_1,*(undefined4 *)(param_1 + 0x18),param_4,param_6,param_5,0);
  for (uVar2 = param_4 & 0xffffffc0; uVar2 < param_4 + param_6; uVar2 = uVar2 + 0x40) {
  }
  if (param_6 - 6U < 0xffb) {
    uVar1 = (*param_3)(param_1,*(undefined4 *)(param_1 + 0x18),param_4,param_6,0,0);
  }
  else {
    uVar1 = 1;
  }
  return uVar1;
}

