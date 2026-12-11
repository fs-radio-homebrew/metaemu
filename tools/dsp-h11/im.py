import struct,math,sys
def w(p): d=open(p,'rb').read(); return list(struct.unpack('<%di'%(len(d)//4),d))
n=sys.argv[1]; gi=w(f'{n}.g.in'); to=w(f'{n}.t.out')
def imdct(X): return [sum(X[k]*math.cos(math.pi/72*(2*i+1+18)*(2*k+1)) for k in range(18)) for i in range(36)]
for j in range(2):
    X=gi[j*18:(j+1)*18]; x=imdct(X); y=to[j*18:(j+1)*18]
    # for each output find best x index by ratio closeness to a global scale
    cands=[]
    for sc in [x[i]/y[0] if y[0] else 0 for i in range(36)]:
        if sc==0: continue
        m=[]; err=0
        for yv in y:
            best=min(range(36), key=lambda i: abs(x[i]-sc*yv)); m.append(best); err+=abs(x[best]-sc*yv)
        cands.append((err/sum(abs(v) for v in x),sc,m))
    cands.sort(); e,sc,m=cands[0]
    print(f'sb{j}: rel err {e:.3f} scale {sc:.3e} map {m}')
