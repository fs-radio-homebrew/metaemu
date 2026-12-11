import numpy as np
X=[];Y=[]
for k in range(72):
    try: X.append(np.fromfile(f'/tmp/kd/syn.x.{k}.in',dtype='<i4').astype(float)); Y.append(np.fromfile(f'/tmp/kd/syn.y.{k}.out',dtype='<i4').astype(float))
    except FileNotFoundError: break
X=np.array(X);Y=np.array(Y); print('samples',len(X),'x nz',(X!=0).mean(),'y nz',(Y!=0).mean())
M,_,rank,_=np.linalg.lstsq(X,Y,rcond=None); print('rank',rank,'resid',np.linalg.norm(X@M-Y)/max(np.linalg.norm(Y),1))
i=np.arange(64)[:,None]; k=np.arange(32)[None,:]
N=np.cos((16+i)*(2*k+1)*np.pi/64)
for r in range(0,64,8):
    if np.linalg.norm(M[:,r])==0: print(f'y{r} zero'); continue
    c=[(abs(np.dot(M[:,r],N[j])/np.linalg.norm(M[:,r])/np.linalg.norm(N[j])),j) for j in range(64)]
    print(f'y{r:2d}: best N row {max(c)[1]:2d} corr {max(c)[0]:.4f}')
print('x0',np.round(X[0][:8]/2**31,4)); print('y0',np.round(Y[0][:16]/2**31,4))
