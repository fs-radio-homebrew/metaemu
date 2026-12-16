/*
 * spi_flash.c -- SPI master port setup + serial/Data-Flash read (MDC DMA)
 * imageB (FS2026 bootloader init stage / LDR loader), code 0xe00003e4..0xe0000cc0
 *
 * Readable C reconstruction from the metag decompilation. It compiles with metag GCC 4.2.4
 * but is NOT byte-identical: the exact image is built from asm/spi_flash.S.
 */
#include "imageB.h"

/*
 * 0xe00003e4  spim_port_setup()
 *   Pinmux+clock+SPI master regs for port 0 (0x02043500) or 1 (0x02043300); returns regbase
 */
undefined4 *spim_port_setup(port)
  int port;
{
  undefined4 *spim;     /* SPI master register block, returned in D0Re0 */

  if (port == 1) {
    REG_02047150 = REG_02047150 & 0xfffffbff | 0x400;
    REG_02047160 = REG_02047160 & 0xfffff3ff | 0xc00;
    REG_02000048 = REG_02000048 & 0xffffd0d0 | 0x2b2a;
    spim = (undefined4 *)(&REG_02043300);
  }
  else {
    REG_02047150 = REG_02047150 & 0xffffbfff | 0x4000;
    REG_02047160 = REG_02047160 | 0xc000;
    REG_02045000 = REG_02045000 & 0xffff0000 | 0x3344;
    REG_02000048 = REG_02000048 & 0xffffd0d0 | 0x2726;
    spim = (undefined4 *)(&REG_02043500);
  }
  spim[2] = 0;
  spim[0] = 0x307;
  spim[1] = 0;
  spim[4] = 1;
  spim[5] = 10;
  spim[6] = 7;
  spim[7] = 7;
  spim[0xb] = 0;
  spim[0x13] = 3;
  spim[0x14] = 7;
  spim[0x15] = 7;
  return spim;
}

/*
 * 0xe0000584  spi_flash_xfer()
 *   Serial/dataflash read: opcode by mode (0xFF/0x0B/0x52/0xE8 AT45 continuous read) + MDC DMA (0x02001000) RX
 *   decompiler: control flow reaches bad instruction data (see asm/spi_flash.S)
 */
