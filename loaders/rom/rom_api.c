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

/* 0x268 u32 bus_addr(const void *p) -> u32. Callers: FSB RX drain
 * (0x800386AC via stub 0x80010268) with p = ctx+80 base + chan<<5,
 * result compared against the frame header word; FSB channel poll
 * (0x80038628) with p = base+0x20+(idx<<5), result merged into the
 * per-channel word at +28; 0xB04CF6EC with a DDR object pointer, result
 * written to MMIO 0x02062088; 0xB0376A14 stores the result into a table
 * slot. Identity (virt == bus in this model) is the only semantics
 * consistent with all boot callers — see the note in the body. */
u32 rom_bus_addr(const volatile u32 *p)
{
	/* REVERTED to identity: a windowed deref (FSB MMIO window only) broke
	 * FSB channel init at boot (ISR stats stayed zero, READs dropped
	 * 227 -> 136), and a full deref crashed the boot outright (~60M
	 * insns). The FSB poll at 0x80038628 merges the result into a status
	 * word and 0xB0376A14 stores it into a table slot — both need the
	 * address. The RX drain (0x800386AC) comparing the result against
	 * the frame header word remains unexplained under identity (maybe
	 * the header word *is* a bus address on HW); left as identity until
	 * the chctx ring fields (+80/+88/+92/+104) are dumped at runtime. */
	return (u32)p;
}

/* Slot 0x26C - HYPOTHESIS: data-cache maintenance on [p, p+len) around a DMA
 * transfer. Callers: SPIM driver after an RX transfer (0xB04CDDE0/0xB04CDE00,
 * args = request buffer/length), inter-thread RPC 0x80034228/0x8003414C
 * (message buffer, size). The emulator has no data cache: no-op. */
void rom_cache_range(const void *p, u32 len)
{
	(void)p; (void)len;
}

/* ---- libc / helper slots identified from 0037 core call sites ---- */

/* 0x0B0 strcmp. Caller 0xB050A564 compares a name against a global; 0 = match. */
int rom_strcmp(const char *a, const char *b)
{
	while (*a && *a == *b) { a++; b++; }
	return (int)(unsigned char)*a - (int)(unsigned char)*b;
}

/* 0x0AC strchr(s, c) -> first c in s (c == 0 finds the terminator) or NULL.
 * Caller 0xB04A3BB8 (0286): p = strchr(buf, '\n'); if (p) *p = 0; */
char *rom_strchr(const char *s, int c)
{
	for (;; s++) {
		if (*s == (char)c) return (char *)s;
		if (!*s) return 0;
	}
}

/* 0x150 strstr(haystack, needle) -> first occurrence of needle, or NULL
 * (an empty needle matches at haystack). Caller 0xB05708B8 (0286), reached
 * when an internet-radio stream starts: wrapper f(a, b) { return a && b ?
 * strstr(a, b) : 0; } called with ("/device", "http://") by the URL parser. */
char *rom_strstr(const char *h, const char *n)
{
	if (!*n) return (char *)h;
	for (; *h; h++) {
		const char *a = h, *b = n;
		while (*a && *a == *b) { a++; b++; }
		if (!*b) return (char *)h;
	}
	return 0;
}

/* 0x148 strrchr(s, c) -> last occurrence of c in s, or NULL (c == 0 finds
 * the terminator). Two callers pin the contract:
 *  - 0xB03CB048: p = strrchr(name, '.'); the result is passed straight to the
 *    0x120 compare against the extension table at A1GbP+0xB8E8 (".mp3" ->
 *    0x13, ".flac" -> 0x22, ...) — the pointer to the '.' is what gets
 *    matched, so the terminator is kept in the result;
 *  - 0xB0508A8C: p = strrchr(path, '/'); base = p + 1; strlen(base) gives the
 *    basename length. NULL means "no separator".
 * Unimplemented, the firmware spins in _rom_api_unimpl right after reading the
 * USB root directory, so the file type never resolves ("Please wait"). */
