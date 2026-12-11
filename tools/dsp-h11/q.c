#define MINIMP3_IMPLEMENTATION
#define MINIMP3_NO_SIMD
#include <stdio.h>
#include <stdlib.h>
#include <math.h>
#include <string.h>
#include "minimp3q.h"
FILE *fq,*fd,*fs[3]; void sdump(int k,const float*t){ char n[64]; if(!fs[k]){sprintf(n,"/tmp/ref/tst%d.f32",k); fs[k]=fopen(n,"wb");} fwrite(t,4,576,fs[k]);}
FILE *fq_dummy; void ddump(const float*t){ if(!fd)fd=fopen("/tmp/ref/tdq.f32","wb"); fwrite(t,4,576,fd);}
void qdump(const float*t){ for(int i=0;i<576;i++){ float a=fabsf(t[i]); int q=(int)lrintf(powf(a,0.75f)); if(t[i]<0)q=-q; fwrite(&q,4,1,fq);} }
int main(int c,char**v){ FILE*f=fopen(v[1],"rb"); fseek(f,0,2); long n=ftell(f); rewind(f); unsigned char*b=malloc(n); fread(b,1,n,f);
 fq=fopen(v[2],"wb"); FILE*fp=fopen(v[3],"wb"); mp3dec_t d; mp3dec_init(&d); mp3dec_frame_info_t fi; short pcm[MINIMP3_MAX_SAMPLES_PER_FRAME];
 long o=0; int fr=0; while(o<n && fr<400){ int s=mp3dec_decode_frame(&d,b+o,n-o,pcm,&fi); if(!fi.frame_bytes)break; fprintf(stderr,"%d off=%ld bytes=%d s=%d\n",fr,o+0,fi.frame_bytes,s); fwrite(pcm,2,s*fi.channels,fp); o+=fi.frame_bytes; fr++;} }
