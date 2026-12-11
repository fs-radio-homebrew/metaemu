# PCM della sintesi b008842c (KDUMP D1Ar3:900, N>=6*grane) vs minimp3 /tmp/ref/tpcm.s16
import struct,math,os,sys
exec(open(os.path.join(os.path.dirname(__file__),'stcmp.py')).read())
R=open('/tmp/ref/tpcm.s16','rb').read(); R=struct.unpack('<%dh'%(len(R)//2),R)
pfx=sys.argv[1] if len(sys.argv)>1 else '/tmp/kd/sy/s'
g=0
while os.path.exists(f'{pfx}.{g*6+5}.out'):
    L=[];Rr=[]
    for slot in range(3):
        for ch in range(2):
            v=rd(f'{pfx}.{g*6+slot*2+ch}.out')
            (L if ch==0 else Rr).extend(v[2*n] for n in range(192))
    off=(g+2)*576
    rl=[R[2*(off+n)] for n in range(576)]; rr=[R[2*(off+n)+1] for n in range(576)]
    fl=fit(L,rl); fr=fit(Rr,rr)
    f=lambda s:(round(math.log2(abs(s)),2) if s else None)
    rms=lambda a:round(math.sqrt(sum(x*x for x in a)/len(a)))
    print(f'g{g} L scale {f(fl[0])} err {fl[1]:.3f} | R scale {f(fr[0])} err {fr[1]:.3f} | rms emu {rms(L)} ref {rms(rl)}')
    g+=1