char *rom_strrchr(const char *s, int c)
{
	const char *hit = 0;
	for (;; s++) {
		if ((unsigned char)*s == (unsigned char)c) hit = s;
		if (!*s) break;
	}
	return (char *)hit;
}

/* 0x120 strcasecmp(a, b) -> 0 on match. Caller 0xB03CB064 compares
 * strrchr(name, '.') with the lowercase extension table; siblings 0x0B0
 * (strcmp) and 0x118 (memcmp) are already implemented and imported by the
 * same core, so this slot is the case-insensitive compare (a file named
 * "X.MP3" must still resolve). 0xB044B5AC chains three of these against
 * rodata strings (on/off-style enum by name). */
int rom_strcasecmp(const char *a, const char *b)
{
	for (;; a++, b++) {
		unsigned char ca = (unsigned char)*a, cb = (unsigned char)*b;
		if (ca >= 'A' && ca <= 'Z') ca += 'a' - 'A';
		if (cb >= 'A' && cb <= 'Z') cb += 'a' - 'A';
		if (ca != cb || !ca) return (int)ca - (int)cb;
	}
}

/* 0x0B8 strcpy(dst, src) -> dst. Caller 0xB04E096C (stack buffer, string). */
char *rom_strcpy(char *dst, const char *src)
{
	char *d = dst;
	while ((*d++ = *src++) != 0) ;
	return dst;
}

/* 0x118 memcmp(a, b, n). Caller 0xB0375F54: 6-byte MAC address vs zero. */
int rom_memcmp(const void *a, const void *b, u32 n)
{
	const unsigned char *p = a, *q = b;
	for (; n; n--, p++, q++)
		if (*p != *q) return (int)*p - (int)*q;
	return 0;
}

/* 0x13C strncmp(a, b, n). Caller 0xB04E0BF0 table lookup by name (n = 16). */
int rom_strncmp(const char *a, const char *b, u32 n)
{
	for (; n; n--, a++, b++) {
		if (*a != *b) return (int)(unsigned char)*a - (int)(unsigned char)*b;
		if (!*a) break;
	}
	return 0;
}

/* 0x180 sprintf(buf, fmt, ...). Caller 0xB050C4D0 with fmt "%hu". */
int rom_sprintf(char *buf, const char *fmt, ...)
{
	va_list ap;
	int r;
	va_start(ap, fmt);
	r = rom_vsnprintf(buf, 0x7fffffff, fmt, (u32 *)ap);
	va_end(ap);
	return r;
}

/* 0x198 p = get_be32(p, &out). HYPOTHESIS (byte order): caller 0xB04C4690
 * unpacks an 8-byte record into two words with chained calls (record
 * 00 00 00 00 00 00 00 01 -> 0, 1 reads naturally as big-endian). */
const unsigned char *rom_get_be32(const unsigned char *p, u32 *out)
{
	*out = (u32)p[0] << 24 | (u32)p[1] << 16 | (u32)p[2] << 8 | p[3];
	return p + 4;
}

/* 0x1A0 p = put_be32(p, v): writer counterpart of 0x198 (caller 0xB04C44A8). */
unsigned char *rom_put_be32(unsigned char *p, u32 v)
{
	p[0] = v >> 24; p[1] = v >> 16; p[2] = v >> 8; p[3] = v;
	return p + 4;
}

/* 0x2DC bit = bitmap_op(map, bit, op, val). HYPOTHESIS: op 1 = test bit
 * (callers 0xB04C88E8/0xB04C6BB8 count/check set bits), op 0 = write bit to
 * `val` (0xB04C6104/0xB04C6738). Used by the AT45 page store (528-byte pages).
 * Bit order within a byte assumed LSB-first. Returns the bit's (old) value. */
u32 rom_bitmap_op(unsigned char *map, u32 bit, u32 op, u32 val)
{
	unsigned char m = 1u << (bit & 7);
	u32 old = (map[bit >> 3] & m) != 0;
	if (op == 0) {
		if (val) map[bit >> 3] |= m; else map[bit >> 3] &= ~m;
	}
	return old;
}

