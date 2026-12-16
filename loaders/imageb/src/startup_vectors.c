/*
 * startup_vectors.c -- reset vector + three boot callback tables (see asm/startup_vectors.S)
 * imageB (FS2026 bootloader init stage / LDR loader), code 0xe0000000..0xe00000d4
 *
 * Readable C reconstruction from the metag decompilation. It compiles with metag GCC 4.2.4
 * but is NOT byte-identical: the exact image is built from asm/startup_vectors.S.
 */
#include "imageB.h"

/*
 * 0xe0000000  reset_vector()
 *   Vector 0: B 0x8
 */
void reset_vector()
{
  crt0_start();
  return;
}

/*
 * 0xe0000008  reset_entry()
 *   Loads D1RtP=0xE0000000 then falls into vector table / crt0
 */
void reset_entry()
{
  crt0_start();
  return;
}

/*
 * 0xe000002c  tab0_rom_3c()
 *   ROM import: JUMP 0x8000003c
 */
void tab0_rom_3c()
{
  (*(code *)&(*(code *)0x8000003c))();
  return;
}

/*
 * 0xe0000034  tab0_record_cb()
 *   ROM import: JUMP 0x80000014
 */
void tab0_record_cb()
{
  (*(code *)&(*(code *)0x80000014))();
  return;
}

/*
 * 0xe000003c  tab0_delay()
 *   ROM import: JUMP 0x80000018
 */
void tab0_delay()
{
  (*(code *)&(*(code *)0x80000018))();
  return;
}

/*
 * 0xe000005c  tab1_read1()
 *   ROM import: JUMP 0x80001034
 */
void tab1_read1()
{
  (*(code *)&(*(code *)0x80001034))();
  return;
}

/*
 * 0xe0000064  tab1_read0()
 *   ROM import: JUMP 0x80001038
 */
void tab1_read0()
{
  (*(code *)&(*(code *)0x80001038))();
  return;
}

/*
 * 0xe000006c  tab1_rom_3c()
 *   ROM import: JUMP 0x8000003c
 */
void tab1_rom_3c()
{
  (*(code *)&(*(code *)0x8000003c))();
  return;
}

/*
 * 0xe0000074  tab1_record_cb()
 *   ROM import: JUMP 0x80000014
 */
void tab1_record_cb()
{
  (*(code *)&(*(code *)0x80000014))();
  return;
}

/*
 * 0xe000007c  tab1_delay()
 *   ROM import: JUMP 0x80000018
 */
void tab1_delay()
{
  (*(code *)&(*(code *)0x80000018))();
  return;
}

/*
 * 0xe0000084  tab1_abort()
 *   -> panic_blink_loop
 */
void tab1_abort()
{
  do {
                    /* WARNING: Do nothing block with infinite loop */
  } while( true );
}

/*
 * 0xe000008c  tab1_halt2()
 *   -> thread_halt
 */
void tab1_halt2()
{
                    /* WARNING: Bad instruction - Truncating control flow here */
  halt_baddata();
}

/*
 * 0xe0000094  tab2_halt()
 *   -> thread_halt
 */
void tab2_halt()
{
                    /* WARNING: Bad instruction - Truncating control flow here */
  halt_baddata();
}

/*
 * 0xe000009c  tab2_read1()
 *   ROM import: JUMP 0xC0000034
 */
void tab2_read1()
{
  (*(code *)&(*(code *)0xc0000034))();
  return;
}

/*
 * 0xe00000a4  tab2_read0()
 *   ROM import: JUMP 0xC0000038
 */
void tab2_read0()
{
  (*(code *)&(*(code *)0xc0000038))();
  return;
}

/*
 * 0xe00000ac  tab2_rom_3c()
 *   ROM import: JUMP 0xC000003c
 */
void tab2_rom_3c()
{
  (*(code *)&(*(code *)0xc000003c))();
  return;
}

/*
 * 0xe00000b4  tab2_record_cb()
 *   ROM import: JUMP 0xC0000014
 */
void tab2_record_cb()
{
  (*(code *)&(*(code *)0xc0000014))();
  return;
}

/*
 * 0xe00000bc  tab2_delay()
 *   ROM import: JUMP 0xC0000018
 */
void tab2_delay()
{
  (*(code *)&(*(code *)0xc0000018))();
  return;
}

/*
 * 0xe00000c4  tab2_abort()
 *   -> panic_blink_loop
 */
void tab2_abort()
{
  do {
                    /* WARNING: Do nothing block with infinite loop */
  } while( true );
}

/*
 * 0xe00000cc  tab2_halt2()
 *   -> thread_halt
 */
void tab2_halt2()
{
                    /* WARNING: Bad instruction - Truncating control flow here */
  halt_baddata();
}

