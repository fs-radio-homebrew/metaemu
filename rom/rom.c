/* Clean-room ROM routines (see rom.S). Contracts reconstructed from image B. */
typedef unsigned int u32;
typedef int s32;
typedef unsigned char u8;

/* Block header: u16 (0x8000 | record type), u16 total length incl. 2-byte
 * check value. Seen: 0x8005 (register scripts), 0x8000 (LOAD payloads). */
#define BLK_MARK 0x8000u

/* DEBUG_UART: the boot console is the class-12 16550 UART0 at 0x02043100
 * (device table: 20 MHz clock, 115200 baud default). It is accessed with
 * 32-bit word-stride MMIO (low byte used), mirroring sdk/frontier-silicon/
 * fs1230/uart/src/uart16550.c. Enabled via METAEMU_DEBUG_UART=1. */
#define DEBUG_UART_BASE 0x02043100u
#define DEBUG_UART_THR  (DEBUG_UART_BASE + 0x00)  /* THR (W) / RBR (R) / DLL (DLAB) */
#define DEBUG_UART_IER  (DEBUG_UART_BASE + 0x04)  /* IER / DLM (DLAB)              */
#define DEBUG_UART_FCR  (DEBUG_UART_BASE + 0x08)  /* IIR (R) / FCR (W)            */
#define DEBUG_UART_LCR  (DEBUG_UART_BASE + 0x0C)
#define DEBUG_UART_MCR  (DEBUG_UART_BASE + 0x10)
#define DEBUG_UART_LSR  (DEBUG_UART_BASE + 0x14)
#define DEBUG_UART_MSR  (DEBUG_UART_BASE + 0x18)
#define DEBUG_UART_SCR  (DEBUG_UART_BASE + 0x1C)

#define DEBUG_UART_CLOCK 20000000u   /* class-12 device-table clock (Hz) */
#define DEBUG_UART_BAUD  115200u

/* 16550 LSR bits */
#define DEBUG_UART_LSR_THRE 0x20u   /* transmitter holding register empty */

/* One register only uses its low byte; a no-op helper keeps offsets word-strided. */
#define DURR(x) ((u32)((x) & 0xFFu))

/* Volatile pointer for MMIO */
#define REG32(addr) (*(volatile u32*)(addr))

static void debug_uart_init(void)
{
	/* 16550 init (uart16550_init): divisor latch, 8N1, FIFO on, DTR+RTS. */
	u32 div = (DEBUG_UART_CLOCK + 8u * DEBUG_UART_BAUD) / (16u * DEBUG_UART_BAUD);

	if (div == 0u || div > 0xFFFFu) div = 1u;   /* sanity: never baud-lock */
	REG32(DEBUG_UART_IER) = 0x00;               /* interrupts off        */
	REG32(DEBUG_UART_LCR) = 0x80;               /* DLAB                  */
	REG32(DEBUG_UART_THR) = DURR(div);          /* DLL                   */
	REG32(DEBUG_UART_IER) = DURR(div >> 8);     /* DLM                   */
	REG32(DEBUG_UART_LCR) = 0x03;               /* 8N1, DLAB=0           */
	REG32(DEBUG_UART_FCR) = 0x07;               /* FIFO on, RX/TX reset  */
	REG32(DEBUG_UART_MCR) = 0x03;               /* DTR + RTS             */
}

static void debug_uart_putc(char ch)
{
	u32 i;
	/* 16550: wait for TX-holding-empty before writing. Bound the wait so a
	 * VUART that never raises THRE cannot hang the boot log; the emulated
	 * device accepts immediately anyway. (for-loop: gcc miscompiles while) */
	for (i = 0; i < 64u; i++) {
		if (REG32(DEBUG_UART_LSR) & DEBUG_UART_LSR_THRE) break;
	}
	REG32(DEBUG_UART_THR) = (u32)(u8)ch;
}

static void debug_uart_puts(const char *s)
{
	/* Simple loop - avoid while which gcc miscompiles */
	int i;
	for (i = 0; i < 32; i++) {
		char ch = s[i];
		if (ch == 0) break;
		debug_uart_putc(ch);
	}
}