/* 0x194 p = get_be16(p, &out16): 16-bit sibling of 0x198 (caller 0xB04C5DB0,
 * chained calls with u16 destinations 2 bytes apart). */
const unsigned char *rom_get_be16(const unsigned char *p, unsigned short *out)
{
	*out = (unsigned short)(p[0] << 8 | p[1]);
	return p + 2;
}

/* 0x19C p = put_be16(p, v): HYPOTHESIS by symmetry with 0x198/0x1A0. */
unsigned char *rom_put_be16(unsigned char *p, u32 v)
{
	p[0] = v >> 8; p[1] = v;
	return p + 2;
}

/* Little-endian counterparts of the 0x194..0x1A0 block, completing the
 * symmetric octet get16/get32/put16/put32 in both byte orders.
 * 0x1A4 get_le16 is PROVEN by its only caller, the UTF-16 text conversion
 * at 0xB056EC58 case 1: bytes FF FE (LE BOM) are walked with this slot in
 * exactly the loop 0xB056EC18 uses for bytes FE FF (BE BOM) with 0x194
 * get_be16 — each call reads one code unit through (p, &tmp) and the caller
 * stores tmp back as a native u16, so the LE branch needs the LE getter.
 * Without it the firmware parks in _rom_api_unimpl on the first ID3 text
 * frame of a USB track (0xB056ED04) and playback never starts. 0x1A8 has
 * no caller in the 0037 core; 0x1AC/0x1B0 are the put siblings (callers
 * 0xB056626C and 0xB05662D0 pass (dst, value) and chain the returned ptr). */
const unsigned char *rom_get_le16(const unsigned char *p, unsigned short *out)
{
	*out = (unsigned short)(p[0] | (unsigned short)p[1] << 8);
	return p + 2;
}

const unsigned char *rom_get_le32(const unsigned char *p, u32 *out)
{
	*out = (u32)p[0] | (u32)p[1] << 8 | (u32)p[2] << 16 | (u32)p[3] << 24;
	return p + 4;
}

unsigned char *rom_put_le16(unsigned char *p, u32 v)
{
	p[0] = v; p[1] = v >> 8;
	return p + 2;
}

unsigned char *rom_put_le32(unsigned char *p, u32 v)
{
	p[0] = v; p[1] = v >> 8; p[2] = v >> 16; p[3] = v >> 24;
	return p + 4;
}

/* 0x134 strncasecmp(a, b, n) -> 0 when the first n chars match ignoring
 * case. Was implemented as a bounded copy ("strlcpy" hypothesis), which
 * broke both observed callers (METAEMU_ROM_STRTRACE=@134):
 *  - 0xB0571680 (ICY metadata parser, internet radio): slides over the
 *    metadata buffer calling f(buf+i, "StreamTitle=", 12) until 0; the copy
 *    wrote the key over the buffer -> display "SSSS...StreamTitle/Url";
 *  - 0xB04C6A40: station-list sort comparator f(nameA, nameB, 0x31) on
 *    "AbsRock"/"ABNRADIO"... (case-insensitive order); the copy overwrote
 *    the names while sorting. */
int rom_strncasecmp(const char *a, const char *b, u32 n)
{
	for (; n; n--, a++, b++) {
		unsigned char ca = (unsigned char)*a, cb = (unsigned char)*b;
		if (ca >= 'A' && ca <= 'Z') ca += 'a' - 'A';
		if (cb >= 'A' && cb <= 'Z') cb += 'a' - 'A';
		if (ca != cb || !ca) return (int)ca - (int)cb;
	}
	return 0;
}

