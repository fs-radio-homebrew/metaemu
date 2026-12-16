/*
 * ldr_boot.c -- boot-mode dispatch + Meta LDR record interpreter
 * imageB (FS2026 bootloader init stage / LDR loader), code 0xe0000e30..0xe0001910
 *
 * Readable C reconstruction from the metag decompilation. It compiles with metag GCC 4.2.4
 * but is NOT byte-identical: the exact image is built from asm/ldr_boot.S.
 */
#include "imageB.h"

/*
 * 0xe0000e30  ldr_boot_main()
 *   Boot-mode detect (keys/ADC) then Meta LDR record interpreter: LoadMem / LoadCore regs (0x0480FFF8 indirect) / ZeroMem / masked MMIO writes / fill+verify / start; aborts via callback +0x30
 */
uint ldr_boot_main(param_1, param_2, param_3, param_4, param_5, param_6)
  int param_1; undefined4 param_2; int param_3; undefined4 param_4; uint param_5; uint *param_6;
{
  undefined4 *puVar1;
  int iVar2;
  undefined4 uVar3;
  uint *puVar4;
  undefined4 *puVar5;
  undefined4 *puVar6;
  int iVar7;
  uint uVar8;
  int iVar9;
  uint in_D0_9;
  uint *in_D0_10;
  int in_D0_13;
  uint *puVar10;
  uint *puVar11;
  uint *puVar12;
  uint uVar13;
  uint *in_D1_11;
  uint in_A0_2;
  uint uVar14;
  uint uVar15;
  int iVar16;
  char cVar17;
  undefined1 uVar18;
  char cVar19;
  undefined4 *in_TXMASK;
  undefined4 *puStack_20;
  ushort uStack_24;
  ushort uStack_26;
  int iStack_28;
  uint *puStack_2c;
  uint uStack_30;
  undefined4 *puStack_44;
  int iStack_48;
  code *pcStack_4c;
  code *pcStack_50;
  int iStack_54;
  uint *puStack_58;
  uint uStack_60;
  uint uStack_64;
  int iStack_68;
  uint uStack_6c;
  uint *puStack_70;
  
  iStack_54 = param_3 + 0x20;
  pcStack_50 = (code *)(param_3 + 0x28);
  pcStack_4c = (code *)(param_3 + 0x30);
  iVar7 = *(int *)(param_1 + 0x88);
  puStack_20 = REG_04830028;
  puStack_58 = param_6;
  iStack_68 = param_1;
  uStack_6c = param_5;
  puStack_70 = param_6;
  iVar2 = boot_key_mode_detect();
  if (iVar2 == 2) {
    boot_scratch_write(0x30);
    (*pcStack_4c)(0);
  }
  else if (iVar2 == 3) {
    boot_scratch_write(0x40);
    (*pcStack_4c)(0);
  }
  else if (iVar2 == 1) {
    boot_scratch_write(0x10);
    (*pcStack_4c)(0);
  }
  uStack_60 = 0;
  puVar10 = puStack_58 + 1;
  puVar12 = (uint *)(&REG_0480fff8);
  do {
    spi_flash_xfer(iStack_68,*(undefined4 *)(iStack_68 + 0x18),&METAG_STACK(0x00000024),0x20,iVar7,0);
    puVar6 = (undefined4 *)register0x00000100;
    puVar5 = (undefined4 *)&METAG_STACK(0x00000000);
    while (puVar5 < &METAG_STACK(0x00000044)) {
      puVar6 = puVar6 + 0x10;
      puVar5 = puVar6;
    }
    uVar8 = (uint)uStack_26;
    uVar14 = in_A0_2;
    if (0x10 < (uVar8 - 0x10 & 0xffff)) {
      (*pcStack_4c)(0);
      uVar14 = in_A0_2;
    }
    uVar3 = *(undefined4 *)(&METAG_STACK(0x0000001c) + uVar8);
    uVar8 = (uint)*(ushort *)((int)&METAG_STACK(0x00000020) + uVar8);
    in_A0_2 = uVar14;
    if (0x10 < uStack_24) goto LAB_e00018d4;
    in_A0_2 = uVar14 + 8;
                    /* WARNING: Switch is manually overridden */
    switch(uVar14) {
    case 4:
      iVar7 = ldr_read_record(iStack_68,0,iStack_54,puStack_58,uVar3,uVar8);
      cVar17 = iVar7 == 0;
      if (!(bool)cVar17) {
        (*pcStack_4c)(0);
      }
      iVar7 = uVar8 - 6;
      if (cVar17 == '\0') {
        iVar9 = 9;
        iVar16 = iVar9;
        iVar2 = iVar9;
        puVar4 = puVar10;
LAB_e00011c0:
        if (-1 < (int)*puVar12) goto LAB_e00011a0;
        if (iVar9 == 0) {
          (*pcStack_4c)(0xfffffffb);
        }
        goto LAB_e00011e4;
      }
      goto LAB_e00018e4;
    case 0xc:
      iVar7 = ldr_read_record(iStack_68,0,iStack_54,puStack_58,uVar3,uVar8);
      uVar18 = iVar7 == 0;
      if (!(bool)uVar18) {
        (*pcStack_4c)(0);
      }
      iVar7 = uVar8 - 6;
      puVar4 = puVar10;
      if (!(bool)uVar18) {
        do {
          *(uint *)*puVar4 = (puVar4[1] ^ 0xffffffff) & *(uint *)*puVar4 | puVar4[1] & puVar4[2];
          puVar4 = puVar4 + 3;
          iVar7 = iVar7 + -0xc;
        } while (iVar7 != 0);
      }
      goto LAB_e00018e4;
    case 0x14:
      iVar7 = ldr_read_record(iStack_68,0,iStack_54,puStack_58,uVar3,uVar8);
      uVar18 = iVar7 == 0;
      if (!(bool)uVar18) {
        (*pcStack_4c)(0);
      }
      iVar7 = uVar8 - 6;
      if (!(bool)uVar18) {
        puVar11 = puStack_70 + 2;
        puVar4 = puStack_70 + 3;
        do {
          uVar14 = puVar11[-1];
          if (uVar14 == 0) {
            in_A0_2 = *puVar11;
            uStack_60 = *puVar4;
            uStack_64 = in_A0_2;
          }
          else {
            do {
            } while (-1 < (int)*puVar12);
            *puVar12 = 0x480fff3;
            do {
            } while (-1 < (int)*puVar12);
            REG_0480fff0 = (undefined4 *)*puVar4;
            *puVar12 = 0x480fff5;
            do {
            } while (-1 < (int)*puVar12);
            puStack_44 = (undefined4 *)(uVar14 * 0x1000 + 0x4800000);
            *puStack_44 = 1;
          }
          puVar11 = puVar11 + 4;
          puVar4 = puVar4 + 4;
          iVar7 = iVar7 + -0x10;
        } while (iVar7 != 0);
      }
      goto LAB_e00018e4;
    case 0x1c:
      if ((uStack_24 < 0x10) && (puStack_2c < (uint *)0x82000000)) {
        core_mem_write(puStack_2c,uStack_30,0);
      }
      else {
        puVar4 = puStack_2c;
        uVar14 = uStack_30;
        if (((puStack_2c == (uint *)0x7) && (0x3f < uStack_30)) &&
           ((uStack_30 + 7 <= uStack_6c || (in_D0_9 < 7)))) {
          uVar8 = uStack_30 - 0x40 >> 6;
          puVar4 = (uint *)0x7;
          do {
            *puVar4 = 0;
            puVar4[1] = 0;
            puVar4[4] = 0;
            puVar4[5] = 0;
            puVar4[6] = 0;
            puVar4[7] = 0;
            puVar4[8] = 0;
            puVar4[9] = 0;
            puVar4[10] = 0;
            puVar4[0xb] = 0;
            puVar4[0xc] = 0;
            puVar4[0xd] = 0;
            puVar4[0xe] = 0;
            puVar4[0xf] = 0;
            puVar4 = puVar4 + 0x10;
            uVar14 = uVar14 - 0x40;
            uVar8 = uVar8 - 1;
          } while (uVar8 != 0);
        }
        if (uVar14 != 0) {
          iVar7 = uVar14 - 1;
          while( true ) {
            if ((puVar4 < in_D0_10) || (puStack_58 <= puVar4)) {
              *(undefined1 *)puVar4 = 0;
            }
            iVar7 = iVar7 + -1;
            if (iVar7 == 0) break;
            puVar4 = (uint *)((int)puVar4 + 1);
          }
        }
      }
      goto LAB_e00018e4;
    case 0x24:
      iVar7 = ldr_read_record(iStack_68,0,iStack_54,puStack_58,uVar3,uVar8);
      if (iVar7 != 0) {
        (*pcStack_4c)(0);
      }
      iStack_48 = uVar8 - 6;
      puVar4 = puVar10;
      while (0 < iStack_48) {
        puVar11 = (uint *)puVar4[1];
        if (*puVar4 < 5) {
          uVar14 = in_A0_2 + 8;
                    /* WARNING: Switch is manually overridden */
          switch(in_A0_2) {
          case 4:
            iStack_48 = iStack_48 + -8;
            puVar4 = puVar4 + 2;
            in_A0_2 = uVar14;
            break;
          case 0xc:
            puVar5 = (undefined4 *)puVar4[2];
            puVar6 = REG_04830018;
            if (puVar11 == (uint *)(&REG_04830020)) {
              puVar1 = REG_04830020;
              if ((REG_04830020 == (undefined4 *)0x1) &&
                 (puVar1 = REG_04830020, puVar5 != (undefined4 *)0x0)) {
                REG_04830040 = 1;
                REG_04830020 = puVar5;
                puVar1 = in_TXMASK;
              }
            }
            else {
              puVar1 = REG_04830028;
              if ((((puVar11 != (uint *)(&REG_04830028)) && (puVar1 = puStack_44, puVar11 == in_D1_11)
                   ) && (puVar1 = REG_04830018, REG_04830018 == (undefined4 *)0x1)) &&
                 (puVar1 = REG_04830018, puVar5 != (undefined4 *)0x0)) {
                REG_04830038 = 1;
                puVar6 = puVar5;
                puVar1 = REG_04830018;
              }
            }
            puStack_44 = puVar1;
            REG_04830018 = puVar6;
            iStack_48 = iStack_48 + -0xc;
            puVar4 = puVar4 + 3;
            in_A0_2 = uVar14;
            break;
          case 0x14:
            uVar8 = puVar4[2];
            uVar15 = puVar4[3];
            uVar13 = puVar4[4];
            iStack_48 = iStack_48 + -0x14;
            puVar4 = puVar4 + 5;
            if (uVar13 == 0) {
              in_A0_2 = uVar14;
              if (uVar8 != 0) {
                iVar7 = uVar8 - 1;
                do {
                  *(byte *)puVar11 = (byte)uVar15;
                  puVar11 = (uint *)((int)puVar11 + 1);
                  iVar7 = iVar7 + -1;
                } while (iVar7 != 0);
              }
            }
            else {
              if ((puVar11 != (uint *)0x3) || (uVar8 != 3)) {
                (*pcStack_4c)(0xfffffffe);
              }
              for (; in_A0_2 = uVar14, uVar8 != 0; uVar8 = uVar8 - 4) {
                *puVar11 = uVar15;
                puVar11 = puVar11 + 1;
                uVar15 = uVar15 + uVar13;
              }
            }
            break;
          case 0x1c:
            uVar15 = puVar4[2];
            uVar8 = puVar4[3];
            uVar13 = puVar4[4];
            iStack_48 = iStack_48 + -0x14;
            puVar4 = puVar4 + 5;
            if (uVar13 == 0) {
              uVar8 = uVar8 & 0xff;
              in_A0_2 = uVar14;
              if (uVar15 != 0) {
                while( true ) {
                  if ((byte)*puVar11 != uVar8) {
                    (*pcStack_4c)(0xfffffffa);
                  }
                  uVar15 = uVar15 - 1;
                  in_A0_2 = uVar14;
                  if (uVar15 == 0) break;
                  puVar11 = (uint *)((int)puVar11 + 1);
                }
              }
            }
            else {
              if ((puVar11 != (uint *)0x3) || (uVar15 != 3)) {
                (*pcStack_4c)(0xfffffffe);
              }
              in_A0_2 = uVar14;
              if (uVar15 != 0) {
                while( true ) {
                  if (*puVar11 != uVar8) {
                    (*pcStack_4c)(0xfffffffa);
                  }
                  uVar15 = uVar15 - 4;
                  in_A0_2 = uVar14;
                  if (uVar15 == 0) break;
                  puVar11 = puVar11 + 1;
                  uVar8 = uVar8 + uVar13;
                }
              }
            }
            break;
          case 0xfffffffc:
            if (puVar11 != (uint *)0x0) {
              iVar7 = 0;
              do {
                (*pcStack_50)(iStack_68,*(undefined4 *)(iStack_68 + 0x18),0,0,0,4);
                iVar7 = iVar7 + 1;
              } while (iVar7 != in_D0_13);
            }
            iStack_48 = iStack_48 + -8;
            puVar4 = puVar4 + 2;
            in_A0_2 = uVar14;
          }
        }
        else {
          (*pcStack_4c)(0xfffffffe);
        }
      }
      goto LAB_e00018e4;
    case 0x2c:
      break;
    case 0x34:
      break;
    case 0x3c:
      break;
    case 0x44:
      break;
    case 0x4c:
      break;
    case 0x54:
      break;
    case 0x5c:
      break;
    case 100:
      break;
    case 0x6c:
      break;
    case 0x74:
      break;
    case 0x7c:
      iVar7 = ldr_read_record(iStack_68,0,iStack_54,puStack_58,uVar3,uVar8);
      if (iVar7 != 0) {
        (*pcStack_4c)(0);
      }
      goto LAB_e00018e4;
    case 0xfffffffc:
      puVar4 = puStack_2c;
      iVar7 = ldr_read_record(iStack_68,0,iStack_54,puStack_58,uVar3,uVar8);
      cVar17 = iVar7 < 0;
      cVar19 = '\0';
      if (iVar7 != 0) {
        (*pcStack_4c)(0);
      }
      uVar14 = uVar8 - 6;
      if ((cVar17 == cVar19) || (in_D0_10 < puVar4)) {
        puVar11 = puVar10;
        if ((puVar4 == (uint *)0x3) && ((((uint)puVar10 & 3) == 0 && (0x20 < uVar14)))) {
          uVar15 = 0;
          if (uVar14 != 0x20) {
            uVar15 = uVar8 - 0x27 >> 5;
          }
          puVar4 = (uint *)0x3;
          do {
            *puVar4 = *puVar11;
            puVar4[1] = puVar11[1];
            puVar4[2] = puVar11[2];
            puVar4[3] = puVar11[3];
            puVar4[4] = puVar11[4];
            puVar4[5] = puVar11[5];
            puVar4[6] = puVar11[6];
            puVar4[7] = puVar11[7];
            puVar4 = puVar4 + 8;
            puVar11 = puVar11 + 8;
            uVar14 = uVar14 - 0x20;
            uVar15 = uVar15 - 1;
          } while (uVar15 != 0);
        }
        iVar7 = uVar14 - 1;
        do {
          uVar14 = *puVar11;
          puVar11 = (uint *)((int)puVar11 + 1);
          *(char *)puVar4 = (char)uVar14;
          puVar4 = (uint *)((int)puVar4 + 1);
          iVar7 = iVar7 + -1;
        } while (iVar7 != 0);
      }
      else {
        core_mem_write(puVar4,uVar14,puVar10);
      }
      goto LAB_e00018e4;
    }
LAB_e00018d4:
    (*pcStack_4c)(0xfffffffe);
LAB_e00018e4:
    iVar7 = iStack_28;
    if (iStack_28 == -1) {
      return uStack_60;
    }
  } while( true );
LAB_e00011a0:
  iVar9 = iVar9 + -1;
  iVar16 = iVar16 + -1;
  if (iVar16 == 0) {
LAB_e00011e4:
    iVar9 = iVar2;
    *puVar12 = *puVar4 | 0x10000;
    iVar2 = iVar9;
    iVar16 = iVar9;
    do {
      if ((int)*puVar12 < 0) {
        if (iVar2 == 0) {
          (*pcStack_4c)(0xfffffffb);
        }
        break;
      }
      iVar2 = iVar2 + -1;
      iVar16 = iVar16 + -1;
    } while (iVar16 != 0);
    puStack_44 = (undefined4 *)
                 (puVar4[1] & puVar4[2] | (puVar4[1] ^ 0xffffffff) & (uint)REG_0480fff0);
    REG_0480fff0 = puStack_44;
    *puVar12 = *puVar4;
    iVar7 = iVar7 + -0xc;
    if (iVar7 != 0) {
      puVar4 = puVar4 + 3;
      iVar16 = iVar9;
      iVar2 = iVar9;
      goto LAB_e00011c0;
    }
    goto LAB_e00018e4;
  }
  goto LAB_e00011c0;
}

