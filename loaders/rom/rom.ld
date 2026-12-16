SECTIONS {
  . = 0x80000000;
  .text : { rom.o(.text) *(.text*) *(.rodata*) }
  /DISCARD/ : { *(.data*) *(.bss*) *(.comment) }
}