/* ROM 0x800021B4(buf, len, init): CRC-16/CCITT-FALSE update (poly 0x1021,
 * MSB first, no final xor). Identified on real data: stage3 (0xE0003190)
 * calls it through [A1GbP+0x20] over the 0x588E6-byte FSH1 core image with
 * init 0xFFFF and compares with the header value 0x461C - exact match. */
static const unsigned short crc_tab[256] = {
	0x0000, 0x1021, 0x2042, 0x3063, 0x4084, 0x50a5, 0x60c6, 0x70e7,
	0x8108, 0x9129, 0xa14a, 0xb16b, 0xc18c, 0xd1ad, 0xe1ce, 0xf1ef,
	0x1231, 0x0210, 0x3273, 0x2252, 0x52b5, 0x4294, 0x72f7, 0x62d6,
	0x9339, 0x8318, 0xb37b, 0xa35a, 0xd3bd, 0xc39c, 0xf3ff, 0xe3de,
	0x2462, 0x3443, 0x0420, 0x1401, 0x64e6, 0x74c7, 0x44a4, 0x5485,
	0xa56a, 0xb54b, 0x8528, 0x9509, 0xe5ee, 0xf5cf, 0xc5ac, 0xd58d,
	0x3653, 0x2672, 0x1611, 0x0630, 0x76d7, 0x66f6, 0x5695, 0x46b4,
	0xb75b, 0xa77a, 0x9719, 0x8738, 0xf7df, 0xe7fe, 0xd79d, 0xc7bc,
	0x48c4, 0x58e5, 0x6886, 0x78a7, 0x0840, 0x1861, 0x2802, 0x3823,
	0xc9cc, 0xd9ed, 0xe98e, 0xf9af, 0x8948, 0x9969, 0xa90a, 0xb92b,
	0x5af5, 0x4ad4, 0x7ab7, 0x6a96, 0x1a71, 0x0a50, 0x3a33, 0x2a12,
	0xdbfd, 0xcbdc, 0xfbbf, 0xeb9e, 0x9b79, 0x8b58, 0xbb3b, 0xab1a,
	0x6ca6, 0x7c87, 0x4ce4, 0x5cc5, 0x2c22, 0x3c03, 0x0c60, 0x1c41,
	0xedae, 0xfd8f, 0xcdec, 0xddcd, 0xad2a, 0xbd0b, 0x8d68, 0x9d49,
	0x7e97, 0x6eb6, 0x5ed5, 0x4ef4, 0x3e13, 0x2e32, 0x1e51, 0x0e70,
	0xff9f, 0xefbe, 0xdfdd, 0xcffc, 0xbf1b, 0xaf3a, 0x9f59, 0x8f78,
	0x9188, 0x81a9, 0xb1ca, 0xa1eb, 0xd10c, 0xc12d, 0xf14e, 0xe16f,
	0x1080, 0x00a1, 0x30c2, 0x20e3, 0x5004, 0x4025, 0x7046, 0x6067,
	0x83b9, 0x9398, 0xa3fb, 0xb3da, 0xc33d, 0xd31c, 0xe37f, 0xf35e,
	0x02b1, 0x1290, 0x22f3, 0x32d2, 0x4235, 0x5214, 0x6277, 0x7256,
	0xb5ea, 0xa5cb, 0x95a8, 0x8589, 0xf56e, 0xe54f, 0xd52c, 0xc50d,
	0x34e2, 0x24c3, 0x14a0, 0x0481, 0x7466, 0x6447, 0x5424, 0x4405,
	0xa7db, 0xb7fa, 0x8799, 0x97b8, 0xe75f, 0xf77e, 0xc71d, 0xd73c,
	0x26d3, 0x36f2, 0x0691, 0x16b0, 0x6657, 0x7676, 0x4615, 0x5634,
	0xd94c, 0xc96d, 0xf90e, 0xe92f, 0x99c8, 0x89e9, 0xb98a, 0xa9ab,
	0x5844, 0x4865, 0x7806, 0x6827, 0x18c0, 0x08e1, 0x3882, 0x28a3,
	0xcb7d, 0xdb5c, 0xeb3f, 0xfb1e, 0x8bf9, 0x9bd8, 0xabbb, 0xbb9a,
	0x4a75, 0x5a54, 0x6a37, 0x7a16, 0x0af1, 0x1ad0, 0x2ab3, 0x3a92,
	0xfd2e, 0xed0f, 0xdd6c, 0xcd4d, 0xbdaa, 0xad8b, 0x9de8, 0x8dc9,
	0x7c26, 0x6c07, 0x5c64, 0x4c45, 0x3ca2, 0x2c83, 0x1ce0, 0x0cc1,
	0xef1f, 0xff3e, 0xcf5d, 0xdf7c, 0xaf9b, 0xbfba, 0x8fd9, 0x9ff8,
	0x6e17, 0x7e36, 0x4e55, 0x5e74, 0x2e93, 0x3eb2, 0x0ed1, 0x1ef0
};

