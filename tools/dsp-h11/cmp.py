import struct,math,sys
def w(p): d=open(p,'rb').read(); return list(struct.unpack('<%di'%(len(d)//4),d))
n=sys.argv[1]; gi,go=w(f'{n}.g.in'),w(f'{n}.g.out')
C=[-0.6,-0.535,-0.33,-0.185,-0.095,-0.041,-0.0142,-0.0037]
cs=[1/math.sqrt(1+c*c) for c in C]; ca=[c/math.sqrt(1+c*c) for c in C]
for sb in (1,2):
  for i in range(8):
    lo,hi=sb*18-1-i, sb*18+i
    a,b=gi[lo],gi[hi]
    print(f"sb{sb} i{i}: in {a/2**31:+.4f} {b/2**31:+.4f} | exp {(a*cs[i]-b*ca[i])/2**31:+.4f} {(b*cs[i]+a*ca[i])/2**31:+.4f} | got {go[lo]/2**31:+.4f} {go[hi]/2**31:+.4f}")
