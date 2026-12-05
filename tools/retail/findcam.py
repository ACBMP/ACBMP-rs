from mem import *
import numpy as np
E=int(sys.argv[1],16)
P=np.array(f32s(E+0x40,3))
for l in open(f'/proc/{PID}/maps'):
    a,b=[int(x,16) for x in l.split()[0].split('-')]
    if 'rw' not in l.split()[1] or b-a>0x4000000: continue
    try: f.seek(a); buf=f.read(b-a)
    except Exception: continue
    if not buf: continue
    with np.errstate(all='ignore'):
        m=np.frombuffer(buf[:len(buf)//16*16],dtype='<f4').reshape(-1,4)
        d=np.hypot(m[:,0]-P[0],m[:,1]-P[1])
        idx=np.nonzero((d>0.5)&(d<8)&(m[:,2]-P[2]>1.2)&(m[:,2]-P[2]<4)&(np.abs(m[:,3]-1)<1e-5))[0]
        for i in idx:
            if i<3: continue
            R=m[i-3:i,:3]
            if abs(R[0,2])<1e-4 and R[2,2]>0.8 and np.all(np.abs(np.linalg.norm(R,axis=1)-1)<1e-3) and np.linalg.det(R)>0.99 and abs(m[i-3,3])<1e-6:
                print(hex(a+16*(i-3))); sys.exit(0)
sys.exit(1)
