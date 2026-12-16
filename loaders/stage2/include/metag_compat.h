/* metag_compat.h — compatibility macros for the reconstructed C */

#ifndef METAG_COMPAT_H
#define METAG_COMPAT_H

/* Unsigned types */
typedef unsigned int    u32;
typedef unsigned short  u16;
typedef unsigned char   u8;

/* Force specific register allocation (metag) */
#define REG_D0(x) register u32 x __asm__("d0")
#define REG_D1(x) register u32 x __asm__("d1")
#define REG_A0(x) register u32 x __asm__("a0")
#define REG_A1(x) register u32 x __asm__("a1")

/* Volatile memory-mapped I/O access */
#define REG32(addr) (*(volatile u32*)(addr))
#define REG16(addr) (*(volatile u16*)(addr))
#define REG8(addr)  (*(volatile u8*)(addr))

/* Byte-swap helpers */
#define SWAP32(x) __builtin_bswap32(x)
#define SWAP16(x) __builtin_bswap16(x)

/* Unused parameter suppression */
#define UNUSED(x) (void)(x)

/* Section attributes */
#define SECTION(x) __attribute__((section(x)))
#define ALIGNED(x) __attribute__((aligned(x)))
#define NAKED     __attribute__((naked))
#define NORETURN  __attribute__((noreturn))

#endif /* METAG_COMPAT_H */
