# confronta q Huffman emulati (KDUMP b008e348:D1Ar1, ingresso dequant) con minimp3 (/tmp/ref/tq.i32)
import struct,os
R=open('/tmp/ref/tq.i32','rb').read(); ref=[struct.unpack_from('<576i',R,i*2304) for i in range(len(R)//2304)]
k=0; off=4
while os.path.exists(f'/tmp/kd/hf/h.{k}.in'):
    e=struct.unpack('<576i',open(f'/tmp/kd/hf/h.{k}.in','rb').read()); r=ref[k+off]
    bad=[i for i in range(576) if e[i]!=r[i]]
    fr=(k+off)//4; print(f'k{k} frame{fr} gr{(k+off)//2%2} ch{(k+off)%2}', 'OK' if not bad else f'DIFF {len(bad)} first@{bad[0]} emu{e[bad[0]:bad[0]+6]} ref{r[bad[0]:bad[0]+6]}')
    k+=1
