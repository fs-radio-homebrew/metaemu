# Build the clean-room boot ROM image (0x80000000, 64 KiB).
TC  ?= $(HOME)/metag-tc/mtc/bin/metag-unknown-linux-uclibc-
CFLAGS = -Os -ffreestanding -fno-builtin -nostdlib -fno-pic -Wall
rom.bin: rom.S rom_boot.S rom_crc16.S rom.c rom.ld
	$(TC)gcc $(CFLAGS) -c rom.S -o rom.o
	$(TC)gcc $(CFLAGS) -c rom_boot.S -o rom_boot.o
	$(TC)gcc $(CFLAGS) -c rom_crc16.S -o rom_crc16.o
	$(TC)gcc $(CFLAGS) -c rom.c -o romc.o
	$(TC)ld -T rom.ld rom.o rom_boot.o rom_crc16.o romc.o -o rom.elf
	$(TC)objcopy -O binary rom.elf rom.bin
	$(TC)objdump -d rom.elf > rom.dis
clean:
	rm -f *.o rom.elf rom.bin rom.dis
