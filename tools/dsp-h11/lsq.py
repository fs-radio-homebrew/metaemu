import numpy as np, glob, sys
pfx=sys.argv[1]
X=[];Y=[]
for k in range(64):
    try:
        gi=np.fromfile(f'{pfx}.g.{k}.in',dtype='<i4').astype(float); to=np.fromfile(f'{pfx}.t.{k}.out',dtype='<i4').astype(float)
    except FileNotFoundError: break
    for j in range(2):
        X.append(gi[j*18:(j+1)*18]); Y.append(to[j*18:(j+1)*18])
X=np.array(X); Y=np.array(Y)
print('samples',len(X))
M,res,rank,_=np.linalg.lstsq(X,Y,rcond=None)   # Y = X @ M
pred=X@M; rel=np.linalg.norm(pred-Y)/np.linalg.norm(Y)
print('linear fit residual rel',round(rel,4),'rank',rank)
i=np.arange(36)[:,None]; k=np.arange(18)[None,:]
C=np.cos(np.pi/72*(2*i+1+18)*(2*k+1))   # 36x18
Mt=M.T  # 18 outputs x 18 inputs
for r in range(18):
    best=max(((abs(np.dot(Mt[r],C[c])/np.linalg.norm(Mt[r])/np.linalg.norm(C[c])),c) for c in range(36)))
    sc=np.dot(Mt[r],C[best[1]])/np.dot(C[best[1]],C[best[1]])
    print(f'out{r:2d}: best cos row {best[1]:2d} corr {best[0]:.4f} scale {sc:+.4f}')