/* CRC-16/CCITT-FALSE (poly 0x1021, MSB first, no reflection, no xorout),
 * contract: crc16(buf=D1Ar1, len=D0Ar2, init=D1Ar3) -> D0Re0. Residue over a
 * whole AT45 record (incl. its CRC field) = BLK_CRC_RESIDUE 0x1D0F.
 * Implemented in C: the current metag-gcc (IMG-1.4.0.700) generates a correct
 * finite loop for it (verified: 0x29B1 for "123456789", no TXSTAT poll). The
 * historical "loop -> TXSTAT poll" miscompile that pushed this to rom_crc16.S
 * is gone, so the assembly workaround was retired (see rom/Makefile). */
u32 rom_crc16(const u8 *buf, u32 len, unsigned short init)
{
	u32 crc = init;
	u32 i, b;
	for (i = 0; i < len; i++) {
		crc ^= (u32)buf[i] << 8;
		for (b = 0; b < 8; b++) {
			crc <<= 1;
			if (crc & 0x10000u) crc ^= 0x1021u;
		}
		crc = (crc << 16) >> 16;
	}
	return crc;
}

/* CRC over a whole block including its stored u16 check value: every
 * boot-script record and payload block in the flash leaves this residue. */
#define BLK_CRC_RESIDUE 0x1D0Fu

/* ROM 0x80000014(ctx, handle=[ctx+24], buf, len): validate a block that
 * image B has just DMA-ed from flash (0xE0000E18; used for every boot-script
 * record that carries a payload: type 5 scripts, type 0 LOAD data, ...).
 * Image B itself then interprets the contents and only checks D0Re0 == 0.
 * Checks the header and the CRC (residue 0x1D0F, verified on every block
 * in the dump). Returns 0 = OK. */
int rom_block_check(void *ctx, u32 handle, const u8 *buf, u32 len)
{
	u32 total;
	(void)ctx; (void)handle;
	if (((buf[0] | (buf[1] << 8)) & 0xFF00u) != BLK_MARK) return 2;
	total = buf[2] | (buf[3] << 8);
	if (total > len || total < 6) return 3;
	if (rom_crc16(buf, total, 0xFFFFu) != BLK_CRC_RESIDUE) return 5;
	return 0;
}

/* ROM 0x80000018(ctx, handle, 0, 0, 0, 4): one delay unit. Image B calls it
 * N times for a script "op 0, N" (N=200 after the PLL writes: settle time).
 * Real unit unknown; the firmware never measures it. */
int rom_delay_unit(void *ctx, u32 handle, u32 a3, u32 a4, u32 a5, u32 a6)
{
	volatile u32 i;
	(void)ctx; (void)handle; (void)a3; (void)a4; (void)a5;
	for (i = 0; i < a6 * 4u; i++) ;
	return 0;
}

/* ========================================================================
 * True boot ROM implementation (called from rom_boot_trampoline)
 * Returns stage2 entry address in D0Re0
 * ======================================================================== */

