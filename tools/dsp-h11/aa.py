import struct,sys,math
def w(p): d=open(p,'rb').read(); return list(struct.unpack('<%di'%(len(d)//4),d))
n=sys.argv[1]
gi,go=w(f'/tmp/kd/{n}.g.in'),w(f'/tmp/kd/{n}.g.out')
C=[-0.6,-0.535,-0.33,-0.185,-0.095,-0.041,-0.0142,-0.0037]
cs=[1/math.sqrt(1+c*c) for c in C]; ca=[c/math.sqrt(1+c*c) for c in C]
exp=gi[:]
for sb in range(1,32):
    for i in range(8):
        a=gi[sb*18-1-i]; b=gi[sb*18+i]
        exp[sb*18-1-i]=a*cs[i]-b*ca[i]; exp[sb*18+i]=b*cs[i]+a*ca[i]
idx=[sb*18+k for sb in range(1,32) for k in range(-8,8)]
err=[abs(go[i]-exp[i]) for i in idx]; mag=[abs(exp[i]) for i in idx]
good=sum(1 for e,m in zip(err,mag) if e<=max(2e5,m*1e-3))
print(f'{n}: boundary samples {len(idx)}, matching {good}, mean|err|/mean|exp| = {sum(err)/max(1,sum(mag)):.3f}, untouched-ok={sum(1 for i in range(576) if i not in set(idx) and go[i]==gi[i])}/{576-len(idx)}')
