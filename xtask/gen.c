#include <stdio.h>
#include <string.h>
#define ATTRIBUTE_UNUSED __attribute__((unused))
#include "metag_gen.h"
static const char *enc[] = {"None","MovU2U","MovPort","Mmov","Mdrd","MovlTtrec","GetSet","GetSetExt","MgetMset","CondSet","Xfr","MovCt","Swap","Jump","Callr","Alu","Shift","MinMax","Bitop","Cmp","Branch","Kick","Switch","Cacher","Cachew","Icache","Lnkget","Fmov","Fmmov","FmovData","FmovI","Fpack","Fswap","Fcmp","Fminmax","Fconv","Fconvx","Fbarith","Fearith","Frec","Fsimd","FgetSetAcf","DgetSet","Dtemplate","Dalu"};
static const char *ty[] = {"Gp","Fpu","Dsp","DspFpu"};
int main(void){
  size_t n = sizeof(metag_optab)/sizeof(metag_optab[0]);
  printf("// @generated from binutils-2.30 include/opcode/metag.h - do not edit\n");
  printf("use super::{Enc, InsnType, Template};\n");
  printf("pub static OPTAB: [Template; %zu] = [\n", n);
  for (size_t i=0;i<n;i++){ const insn_template *t=&metag_optab[i];
    printf("  Template { name: \"%s\", core: 0x%x, opc: 0x%08x, mask: 0x%08x, ty: InsnType::%s, enc: Enc::%s, args: 0x%x, cond: %s },\n",
      t->name, t->core_flags, t->meta_opcode, t->meta_mask, ty[t->insn_type], enc[t->encoding], t->arg_type, t->is_cond?"true":"false");}
  printf("];\n"); return 0; }