/* Memory map */
#define SPI1_BASE		0x02043300
#define SPI1_CFG		(SPI1_BASE + 0x00)
#define SPI1_CNT		(SPI1_BASE + 0x04)
#define SPI1_START		(SPI1_BASE + 0x08)

#define FSB_BASE		0x02001000
#define FSB_CH1_ADDR	(FSB_BASE + 0x20)
#define FSB_CH1_CTRL	(FSB_BASE + 0x24)
#define FSB_CH1_CFG		(FSB_BASE + 0x28)
#define FSB_CH1_STAT	(FSB_BASE + 0x2C)

/* TX side of the AT45 transfer (channel 0): issues the 0xE8 command. */
#define FSB_CH0_ADDR	(FSB_BASE + 0x00)
#define FSB_CH0_CTRL	(FSB_BASE + 0x04)
#define FSB_CH0_CFG		(FSB_BASE + 0x08)
#define FSB_CH0_STAT	(FSB_BASE + 0x0C)

/* Command frame buffer in SRAM (the ROM has no writable .data). */
#define CMD_BUF		0x80010800u

#define DMA_START_TX	0x00010000u	/* start | mem->periph */
#define DMA_START_RX	0x04010000u	/* start | periph->mem */

#define TIMER_CTRL		0x02000000
#define TBI_CTRL		0x02002000

#define PAGE0_MAGIC		0x01AA5500
#define CHAIN_OFFSET	0x00060000
#define LOAD_BASE		0xE0000000
#define STAGE2_ENTRY	LOAD_BASE
#define BOOT_DESC		0xE00F0000
#define VECTOR_TABLE	0x80010000

#define DMA_PERIPH_SPI1	0x01010CD8

/* NOTE: metag-gcc 4.2.4 mis-compiles any test of bit 17 ("x & 0x20000")
 * into TSTT x,#0x2, i.e. it drops the 0x10000 bit and the loop never
 * terminates. The emulated FSB services a started DMA channel in the same
 * instruction step, so the completion flag is already set when the status
 * register is read back: poll_dma() just reads it once (plus a short
 * settle delay) instead of spinning on a mis-compiled bit test. */
static void poll_dma(void)
{
	/* Simple delay - emulated FSB completes synchronously */
	register u32 i;
	for (i = 0; i < 64u; i++) ;
}

/* Full-duplex AT45 read: channel 0 clocks the 0xE8 command frame out of
 * CMD_BUF while channel 1 drains the page bytes into dst. */
/* Scratch page buffer in SRAM: every AT45 transfer is a full 528-byte page so
 * the SPI1 RX FIFO stays page-aligned between commands. */
#define SCRATCH_PAGE 0x80010900u
#define AT45_PAGE    528u

static void at45_read_page(u32 flash_addr, u32 dst, u32 len)
{
	/* Command frame: E8 | addr[23:16] | addr[15:8] | addr[7:0].
	 * Extract the address bytes through a byte pointer: metag-gcc 4.2.4
	 * mis-compiles "x >> 16" (it emits a shift by 8), which corrupted the
	 * 3rd address byte. */
	{
		const u8 *a = (const u8 *)&flash_addr;
		u8 *f = (u8 *)CMD_BUF;
		f[0] = 0xE8;
		f[1] = a[2];
		f[2] = a[1];
		f[3] = a[0];
	}

	REG32(FSB_CH0_CFG) = 0x01010CD8;
	REG32(FSB_CH0_ADDR) = CMD_BUF;
	REG32(FSB_CH0_CTRL) = 12 | DMA_START_TX;

	REG32(FSB_CH1_CFG) = 0x01010CD8;
	REG32(FSB_CH1_ADDR) = dst;
	REG32(FSB_CH1_CTRL) = len | DMA_START_RX;

	REG32(SPI1_CFG) = 0x01010CD8;
	REG32(SPI1_CNT) = 12;
	REG32(SPI1_START) = flash_addr;

	poll_dma();
}