undefined4 spi_flash_xfer(param_1, param_2, param_3, param_4, param_5, param_6)
  int param_1; undefined4 param_2; uint *param_3; undefined4 param_4; uint param_5; uint param_6;
{
  uint *puVar1;
  undefined4 uVar2;
  uint *puVar3;
  uint uVar4;
  byte bVar5;
  undefined1 *puVar6;
  uint uVar7;
  int in_D0_10;
  uint *puVar8;
  undefined1 uVar9;
  undefined1 *puVar10;
  uint uVar11;
  uint uVar12;
  int in_D1_7;
  undefined4 in_A0_2;
  undefined1 *puVar13;
  int iVar14;
  int iVar15;
  uint uStack_20;
  uint uStack_24;
  uint uStack_28;
  uint uStack_2c;
  
  puVar6 = (undefined1 *)(param_1 + 0x68);
  if (3 < *(int *)(param_1 + 0x60) - 1U) {
    return 0xc;
  }
  uVar9 = (undefined1)param_5;
                    /* WARNING: Switch is manually overridden */
  switch(in_A0_2) {
  case 4:
    *puVar6 = 0xff;
    *(undefined1 *)(param_1 + 0x69) = 0xff;
    *(char *)(param_1 + 0x6a) = (char)(undefined1 *)(param_1 + 0x69);
    *(undefined1 *)(param_1 + 0x6b) = uVar9;
    uVar12 = 6;
    break;
  case 0xc:
    *puVar6 = 0xb;
    *(undefined1 *)(param_1 + 0x69) = 0xb;
    *(char *)(param_1 + 0x6a) = (char)(undefined1 *)(param_1 + 0x69);
    *(undefined1 *)(param_1 + 0x6b) = uVar9;
    uVar12 = 5;
    break;
  case 0x14:
    *puVar6 = 0x52;
    *(undefined1 *)(param_1 + 0x69) = 0x52;
    bVar5 = (byte)(undefined1 *)(param_1 + 0x69);
    *(byte *)(param_1 + 0x6a) = bVar5;
    *(byte *)(param_1 + 0x6b) = bVar5 & 1;
    *(undefined1 *)(param_1 + 0x6c) = uVar9;
    uStack_2c = 0;
    goto LAB_e0000c20;
  case 0xfffffffc:
    *puVar6 = 0xe8;
    *(undefined1 *)(param_1 + 0x69) = 0xe8;
    *(char *)(param_1 + 0x6a) = (char)(undefined1 *)(param_1 + 0x69);
    *(undefined1 *)(param_1 + 0x6b) = uVar9;
    uVar12 = 8;
  }
  uVar11 = *(uint *)(param_1 + 200);
  uStack_28 = (uVar11 & 0x3000000) >> 0x18;
  uVar7 = (uVar11 & 0x100) >> 8;
  uStack_20 = 0;
  uStack_24 = 0;
  uStack_2c = param_6;
  puVar3 = (uint *)spim_port_setup(uStack_28,param_2,param_5 >> 0x10);
  uVar4 = *puVar3 | ((uVar11 & 0x10) >> 4) << 7;
  *puVar3 = uVar4;
  *puVar3 = *puVar3 | uVar4;
  if (in_D1_7 == 0) {
    REG_02047154 = REG_02047154 & 0xfffffffe | 1;
    REG_02047164 = REG_02047164 & 0xfffffffc | 3;
    if (uStack_28 == 1) {
      REG_02045008 = REG_02045008 | 0x2000000;
      REG_02051004 = 0x400040;
      puVar13 = (&REG_02051000);
      REG_02051000 = 0x400040;
    }
    else {
      REG_02045000 = REG_02045000 & 0xffffff0f;
      REG_02050004 = 0x20002;
      puVar13 = (&REG_02050000);
      REG_02050000 = 0x20002;
    }
  }
  else {
    puVar13 = (&REG_02050000);
  }
  if (uVar11 != 1) {
    *puVar3 = *puVar3 | 0x20000000;
    *puVar3 = *puVar3 | 0x7000000;
    *puVar3 = *puVar3 | 0x700000;
  }
  if (uVar11 != 0x1000) {
    *puVar3 = *puVar3 | 0x10000000;
    *puVar3 = *puVar3 | 0x70000;
  }
  puVar10 = (undefined1 *)(0xe006fff9 - uVar12 & 0xfffffff8);
  if ((puVar6 + 0x7fff0000 < (undefined1 *)0x4) || (puVar6 + 0x7e000000 < (undefined1 *)0x2)) {
    uVar4 = 0x100;
    if (uVar12 < 0x101) {
      uVar4 = uVar12;
    }
    REG_02001000 = puVar10;
    if (uVar4 != 0) {
      iVar15 = 0;
      iVar14 = uVar4 - 1;
      do {
        puVar10[iVar15] = puVar6[iVar15];
        iVar15 = iVar15 + 1;
        iVar14 = iVar14 + -1;
      } while (iVar14 != 0);
    }
  }
  else {
    REG_02001000 = puVar6;
    uVar4 = 0x100;
    if (uVar12 < 0x101) {
      uVar4 = uVar12;
    }
  }
  REG_0200100c = 0;
  REG_02001010 = 0;
  REG_02001004 = uVar4 | 0x30000000;
  REG_02001008 = 0x1010cd8;
  uVar12 = uVar7 & 0xfffffff8;
  if (param_3 + 0x1fffc000 < (uint *)0x4) {
LAB_e000086c:
    uVar11 = 0x100;
    if (uVar7 < 0x101) {
      uVar11 = uVar7;
    }
    puVar1 = (uint *)((uint)(puVar10 + (-7 - uVar11)) & 0xfffffff8);
    puVar6 = (undefined1 *)0x1;
  }
  else {
    puVar1 = puVar3;
    if ((uint *)0x1 < param_3 + 0x1f800000) {
      puVar6 = (undefined1 *)0x0;
      puVar1 = param_3;
    }
    if (param_3 == (uint *)0x82000000 || param_3 + 0x1f800000 == (uint *)0x1) goto LAB_e000086c;
  }
  if (uVar12 != 0) {
    REG_02001024 = uVar7 & 0xfff8 | 0x34000000;
    REG_02001028 = 0x1010cd8;
    REG_0200102c = 0;
    REG_02001030 = 0;
    REG_02001020 = puVar1;
  }
  puVar3[1] = uVar7 - 1 & 0xfff;
  if (in_D1_7 == 0) {
    if (uStack_28 == 1) {
      *(undefined4 *)(puVar13 + 4) = 0x400000;
    }
    else {
      *(undefined4 *)(puVar13 + 4) = 0x20000;
    }
  }
  puVar8 = puVar3 + 2;
  *puVar8 = *puVar8 | 1;
  REG_02001004 = REG_02001004 | 0x10000;
  if (REG_0200100c != 2) {
    do {
      if (uVar4 < uStack_24) break;
      uStack_24 = uStack_24 + 1;
    } while (REG_0200100c != in_D0_10);
  }
  uStack_24 = 0;
  REG_0200100c = 0;
  uVar4 = uVar7;
  if (uVar12 != 0) {
    REG_02001024 = REG_02001024 | 0x10000;
    if (REG_0200102c == 2) {
      do {
        uStack_24 = uStack_24 + 1;
        if (in_D0_10 != 2) break;
      } while (uStack_24 <= uVar12 * 1000);
    }
    REG_0200102c = 0;
    puVar1 = (uint *)((int)puVar1 + uVar12);
    uVar4 = uVar7 - uVar12;
  }
  uStack_24 = 0;
  if (uVar4 != 0) {
    uStack_20 = puVar3[9];
    iVar15 = uVar4 - 1;
    while (uStack_24 < 1000) {
      for (; (uStack_20 == 0 && (uStack_24 < 1000)); uStack_24 = uStack_24 + 1) {
        uStack_20 = puVar3[9];
      }
      *(char *)puVar1 = (char)puVar3[0x18];
      uStack_24 = uStack_24 + 1;
      iVar15 = iVar15 + -1;
      if (iVar15 == 0) break;
      puVar1 = (uint *)((int)puVar1 + 1);
    }
  }
  if (in_D1_7 == 0) {
    if (uStack_28 == 1) {
      *(undefined4 *)(puVar13 + 4) = 0x400040;
    }
    else {
      *(undefined4 *)(puVar13 + 4) = 0x20002;
    }
  }
  puVar3 = puVar3 + 10;
  uStack_24 = 0;
  if ((*puVar3 | 1) == 1) {
    do {
      uStack_24 = uStack_24 + 1;
      if ((*puVar3 | 1) != 1) break;
    } while (uStack_24 < 1000);
  }
  uStack_24 = 0;
  if (*puVar3 != 8) {
    do {
      uStack_24 = uStack_24 + 1;
      if (*puVar3 == 8) break;
    } while (uStack_24 < 1000);
  }
  if ((puVar6 != (undefined1 *)0x0) && (uVar7 != 0)) {
                    /* WARNING: Bad instruction - Truncating control flow here */
    halt_baddata();
  }
  *puVar8 = *puVar8 & 0xfffffffe;
  uStack_2c = uStack_2c & 0x83;
LAB_e0000c20:
  uVar2 = 0x14;
  if ((uStack_2c & 0x80) == 0) {
    uVar2 = 0;
  }
  return uVar2;
}

