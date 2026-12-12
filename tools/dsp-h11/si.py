import sys,struct,glob,os
BR=[0,32,40,48,56,64,80,96,112,128,160,192,224,256,320,0];SR=[44100,48000,32000]
d=open(sys.argv[1],'rb').read()
i=0
if d[:3]==b'ID3':
    i=10+((d[6]&127)<<21|(d[7]&127)<<14|(d[8]&127)<<7|(d[9]&127))
class B:
    def __init__(s,b): s.b=b;s.p=0
    def g(s,n):
        v=0
        for _ in range(n): v=(v<<1)|((s.b[s.p>>3]>>(7-(s.p&7)))&1); s.p+=1
        return v
out=[]
while i+4<len(d) and len(out)<int(sys.argv[2]) if len(sys.argv)>2 else 80:
    h=d[i:i+4]
    if h[0]!=0xff or (h[1]&0xe0)!=0xe0: i+=1; continue
    br=BR[h[2]>>4]; sr=SR[(h[2]>>2)&3]; pad=(h[2]>>1)&1; mode=h[3]>>6
    size=144000*br//sr+pad; prot=not(h[1]&1)
    nch=1 if mode==3 else 2
    b=B(d[i+4+(2 if prot else 0):]); si={}
    si['mdb']=b.g(9); si['priv']=b.g(5 if nch==1 else 3)
    si['scfsi']=[[b.g(1) for _ in range(4)] for c in range(nch)]
    gr=[]
    for g in range(2):
        for c in range(nch):
            e=dict(p23=b.g(12),bv=b.g(9),gg=b.g(8),sfc=b.g(4),ws=b.g(1))
            if e['ws']:
                e['bt']=b.g(2);e['mx']=b.g(1);e['ts']=[b.g(5),b.g(5)];e['sbg']=[b.g(3) for _ in range(3)]
            else:
                e['ts']=[b.g(5),b.g(5),b.g(5)];e['r0']=b.g(4);e['r1']=b.g(3)
            e['pre']=b.g(1);e['sfs']=b.g(1);e['c1']=b.g(1); gr.append(e)
    si['gr']=gr; out.append((i,h.hex(),si)); i+=size
for n,(o,h,si) in enumerate(out[:int(sys.argv[2]) if len(sys.argv)>2 else 12]):
    print(n,hex(o),h,'mdb',si['mdb'],[(e['p23'],e['bv'],e['gg'],e['sfc'],e['ws']) for e in si['gr']])
