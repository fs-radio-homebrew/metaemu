import struct,sys,math
def w(p): d=open(p,'rb').read(); return list(struct.unpack('<%di'%(len(d)//4),d))
n=sys.argv[1]
gi,go,ti,to=w(f'/tmp/kd/{n}.g.in'),w(f'/tmp/kd/{n}.g.out'),w(f'/tmp/kd/{n}.t.in'),w(f'/tmp/kd/{n}.t.out')
print('gran in ',[hex(x&0xffffffff) for x in gi[:18]])
print('gran out',[hex(x&0xffffffff) for x in go[:18]])
print('tmp out ',[hex(x&0xffffffff) for x in to[:18]])
def imdct(X):
    return [sum(X[k]*math.cos(math.pi/72*(2*i+1+18)*(2*k+1)) for k in range(18)) for i in range(36)]
def corr(a,b):
    ma=sum(a)/len(a); mb=sum(b)/len(b)
    num=sum((x-ma)*(y-mb) for x,y in zip(a,b)); da=math.sqrt(sum((x-ma)**2 for x in a)); db=math.sqrt(sum((y-mb)**2 for y in b))
    return num/(da*db) if da and db else 0
for j in range(2):
    X=gi[j*18:(j+1)*18]; x=imdct(X)
    best=[]
    for name,cand in (('tmp',to[j*18:(j+1)*18]),('gran',go[j*18:(j+1)*18])):
        for off in range(0,19):
            best.append((abs(corr(cand,x[off:off+18])),name,off))
    best.sort(reverse=True); print(f'sb{j} best corr', [(round(c,3),nm,o) for c,nm,o in best[:3]])
