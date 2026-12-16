# Makefile -- stage2 loader (FS2026-0500 bootloader, relocator + mode selector, 0xEC0 B @ 0xE0000000)
#
#   make            build build/stage2_loader.bin from asm/ + data/ and verify it is
#                   byte-identical to ../../dump/boot_0286/stage2_loader.bin
#   make clean
#
METAG_TC ?= $(HOME)/metag-tc/mtc/bin
CROSS    := $(METAG_TC)/metag-unknown-linux-uclibc-
AS       := $(CROSS)as
LD       := $(CROSS)ld
OBJCOPY  := $(CROSS)objcopy

ORIG     := ../../../dump/boot_0286/stage2_loader.bin
B        := build

# link order == address order (see stage2.ld)
UNITS := startup_vectors crt0 dispatch_stub clock_init memcpy dispatch

AOBJS := $(addprefix $(B)/,$(addsuffix .o,$(UNITS))) $(B)/data.o

.PHONY: all image check clean
all: image

image: $(B)/stage2_loader.bin check

$(B)/%.o: asm/%.S | $(B)
	$(AS) -o $@ $<

$(B)/data.o: data/data.S | $(B)
	$(AS) -o $@ $<

$(B)/stage2_loader.elf: $(AOBJS) stage2.ld
	cd $(B) && $(LD) -T ../stage2.ld -Map stage2_loader.map -o stage2_loader.elf $(notdir $(AOBJS))

$(B)/stage2_loader.bin: $(B)/stage2_loader.elf
	$(OBJCOPY) -O binary $< $@

check: $(B)/stage2_loader.bin
	@if cmp -s $< $(ORIG); then \
		echo ">> $< is byte-identical to $(ORIG) (md5 $$(md5sum < $< | cut -c1-32))"; \
	else \
		echo ">> WARNING: $< differs from $(ORIG) (md5 $$(md5sum < $< | cut -c1-32) vs $$(md5sum < $(ORIG) | cut -c1-32))"; \
	fi

$(B):
	mkdir -p $@

clean:
	rm -rf $(B)
