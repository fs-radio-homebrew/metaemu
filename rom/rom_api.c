/* Clean-room ROM API (functions reached through the SRAM jump table at
 * 0x80010000, see rom_api_table in rom.c). Contracts identified from the
 * imageA veneers (src_imageA/asm/rom_veneers.S) and their callers.
 *
 * NOTE: metag-gcc 4.2.4 emits calls to __udivsi3/__umodsi3 for '/' and '%':
 * never use them here; use rom_udivmod(). Keep code simple (see the
 * miscompile notes in rom.c). */
typedef unsigned int u32;
typedef int s32;
typedef unsigned char u8;

/* 0x0a8 memset(dst, c, n) -> dst */
void *rom_memset(void *dst, int c, u32 n)
{
	u8 *d = (u8 *)dst;
	u32 i;
	for (i = 0; i < n; i++) d[i] = (u8)c;
	return dst;
}

/* 0x16c memcpy(dst, src, n) -> dst */
void *rom_memcpy(void *dst, const void *src, u32 n)
{
	u8 *d = (u8 *)dst;
	const u8 *s = (const u8 *)src;
	u32 i;
	for (i = 0; i < n; i++) d[i] = s[i];
	return dst;
}

/* 0x12c strlen(s) */
u32 rom_strlen(const char *s)
{
	u32 n = 0;
	while (s[n]) n++;
	return n;
}

/* 0x140 strncpy(dst, src, n) -> dst (C semantics: stops at NUL, pads with 0).
 * Caller (0037 kernel 0x8003EE9C): n = min(strlen(src), 0x80), then writes
 * dst[n] = 0 itself, so only the copy/return contract is relied upon. */
char *rom_strncpy(char *dst, const char *src, u32 n)
{
	u32 i = 0;
	for (; i < n && src[i]; i++) dst[i] = src[i];
	for (; i < n; i++) dst[i] = 0;
	return dst;
}

/* Unsigned division by restoring shift-subtract. *rem gets the remainder. */
static u32 rom_udivmod(u32 n, u32 d, u32 *rem)
{
	u32 q = 0, r = 0;
	int i;
	if (d == 0) { if (rem) *rem = n; return 0xFFFFFFFFu; }
	for (i = 31; i >= 0; i--) {
		r = (r << 1) | ((n >> i) & 1u);
		if (r >= d) { r -= d; q |= 1u << i; }
	}
	if (rem) *rem = r;
	return q;
}

/* 0x274 __udivsi3(n, d) */
u32 rom_udivsi3(u32 n, u32 d) { return rom_udivmod(n, d, 0); }
/* 0x27c __umodsi3(n, d) */
u32 rom_umodsi3(u32 n, u32 d) { u32 r; rom_udivmod(n, d, &r); return r; }
/* 0x270 __divsi3(n, d) */
s32 rom_divsi3(s32 n, s32 d)
{
	int neg = (n < 0) != (d < 0);
	u32 q = rom_udivmod(n < 0 ? (u32)-n : (u32)n, d < 0 ? (u32)-d : (u32)d, 0);
	return neg ? -(s32)q : (s32)q;
}
/* 0x278 __modsi3(n, d): sign follows the dividend */
s32 rom_modsi3(s32 n, s32 d)
{
	u32 r;
	rom_udivmod(n < 0 ? (u32)-n : (u32)n, d < 0 ? (u32)-d : (u32)d, &r);
	return n < 0 ? -(s32)r : (s32)r;
}

/* 0x184 vsnprintf(buf, size, fmt, ap).
 * META varargs: the stack grows up, so va_arg pre-decrements the pointer
 * (j_snprintf @0xe0001a60 passes &D0Ar4-slot and reads with [--ptr]).
 * Supports %% %c %s %d %i %u %x %X %p, '-', '0', width, 'l'. */
typedef struct { char *p; u32 left; u32 len; } out_t;

