import numpy as np
X=[];Y=[];odd=[]
for k in range(128):
    try:
        t=np.fromfile(f'/tmp/kd/wf.t.{k}.in',dtype='<i4').astype(float); o=np.fromfile(f'/tmp/kd/wf.o.{k}.in',dtype='<i4').astype(float)
        g=np.fromfile(f'/tmp/kd/wf.g.{k}.out',dtype='<i4').astype(float); oo=np.fromfile(f'/tmp/kd/wf.o.{k}.out',dtype='<i4').astype(float)
        r=open(f'/tmp/kd/wf.t.{k}.regs').read()
    except FileNotFoundError: break
    X.append(np.concatenate([t,o])); Y.append(np.concatenate([g,oo]))
X=np.array(X);Y=np.array(Y); print('samples',len(X))
sat=((np.abs(Y)>=2**31-2).sum()); print('saturated outputs',sat)
M,_,rank,_=np.linalg.lstsq(X,Y,rcond=None); print('rank',rank,'resid',np.linalg.norm(X@M-Y)/np.linalg.norm(Y))
np.set_printoptions(precision=3,suppress=True,linewidth=200)
print('out g0..3 weights (tmp|ovl):'); print(M[:,0:4].T)
