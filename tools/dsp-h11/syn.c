#define MINIMP3_IMPLEMENTATION
#define MINIMP3_NO_SIMD
#define MINIMP3_FLOAT_OUTPUT
#include <stdio.h>
#include <string.h>
#include "minimp3.h"
int main(){ for(int k=0;k<33;k++){ static float qmf[15*2*32], g[2*576], lins[(18+15)*64]; float pcm[2*576*3]; memset(qmf,0,sizeof qmf);
 for(int gr=0;gr<3;gr++){ memset(g,0,sizeof g); if(gr==0&&k<32) g[k*18]=0.25f; mp3d_synth_granule(qmf,g,18,2,pcm+gr*1152,lins);}
 char n[64]; sprintf(n,"/tmp/ref/synimp.%d",k); FILE*f=fopen(n,"wb"); for(int i=0;i<576*3;i++){ float v=pcm[2*i]*32768.f; fwrite(&v,4,1,f);} fclose(f);} }