static void out_c(out_t *o, char c)
{
	if (o->left > 1) { *o->p++ = c; o->left--; }
	o->len++;
}

int rom_vsnprintf(char *buf, u32 size, const char *fmt, u32 *ap)
{
	out_t o;
	o.p = buf; o.left = size; o.len = 0;
	while (*fmt) {
		char c = *fmt++;
		int left = 0, zero = 0;
		u32 width = 0;
		if (c != '%') { out_c(&o, c); continue; }
		if (*fmt == '-') { left = 1; fmt++; }
		if (*fmt == '0') { zero = 1; fmt++; }
		while (*fmt >= '0' && *fmt <= '9') { width = width * 10u + (u32)(*fmt - '0'); fmt++; }
		while (*fmt == 'l' || *fmt == 'h') fmt++;
		c = *fmt++;
		if (c == 0) break;
		if (c == '%') { out_c(&o, '%'); continue; }
		{
			char tmp[12];
			const char *s = tmp;
			u32 n = 0, i, v;
			int neg = 0;
			if (c == 's') {
				s = (const char *)*--ap;
				if (!s) s = "(null)";
				while (s[n]) n++;
			} else if (c == 'c') {
				tmp[0] = (char)*--ap; n = 1;
			} else {
				u32 base = (c == 'x' || c == 'X' || c == 'p') ? 16u : 10u;
				const char *dig = (c == 'X') ? "0123456789ABCDEF" : "0123456789abcdef";
				v = *--ap;
				if ((c == 'd' || c == 'i') && (s32)v < 0) { neg = 1; v = (u32)-(s32)v; }
				do { u32 r; v = rom_udivmod(v, base, &r); tmp[11 - n] = dig[r]; n++; } while (v && n < 11);
				if (neg) { tmp[11 - n] = '-'; n++; }
				s = tmp + 12 - n;
			}
			if (!left) for (i = n; i < width; i++) out_c(&o, zero ? '0' : ' ');
			for (i = 0; i < n; i++) out_c(&o, s[i]);
			if (left) for (i = n; i < width; i++) out_c(&o, ' ');
		}
	}
	if (size) *o.p = 0;
	return (int)o.len;
}

/* 0x300 gpio_pin_mode(ctx, pin) / 0x314 gpio_pin_write(ctx, pin, val).
 * ctx is the board GPIO resource (board_get_resource(0x1e)). The real ROM
 * register sequence is not reconstructed yet: accept and ignore (TODO). */
int rom_gpio_pin_mode(void *ctx, u32 pin) { (void)ctx; (void)pin; return 0; }
int rom_gpio_pin_write(void *ctx, u32 pin, u32 val) { (void)ctx; (void)pin; (void)val; return 0; }

/* 0x178 snprintf(buf, size, fmt, ...) -> length (as vsnprintf).
 * Caller (0037 kernel 0x8003E4EC): n = snprintf(buf, size, fmt, ...), then
 * snprintf(buf + n, size - n, fmt2, ...). The metag gcc va_list is the
 * pre-decrementing argument pointer rom_vsnprintf expects (same as imageA's
 * j_snprintf wrapper). */
#include <stdarg.h>
int rom_snprintf(char *buf, u32 size, const char *fmt, ...)
{
	va_list ap;
	int r;
	va_start(ap, fmt);
	r = rom_vsnprintf(buf, size, fmt, (u32 *)ap);
	va_end(ap);
	return r;
}

/* 0x268 addr(obj) -> u32. HYPOTHESIS: virtual -> bus/physical address of a
 * buffer for a peripheral DMA. Caller (0037 core 0xB04CF6EC) passes a DDR
 * object (A1GbP+0x1FD740 = 0xB07B4DE8) and writes the result to the
 * unidentified block's register 0x02062088, followed by +0x8C = -1,
 * +0x90 = 0x337. metaemu DMA engines use virtual addresses, so identity is
 * consistent with the rest of the model. */
u32 rom_bus_addr(const void *p)
{
	return (u32)p;
}