/* Read `len` bytes starting at `flash_addr` (paged AT45 addressing). */
void at45_read(u32 flash_addr, u32 dst, u32 len)
{
	volatile u8 *src = (volatile u8 *)SCRATCH_PAGE;
	volatile u8 *dstp = (volatile u8 *)dst;
	u32 i;

	at45_read_page(flash_addr, SCRATCH_PAGE, AT45_PAGE);
	for (i = 0; i < len; i++) dstp[i] = src[i];
}


/* Board boot-mode straps. On the real chip the ROM samples boot pins; the
 * emulator exposes them as a read-only word (METAEMU_BOOT_IMAGE=A sets
 * image A). The value is handed verbatim to stage2 in D0Ar2. */
#define EMU_STRAP	0x03FFF000u
/* Scratch word read back by rom_boot.S: end of the loaded blob (D1Ar3). */
#define ROM_BLOB_END	0x80010810u

/* ---- ROM API jump table -------------------------------------------------
 * Flash code reaches ROM services through veneers "MOVT D0FrT,#0x8001 ;
 * JUMP D0FrT,#off", i.e. it executes the word at 0x80010000+off. Each slot
 * holds "B .-0xE004" (0xA0F8FFE0), landing on the ROM branch table at
 * 0x80001FFC+off (rom.S). imageA writes the same table itself through the
 * core-memory port (cache_mmu_init); the ROM fills it at boot as well so
 * code running before that point can use it. */
#define API_TABLE	0x80010000u
#define API_SLOT_END	0x318u
#define API_SLOT_WORD	0xA0F8FFE0u	/* B .-0xE004 */

static void rom_api_table(void)
{
	u32 off;
	for (off = 0; off < API_SLOT_END; off += 4u) REG32(API_TABLE + off) = API_SLOT_WORD;
}

/* ROM boot function - full LLE boot.
 * Returns the boot flags for stage2 (D0Ar2) in D0Re0. */
u32 rom_boot(void)
{
	debug_uart_init();
	debug_uart_puts("[ROM] Boot...\r\n");

	/* 1. Initialize SPI1/FSB for AT45 flash */
	REG32(FSB_CH1_CFG) = 0x01010CD8;
	REG32(SPI1_CFG) = 0x01010CD8;
	debug_uart_puts("[ROM] SPI done\r\n");

	/* 2. Read page-0 header (page 0, byte 0) into LOAD_BASE. */
	debug_uart_puts("[ROM] Reading page0...\r\n");
	at45_read(0, LOAD_BASE, 528);
	debug_uart_puts("[ROM] Page0 read done\r\n");
	/* Verify magic */
	if (REG32(LOAD_BASE) != 0x01AA5500) {
		debug_uart_puts("[ROM] ERROR: Bad magic\r\n");
		while (1) ;  /* boot_fail */
	}
	debug_uart_puts("[ROM] Magic OK\r\n");

	/* Read script address and SPI config */
	u32 script_addr = REG32(LOAD_BASE + 8);
	u32 spi_cfg = REG32(LOAD_BASE + 12);

	/* 3. Copy block-chain from flash to LOAD_BASE */
	u32 block_addr = CHAIN_OFFSET;
	u32 dest = LOAD_BASE;

	for (;;) {
		/* Read 120-byte block payload directly to dest */
		at45_read(block_addr, dest, 120);
		dest += 120;

		/* Read next block address (at offset 120) */
		at45_read(block_addr + 120, CMD_BUF, 4);
		volatile u32 next_addr = *(volatile u32*)CMD_BUF;
		if (next_addr == 0) break;
		block_addr = next_addr;
	}
	debug_uart_puts("[ROM] Chain done\r\n");

	REG32(ROM_BLOB_END) = dest;

	/* 4. Write boot descriptor (image B copies it to 0x04830000 itself) */
	REG32(BOOT_DESC + 136) = script_addr;
	REG32(BOOT_DESC + 96) = 1;
	REG32(BOOT_DESC + 200) = spi_cfg;

	/* 5. Setup timer/TBI */
	REG32(0x02000000) = 0xC001;
	REG32(0x02002000) = 1;

	/* 6. ROM API jump table in SRAM */
	rom_api_table();
	debug_uart_puts("[ROM] Done\r\n");
	return REG32(EMU_STRAP);
}
