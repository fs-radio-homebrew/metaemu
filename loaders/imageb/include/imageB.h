/* imageB.h -- declarations for the reconstructed imageB sources */
#ifndef IMAGEB_H
#define IMAGEB_H
#include "metag_compat.h"
#include "imageB_globals.h"

/* ---- functions defined in src/ (K&R declarations: arities vary per call site) ---- */
uint aux_adc_read();
int boot_key_mode_detect();
int boot_scratch_read();
void boot_scratch_write();
int core_mem_write();
void crt0_start();
void fatal_trap_abba();
uint ldr_boot_main();
undefined4 ldr_read_record();
void lock_and_jump();
undefined4 mmap_flash_read_cs0();
undefined4 mmap_flash_read_cs1();
void panic_blink_loop();
void reset_entry();
void reset_vector();
void rom8000_0014_thunk();
void rom8000_0014_thunk2();
void rom8000_0018_thunk();
void rom8000_0018_thunk2();
void rom8000_003c_thunk();
void rom8000_003c_thunk2();
void rom8000_1034_thunk();
void rom8000_1038_thunk();
void romC000_0014_thunk();
void romC000_0018_thunk();
void romC000_0034_thunk();
void romC000_0038_thunk();
void romC000_003c_thunk();
undefined4 spi_flash_xfer();
undefined4 *spim_port_setup();
void switch_trap_loop();
void thread_halt();
void vec_panic_loop_a();
void vec_panic_loop_b();
void vec_thread_halt_a();
void vec_thread_halt_b();
void vec_thread_halt_c();

/* ---- code labels not reconstructed as C functions (fragments, ROM veneers) ---- */

/* ---- data symbols (strings in rodata, named globals) ---- */

#endif
