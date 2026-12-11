import numpy as np
X=[];Y=[]
for k in range(72):
    try: X.append(np.fromfile(f'/tmp/kd/syn.x.{k}.in',dtype='<i4').astype(float)); Y.append(np.fromfile(f'/tmp/kd/syn.y.{k}.out',dtype='<i4').astype(float))
    except FileNotFoundError: break
X=np.array(X);Y=np.array(Y)[:,:32]
M,_,rank,_=np.linalg.lstsq(X,Y,rcond=None); print('rank',rank,'resid',np.linalg.norm(X@M-Y)/np.linalg.norm(Y))
i=np.arange(64)[:,None]; k=np.arange(32)[None,:]
fam={'N16':np.cos((16+i)*(2*k+1)*np.pi/64),'DCT2':np.cos(i*(2*k+1)*np.pi/64),'DCT4':np.cos((2*i+1)*(2*k+1)*np.pi/128)}
act=np.abs(X).sum(0)>0
for r in range(32):
    best=(0,None,None)
    for nm,F in fam.items():
        for j in range(F.shape[0]):
            a=M[act,r]; b=F[j][act]
            c=abs(a@b)/np.linalg.norm(a)/np.linalg.norm(b)
            if c>best[0]: best=(c,nm,j)
    print(f'y{r:2d}: {best[1]} row {best[2]:2d} corr {best[0]:.4f}')
