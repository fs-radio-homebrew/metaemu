/*
 *  metag_compat.h -- minimal type/macro layer so that the reconstructed C
 * (derived from metag decompilation) compiles with the metag GCC 4.2.4.
 *
 * The C sources in src/ are a READABLE RECONSTRUCTION. They compile, but the
 * byte-exact image is produced from asm/ (see README.md). Register pseudo
 * variables (in_D0_5, in_TXMASKI, unaff_retaddr ...) are values the decompiler could
 * not attribute to a parameter: they are the callee-saved registers or core
 * registers live at that point in the original code.
 */
#ifndef METAG_COMPAT_H
#define METAG_COMPAT_H

typedef unsigned char      undefined;
typedef unsigned char      undefined1;
typedef unsigned short     undefined2;
typedef unsigned int       undefined3;
typedef unsigned int       undefined4;
typedef unsigned long long undefined8;
typedef unsigned char      byte;
typedef unsigned char      uchar;
typedef unsigned short     ushort;
typedef unsigned int       uint;
typedef unsigned int       uint3;
typedef unsigned long long ulonglong;
typedef long long          longlong;
typedef unsigned char      BADSPACEBASE;
typedef int                code();          /* "pointer to code": called unprototyped */
#ifndef __cplusplus
typedef _Bool              bool;
#define true  1
#define false 0
#endif

typedef unsigned char      uint8_t;
typedef unsigned short     uint16_t;
typedef unsigned int       uint32_t;
typedef signed char        int8_t;
typedef short              int16_t;
typedef int                int32_t;

/* decompiler p-code helpers */
#define halt_baddata()          __builtin_trap()
#define CONCAT11(a,b)           ((unsigned short)(((unsigned)(a) << 8) | ((unsigned)(b) & 0xffu)))
#define CONCAT22(a,b)           ((unsigned)(((unsigned)(a) << 16) | ((unsigned)(b) & 0xffffu)))
#define CONCAT31(a,b)           ((unsigned)(((unsigned)(a) << 8) | ((unsigned)(b) & 0xffu)))
#define CONCAT13(a,b)           ((unsigned)(((unsigned)(a) << 24) | ((unsigned)(b) & 0xffffffu)))
#define CONCAT44(a,b)           ((((unsigned long long)(a)) << 32) | (unsigned)(b))
#define SUB41(x,n)              ((unsigned char)((unsigned)(x) >> ((n) * 8)))
#define SUB42(x,n)              ((unsigned short)((unsigned)(x) >> ((n) * 8)))
#define SUB84(x,n)              ((unsigned)((unsigned long long)(x) >> ((n) * 8)))
#define ZEXT14(x)               ((unsigned)(unsigned char)(x))
#define ZEXT24(x)               ((unsigned)(unsigned short)(x))
#define SEXT14(x)               ((int)(signed char)(x))
#define SEXT24(x)               ((int)(short)(x))
#define CARRY4(a,b)             ((unsigned)(a) + (unsigned)(b) < (unsigned)(a))
#define SCARRY4(a,b)            (((int)(a) + (int)(b) < (int)(a)) != ((int)(b) < 0))
#define SBORROW4(a,b)           (((int)(a) - (int)(b) > (int)(a)) != ((int)(b) < 0))
#define LZCOUNT(x)              __builtin_clz(x)
#define POPCOUNT(x)             __builtin_popcount(x)
#define builtin_strncpy(d,s,n)  __builtin_memcpy((d),(s),(n))
#define METAG_PIECE(var,off,size) (*(unsigned char *)((char *)&(var) + (off)))

/* absolute memory: image RAM (0xE00xxxxx) and MMIO (0x02/0x04xxxxxx) */
#define MEM8(a)   (*(volatile unsigned char  *)(a))
#define MEM16(a)  (*(volatile unsigned short *)(a))
#define MEM32(a)  (*(volatile unsigned int   *)(a))

/* stack pointer pseudo register used by context-switch code */
extern BADSPACEBASE * metag_stack_pointer;
#define register0x00000100  metag_stack_pointer

/* decompiler "stack0xNNNN": address-taken slot of the caller/callee stack frame.
 * Modelled as a byte in a pseudo frame so that & METAG_STACK(n) is a pointer. */
extern unsigned char  metag_frame[];
#define  METAG_STACK(off) ( metag_frame[(unsigned)(off) & 0xffffu])

#endif /* METAG_COMPAT_H */
