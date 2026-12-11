# dequant (uscita b008e348) emulato vs minimp3 grbuf dopo L3_huffman: rapporto per grana
import struct,math,os
R=open('/tmp/ref/tdq.f32','rb').read(); ref=[struct.unpack_from('<576f',R,i*2304) for i in range(len(R)//2304)]
k=0
while os.path.exists(f'/tmp/kd/hf/h.{k}.out'):
    e=struct.unpack('<576i',open(f'/tmp/kd/hf/h.{k}.out','rb').read()); r=ref[k+4]
    m=max(abs(x) for x in r)
    rs=sorted(e[i]/r[i] for i in range(576) if m and abs(r[i])>m*0.05)
    if not rs: print(k,'ref zero, emu max',max(map(abs,e))); k+=1; continue
    med=rs[len(rs)//2]; good=sum(1 for x in rs if abs(x/med-1)<0.02)
    print(f'k{k} f{(k+4)//4} gr{(k+4)//2%2} ch{k%2} log2ratio={math.log2(abs(med)):.3f} ok={good}/{len(rs)} refmax={m:.3g}')
    k+=1
