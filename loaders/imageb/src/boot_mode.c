/* boot_mode.c -- boot scratch register, AUX ADC, key-combination boot-mode detect
 * imageB (FS2026 bootloader init stage / LDR loader), code 0xe0001910..0xe0001a48
 *
 * Readable C reconstruction from the metag decompilation. It compiles with metag GCC 4.2.4
 * but is NOT byte-identical: the exact image is built from asm/boot_mode.S.
 */
#include "imageB.h"

/*
 * 0xe0001910  boot_scratch_write()
 *   Write 0x02000008 (boot mode / scratch)
 */
void boot_scratch_write(param_1)
  undefined4 param_1;
{
  REG_02000008 = param_1;
  return;
}

/*
 * 0xe0001924  boot_scratch_read()
 *   Read sign-extended 0x02000008
 */
int boot_scratch_read()
{
  return (int)(short)REG_02000008;
}

/*
 * 0xe0001938  aux_adc_read()
 *   Start AUX ADC channel n (0x02047048) and poll result 0x0204704C -> 10-bit value
 */
uint aux_adc_read(channel)
  int channel;
{
  uint ctrl;
  uint v;

  ctrl = (uint)channel << 3 | 0xc002;
  REG_02047048 = ctrl;
  REG_02047048 = ctrl | 0x40;
  REG_02047048 = ctrl;
  REG_0204704c = 0;
  REG_02047048 = ctrl;
  ctrl = ctrl | 1;                      /* start conversion */
  REG_02047048 = ctrl;
  REG_0204704c = 0;
  do {
    v = REG_0204704c;
  } while ((v & 1) == 0);               /* bit0 = result valid */
  return (v >> 1) & 0x3ff;              /* 10-bit sample */
}

/*
 * 0xe0001994  boot_key_mode_detect()
 *   Sample ADC ch1/ch2 (1000 ticks apart): ch1 450-488 & ch2 0xDB-0x101 -> 1 (DFU?); scratch bit6 clear, ch1 3-41 & ch2 0xDB-0x101 -> 3; else 0 [0286: ch1 threshold changed vs 0037]
 */
int boot_key_mode_detect()
{
  uint ch1;
  uint ch2;
  uint t0;

  REG_02047158 = REG_02047158 | 0x20;
  ch1 = aux_adc_read(1);
  t0 = REG_04800020;                    /* free-running timer */
  while (REG_04800020 - t0 <= 999) {
  }
  ch2 = aux_adc_read(2);
  if (ch1 - 450 <= 0x26 && ch2 - 0xdb <= 0x26) {
    return 1;                           /* ch1 450..488, ch2 219..257 */
  }
  if ((boot_scratch_read() & 0x40) == 0 &&
      ch1 - 3 <= 0x26 && ch2 - 0xdb <= 0x26) {
    return 3;                           /* ch1 3..41, ch2 219..257 */
  }
  return 0;
}