/* Slot 0x160 - asynchronous sample-rate converter, process step.
 * Sole caller: 0286 FUN_b0102bc8 @0xB0102E80 (0037 @0xB00A116C via veneer
 * 0xB00CADC8), the FSB_TYPE_DATA_PCM (0x14) handler of the audio resampler
 * stage. Per chunk: ctx = stage+0x1C (SRC state set up by slot 0x15C with
 * four DSPRAM buffers 0x82005D88.., 0x100, {16 bit, 2 ch, 48000 Hz, coef
 * table 0xB06746B8}); src = PCM payload of the incoming message (msg+0x14),
 * n = stereo frames (len/8, cap 0x100, even); dst = payload of a freshly
 * allocated output 0x14 message; *out = frames produced. The caller always
 * advances src by n*8 (all input consumed), dst by *out*8, ignores the
 * return value, then forwards the output message to the next stage
 * (stage[0] callback). The rate ratio is programmed by FUN_b01029fc /
 * FUN_b0102934 (in rate from the message, out 24000/48000, drift trim).
 * Real ROM code was never dumped: this is a 1:1 pass-through, exact only
 * when input and output rates match. */
u32 rom_src_process(void *ctx, const u32 *src, u32 n, u32 *dst, u32 *out, u32 max)
{
	u32 i, k = n < max ? n : max;
	(void)ctx;
	for (i = 0; i < 2 * k; i++) dst[i] = src[i];
	if (out) *out = k;
	return 0;
}

/* 0x0BC isalnum(c) -> nonzero for [0-9A-Za-z], else 0.
 * Used by the media-URL parser at 0xB03EEFC0, which walks a text object one
 * character at a time and, for each char, either accepts it through this slot
 * (ret != 0 -> next char), accepts one of the RFC 3986 extra characters
 * '.', '+', '-' or '%', or bails out (0xB03EF438); ':' ends the scheme.
 * The object it parses is the resolved media URL of the selected row
 * ("usb://0/track02.mp3", length 41 in the object header at 0xB0987FE0), so
 * the predicate has to accept letters: without this slot the firmware parks in
 * _rom_api_unimpl the moment the user opens a track. */
int rom_isalnum(int c)
{
	unsigned int u = (unsigned char)c;
	if (u >= '0' && u <= '9') return 1;
	if (u >= 'A' && u <= 'Z') return 1;
	if (u >= 'a' && u <= 'z') return 1;
	return 0;
}

/* 0x0C0 isalpha(c) -> nonzero for [A-Za-z], else 0.
 * Identified from the format-spec parser at 0xB04905E0 (0286): the first
 * character of an identifier is accepted when this slot returns nonzero
 * (0xB049074C: CMP ret,#0; BNE into the continuation loop), or when it is
 * '_' or ':' (compared inline by the caller); continuation characters go
 * through isalnum (0x0BC) or '.', '-', '_', ':'. Callers test ==0/!=0 only,
 * so returning 1/0 matches rom_isalnum. */
int rom_isalpha(int c)
{
	unsigned int u = (unsigned char)c;
	if (u >= 'A' && u <= 'Z') return 1;
	if (u >= 'a' && u <= 'z') return 1;
	return 0;
}

/* 0x0D8 isxdigit(c) -> nonzero for [0-9A-Fa-f], else 0.
 * Identified from the same parser at 0xB04905E0: after a "#x" prefix
 * (chars '#'=0x23 then 'x'=0x78, compared inline) it accumulates
 * val = val*16 + hexval(c) in a loop that exits when this slot returns 0
 * (0xB0490670: CMP ret,#0; BEQ done), with the digit conversion in a
 * separate helper. The decimal twin loop tests '0'..'9' inline. */
int rom_isxdigit(int c)
{
	unsigned int u = (unsigned char)c;
	if (u >= '0' && u <= '9') return 1;
	if (u >= 'A' && u <= 'F') return 1;
	if (u >= 'a' && u <= 'f') return 1;
	return 0;
}

/* 0x0E0 tolower(c) -> 'A'..'Z' mapped to 'a'..'z', else unchanged.
 * Identified from text_tolower_inplace (0286 fileoff 0x056314 =
 * FUN_b0455544), which runs this slot over every character of a text
 * object in place, and from FUN_b0455640, the case-insensitive text
 * equality that applies it to both sides. Direction proof: callers then
 * strcmp (case-sensitive) the result against lowercase literals -
 * "chunked" (Transfer-Encoding, 0xB0711E90) and "file" (URL scheme,
 * 0xB0712A44) - which only tolower can match from mixed-case input.
 * Callers mask the argument/result with 0xFF; we mask on entry too. */
