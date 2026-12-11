s=open('minimp3.h').read()
s=s.replace("        L3_huffman(s->grbuf[ch], &s->bs, gr_info + ch, s->scf, layer3gr_limit);",
"""        { extern void qdump(const float*); static float ones[64]={0}; float tmp[576]; bs_t save=s->bs; int i; memset(tmp,0,sizeof tmp);
          for(i=0;i<64;i++) ones[i]=1.f; L3_huffman(tmp,&s->bs,gr_info+ch,ones,layer3gr_limit); s->bs=save; qdump(tmp);}
        L3_huffman(s->grbuf[ch], &s->bs, gr_info + ch, s->scf, layer3gr_limit);
        { extern void ddump(const float*); ddump(s->grbuf[ch]); }""")
s=s.replace("""        L3_midside_stereo(s->grbuf[0], 576);
    }
""","""        L3_midside_stereo(s->grbuf[0], 576);
    }
    { extern void sdump(int,const float*); sdump(0,s->grbuf[0]); sdump(0,s->grbuf[1]); }
""")
s=s.replace("""        L3_antialias(s->grbuf[ch], aa_bands);
        L3_imdct_gr(s->grbuf[ch], h->mdct_overlap[ch], gr_info->block_type, n_long_bands);""","""        L3_antialias(s->grbuf[ch], aa_bands);
        { extern void sdump(int,const float*); sdump(1,s->grbuf[ch]); }
        L3_imdct_gr(s->grbuf[ch], h->mdct_overlap[ch], gr_info->block_type, n_long_bands);
        { extern void sdump(int,const float*); sdump(2,s->grbuf[ch]); }""")
open('minimp3q.h','w').write(s)
