/*
 * startup_vectors.c -- reset vector, exception vectors, on-chip ROM import thunks (0x8000xxxx / 0xC000xxxx)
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
 * 0xe000002c  rom8000_003c_thunk()
 *   ROM import: JUMP 0x8000003c
 */
void rom8000_003c_thunk()
{
  (*(code *)&(*(code *)0x8000003c))();
  return;
}

/*
 * 0xe0000034  rom8000_0014_thunk()
 *   ROM import: JUMP 0x80000014
 */
void rom8000_0014_thunk()
{
  (*(code *)&(*(code *)0x80000014))();
  return;
}

/*
 * 0xe000003c  rom8000_0018_thunk()
 *   ROM import: JUMP 0x80000018
 */
void rom8000_0018_thunk()
{
  (*(code *)&(*(code *)0x80000018))();
  return;
}

/*
 * 0xe000005c  rom8000_1034_thunk()
 *   ROM import: JUMP 0x80001034
 */
void rom8000_1034_thunk()
{
  (*(code *)&(*(code *)0x80001034))();
  return;
}

/*
 * 0xe0000064  rom8000_1038_thunk()
 *   ROM import: JUMP 0x80001038
 */
void rom8000_1038_thunk()
{
  (*(code *)&(*(code *)0x80001038))();
  return;
}

/*
 * 0xe000006c  rom8000_003c_thunk2()
 *   ROM import: JUMP 0x8000003c
 */
void rom8000_003c_thunk2()
{
  (*(code *)&(*(code *)0x8000003c))();
  return;
}

/*
 * 0xe0000074  rom8000_0014_thunk2()
 *   ROM import: JUMP 0x80000014
 */
void rom8000_0014_thunk2()
{
  (*(code *)&(*(code *)0x80000014))();
  return;
}

/*
 * 0xe000007c  rom8000_0018_thunk2()
 *   ROM import: JUMP 0x80000018
 */
void rom8000_0018_thunk2()
{
  (*(code *)&(*(code *)0x80000018))();
  return;
}

/*
 * 0xe0000084  vec_panic_loop_a()
 *   -> panic_blink_loop
 */
void vec_panic_loop_a()
{
  do {
                    /* WARNING: Do nothing block with infinite loop */
  } while( true );
}

/*
 * 0xe000008c  vec_thread_halt_a()
 *   -> thread_halt
 */
void vec_thread_halt_a()
{
                    /* WARNING: Bad instruction - Truncating control flow here */
  halt_baddata();
}

/*
 * 0xe0000094  vec_thread_halt_b()
 *   -> thread_halt
 */
void vec_thread_halt_b()
{
                    /* WARNING: Bad instruction - Truncating control flow here */
  halt_baddata();
}

/*
 * 0xe000009c  romC000_0034_thunk()
 *   ROM import: JUMP 0xC0000034
 */
void romC000_0034_thunk()
{
  (*(code *)&(*(code *)0xc0000034))();
  return;
}

/*
 * 0xe00000a4  romC000_0038_thunk()
 *   ROM import: JUMP 0xC0000038
 */
void romC000_0038_thunk()
{
  (*(code *)&(*(code *)0xc0000038))();
  return;
}

/*
 * 0xe00000ac  romC000_003c_thunk()
 *   ROM import: JUMP 0xC000003c
 */
void romC000_003c_thunk()
{
  (*(code *)&(*(code *)0xc000003c))();
  return;
}

/*
 * 0xe00000b4  romC000_0014_thunk()
 *   ROM import: JUMP 0xC0000014
 */
void romC000_0014_thunk()
{
  (*(code *)&(*(code *)0xc0000014))();
  return;
}

/*
 * 0xe00000bc  romC000_0018_thunk()
 *   ROM import: JUMP 0xC0000018
 */
void romC000_0018_thunk()
{
  (*(code *)&(*(code *)0xc0000018))();
  return;
}

/*
 * 0xe00000c4  vec_panic_loop_b()
 *   -> panic_blink_loop
 */
void vec_panic_loop_b()
{
  do {
                    /* WARNING: Do nothing block with infinite loop */
  } while( true );
}

/*
 * 0xe00000cc  vec_thread_halt_c()
 *   -> thread_halt
 */
void vec_thread_halt_c()
{
                    /* WARNING: Bad instruction - Truncating control flow here */
  halt_baddata();
}

