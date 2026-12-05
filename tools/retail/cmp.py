"""Side-by-side of retail takes vs ours: onset-aligned position, speed, height."""
import csv, math, sys, glob
def load(p):
    R=[]
    for r in csv.DictReader(open(p)):
        R.append((float(r['t']),float(r['x']),float(r['y']),float(r['z']),float(r['yaw_deg']),r.get('state','')))
    s=R[0]
    on=next((r[0] for r in R if math.dist(r[1:4],s[1:4])>0.05),s[0])
    return [(r[0]-on,r[1]-s[1],r[2]-s[2],r[3]-s[3],r[4],r[5]) for r in R], on
def at(R,t):
    best=min(R,key=lambda r:abs(r[0]-t)); return best
def speed(R,t,w=0.1):
    a=at(R,t-w/2); b=at(R,t+w/2)
    dt=b[0]-a[0]
    return math.hypot(b[1]-a[1],b[2]-a[2])/dt if dt>0 else 0
def fwd(r,yaw):  # distance along start yaw / lateral
    y=math.radians(yaw); fx,fy=-math.sin(y),math.cos(y)
    return r[1]*fx+r[2]*fy, r[1]*fy-r[2]*fx
move=sys.argv[1]; times=[float(x) for x in (sys.argv[2] if len(sys.argv)>2 else '0.25,0.5,0.75,1,1.5,2,2.5,3').split(',')]
files=sorted(glob.glob(f'retail/{move}-*.csv'))+[f'ours/{move}.csv']
data=[]
for p in files:
    R,on=load(p); yaw0=R[0][4]; data.append((p.split('/')[0][0]+p.split('-')[-1][:1] if 'retail' in p else 'ours',R,yaw0,on))
print(f'{move}: onset (s after recording start):',' '.join(f'{n}={on:.2f}' for n,_,_,on in data))
print('   t  '+'  '.join(f'{n:>22}' for n,*_ in data))
for t in times:
    cells=[]
    for n,R,y0,_ in data:
        r=at(R,t); f,l=fwd(r,y0)
        cells.append(f'f{f:6.2f} l{l:5.2f} z{r[3]:5.2f} v{speed(R,t):4.1f}')
    print(f'{t:5.2f} '+'  '.join(f'{c:>22}' for c in cells))
