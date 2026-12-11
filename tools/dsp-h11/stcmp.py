# confronto stadio-per-stadio vs minimp3 (/tmp/ref/tst*.f32): fit scala per blocco + errore residuo
import struct,math,os,sys
def ref(n): R=open(f'/tmp/ref/tst{n}.f32','rb').read(); return [struct.unpack_from('<576f',R,i*2304) for i in range(len(R)//2304)]
def fit(e,r):
    num=sum(a*b for a,b in zip(e,r)); den=sum(b*b for b in r)
    if den==0: return None,math.sqrt(sum(a*a for a in e)/len(e))
    s=num/den
    if s==0: return None,1.0
    err=math.sqrt(sum((a-s*b)**2 for a,b in zip(e,r))/sum((s*b)**2 for b in r))
    return s,err
def rd(p): d=open(p,'rb').read(); return struct.unpack('<%di'%(len(d)//4),d)