int rom_tolower(int c)
{
	unsigned int u = (unsigned char)c;
	if (u >= 'A' && u <= 'Z') return (int)(u + ('a' - 'A'));
	return (int)u;
}

/* 0x124 strcat(dst, src) -> dst. Identified from its call sites: the
 * destination is first emptied (*dst = 0) or filled with strcpy (slot
 * 0x0B8), then this slot appends one or more global strings in sequence
 * (e.g. 0xB04E9C8C strcpy then 0xB04E9CA0 append; 0xB04F39F0/3A30/3A3C/
 * 3A50 appends four fragments into the same buffer). Two arguments and
 * no length anywhere: unbounded append, i.e. strcat. The return value
 * (dst) is ignored by the observed callers. */
char *rom_strcat(char *dst, const char *src)
{
	char *d = dst;
	while (*d) d++;
	while ((*d++ = *src++) != '\0')
		;
	return dst;
}

/* 0x138 strncat(dst, src, n) -> dst. Caller 0xB044C580 (0286, after the
 * network wizard joins an AP): builds a string into a 0x84-byte buffer
 * from a NULL-terminated table of fragments, passing n = space left and
 * subtracting strlen (slot 0x12c) of each fragment after the call, i.e.
 * C strncat: append at most n chars, always NUL-terminate. Unimplemented,
 * the slot trap spun T2 at 100%. */
char *rom_strncat(char *dst, const char *src, unsigned n)
{
	char *d = dst;
	while (*d) d++;
	while (n && *src) { *d++ = *src++; n--; }
	*d = 0;
	return dst;
}

/* 0x1BC date -> day number, and 0x1C0 day number -> date (0286 callers):
 *  - 0xB041763C: base = f(1, 1, 1970); day = base + unix_time / 86400
 *    (Unix seconds -> day number + minutes/seconds of day);
 *  - 0xB043B1F0 / 0xB044A... : g(day, &year, &month, &day_of_month) returns
 *    0 on success, otherwise the callers fall back to 1.1.2016; one caller
 *    prints the result as "%02d.%02d.%04d" (dd.mm.yyyy).
 * The day number is the Modified Julian Date (days since 17.11.1858), the
 * date format DAB broadcasts; only f/g consistency is relied upon by the
 * observed callers. Unimplemented, T2 spun in _rom_api_unimpl at the source
 * switch (USB/Internet radio): the audio output never started (silence) and
 * the CPU sat at ~75% on T2. Proleptic Gregorian, Fliegel-Van Flandern. */
s32 rom_date_to_mjd(u32 d, u32 m, u32 y)
{
	s32 a = rom_divsi3(14 - (s32)m, 12);
	s32 yy = (s32)y + 4800 - a;
	s32 mm = (s32)m + 12 * a - 3;
	s32 jdn = (s32)d + rom_divsi3(153 * mm + 2, 5) + 365 * yy + rom_divsi3(yy, 4) - rom_divsi3(yy, 100) + rom_divsi3(yy, 400) - 32045;
	return jdn - 2400001;
}

int rom_mjd_to_date(s32 mjd, u32 *y, u32 *m, u32 *d)
{
	s32 a, b, c, dd, e, mm;
	if (mjd < 0 || mjd > 2000000) return 1;
	a = mjd + 2400001 + 32044;
	b = rom_divsi3(4 * a + 3, 146097);
	c = a - rom_divsi3(146097 * b, 4);
	dd = rom_divsi3(4 * c + 3, 1461);
	e = c - rom_divsi3(1461 * dd, 4);
	mm = rom_divsi3(5 * e + 2, 153);
	if (d) *d = (u32)(e - rom_divsi3(153 * mm + 2, 5) + 1);
	if (m) *m = (u32)(mm + 3 - 12 * rom_divsi3(mm, 10));
	if (y) *y = (u32)(100 * b + dd - 4800 + rom_divsi3(mm, 10));
	return 0;
}
