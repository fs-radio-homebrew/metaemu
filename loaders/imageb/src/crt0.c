/*
 * crt0.c -- PIC crt0: IRQ mask, stack, self-relocation, call ldr_boot_main; thread halt/trap stubs
 * imageB (FS2026 bootloader init stage / LDR loader), code 0xe00000d4..0xe0000280
 *
 * Readable C reconstruction from the metag decompilation. It compiles with metag GCC 4.2.4
 * but is NOT byte-identical: the exact image is built from asm/crt0.S.
 */
#include "imageB.h"

/*
 * 0xe00000d4  crt0_start()
 *   Mask IRQs; set bit2 @0x04830030; PIC base calc; stack setup; copy image to RAM; build arg block; call ldr_boot_main(0xE30); then TXMASK/TXPOLL wait
 */
void crt0_start()
{
                    /* WARNING: Bad instruction - Truncating control flow here */
  halt_baddata();
}

/*
 * 0xe0000238  thread_halt()
 *   XOR TXENABLE (stop this hardware thread) and loop
 */
void thread_halt()
{
                    /* WARNING: Bad instruction - Truncating control flow here */
  halt_baddata();
}

/*
 * 0xe0000240  lock_and_jump()
 *   LOCK0 then MOV PC D0Re0
 */
void lock_and_jump()
{
  code *in_D0Re0;
  
  (*in_D0Re0)();
  do {
                    /* WARNING: Do nothing block with infinite loop */
  } while( true );
}

/*
 * 0xe0000248  fatal_trap_abba()
 *   D1Ar1=0xABBAABBA magic; push args; SWITCH (debug trap) forever
 */
void fatal_trap_abba()
{
  do {
                    /* WARNING: Do nothing block with infinite loop */
  } while( true );
}

/*
 * 0xe000025c  switch_trap_loop()
 *   SWITCH #0xC30006 forever
 */
void switch_trap_loop()
{
  do {
                    /* WARNING: Do nothing block with infinite loop */
  } while( true );
}

/*
 * 0xe0000264  panic_blink_loop()
 *   Toggle 0x02000004 (GPIO/LED) 1/0 forever
 */
void panic_blink_loop()
{
  do {
                    /* WARNING: Do nothing block with infinite loop */
  } while( true );
}

