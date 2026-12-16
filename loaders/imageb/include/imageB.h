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
void tab0_record_cb();
void tab1_record_cb();
void tab0_delay();
void tab1_delay();
void tab0_rom_3c();
void tab1_rom_3c();
void tab1_read1();
void tab1_read0();
void tab2_record_cb();
void tab2_delay();
void tab2_read1();
void tab2_read0();
void tab2_rom_3c();
undefined4 spi_flash_xfer();
undefined4 *spim_port_setup();
void switch_trap_loop();
void thread_halt();
void tab1_abort();
void tab2_abort();
void tab1_halt2();
void tab2_halt();
void tab2_halt2();

/* ---- code labels not reconstructed as C functions (fragments, ROM veneers) ---- */

/* ---- data symbols (strings in rodata, named globals) ---- */

#endif
