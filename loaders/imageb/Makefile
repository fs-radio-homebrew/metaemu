# Makefile -- imageB (FS2026-0500 bootloader, init stage / LDR boot loader, 8 KiB @ 0xE0000000)
#
#   make            build build/imageB_init.bin from asm/ + data/ and verify it is
#                   byte-identical to ../imageB_init.bin
#   make csrc       compile the readable C reconstruction (src/*.c) with metag GCC
#                   into build/c/libimageB_c.a (syntax/type check, not the image)
#   make clean
#
METAG_TC ?= $(HOME)/metag-tc/mtc/bin
CROSS    := $(METAG_TC)/metag-unknown-linux-uclibc-
AS       := $(CROSS)as
LD       := $(CROSS)ld
CC       := $(CROSS)gcc
AR       := $(CROSS)ar
OBJCOPY  := $(CROSS)objcopy

ORIG     := ../../../dump/boot_0286/imageB_init.bin
B        := build

# link order == address order (see imageB.ld)
UNITS := startup_vectors crt0 core_mem spi_flash flash_read ldr_boot boot_mode

AOBJS := $(addprefix $(B)/,$(addsuffix .o,$(UNITS))) $(B)/data.o
COBJS := $(addprefix $(B)/c/,$(addsuffix .o,$(UNITS)))
CFLAGS := -O2 -w -Iinclude -fno-builtin -ffreestanding

.PHONY: all image check csrc clean
all: image

image: $(B)/imageB_init.bin check

$(B)/%.o: asm/%.S | $(B)
	$(AS) -o $@ $<

$(B)/data.o: data/data.S | $(B)
	$(AS) -o $@ $<

$(B)/imageB_init.elf: $(AOBJS) imageB.ld
	$(LD) -T imageB.ld -Map $(B)/imageB_init.map -o $@ $(AOBJS)

$(B)/imageB_init.bin: $(B)/imageB_init.elf
	$(OBJCOPY) -O binary $< $@

check: $(B)/imageB_init.bin
	@cmp $< $(ORIG) && echo ">> $< is byte-identical to $(ORIG) (md5 $$(md5sum < $< | cut -c1-32))"

csrc: $(B)/c/libimageB_c.a
$(B)/c/%.o: src/%.c include/imageB.h include/metag_compat.h include/imageB_globals.h | $(B)/c
	$(CC) $(CFLAGS) -c -o $@ $<
$(B)/c/libimageB_c.a: $(COBJS)
	$(AR) rcs $@ $^
	@echo ">> compiled $(words $(COBJS)) C units"

$(B) $(B)/c:
	mkdir -p $@

clean:
	rm -rf $(B)
