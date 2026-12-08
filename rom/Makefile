# Build the clean-room boot ROM image (0x80000000, 64 KiB).
# Note: rom_crc16 is compiled from C in rom.c now - the current metag-gcc
# (IMG-1.4.0.700) generates a correct finite loop for it, so the rom_crc16.S
# workaround (old gcc: loop -> TXSTAT poll) is retired.
TC  ?= $(HOME)/metag-tc/mtc/bin/metag-unknown-linux-uclibc-
CFLAGS = -Os -ffreestanding -fno-builtin -nostdlib -fno-pic -Wall
LINUX_METAG ?= $(HOME)/vuplus-modules/kernel/stblinux-4.1-1.17/linux/arch/metag
rom.bin: rom.S rom_boot.S rom.c rom_api.c rom_tbictx.S rom.ld
	$(TC)gcc $(CFLAGS) -c rom.S -o rom.o
	$(TC)gcc $(CFLAGS) -c rom_boot.S -o rom_boot.o
	$(TC)gcc $(CFLAGS) -c rom.c -o romc.o
	$(TC)gcc $(CFLAGS) -c rom_api.c -o rom_api.o
	$(TC)gcc -D__ASSEMBLY__ -DCTX_NO_DSP -I$(LINUX_METAG)/include -c rom_tbictx.S -o rom_tbictx.o
	$(TC)ld -T rom.ld rom.o rom_boot.o romc.o rom_api.o rom_tbictx.o -o rom.elf
	$(TC)objcopy -O binary rom.elf rom.bin
	$(TC)objdump -d rom.elf > rom.dis
clean:
	rm -f *.o rom.elf rom.bin rom.dis
