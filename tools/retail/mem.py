import struct, re, sys, subprocess
PID=int(subprocess.check_output(['pgrep','-x','ACBMP.exe']).split()[0])
f=open(f'/proc/{PID}/mem','rb',0)
BASE=next(int(l.split('-')[0],16) for l in open(f'/proc/{PID}/maps') if 'ACBMP.exe' in l)
def rd(a,n):
    try: f.seek(a); return f.read(n)
    except Exception: return None
def u32(a):
    b=rd(a,4); return struct.unpack('<I',b)[0] if b and len(b)==4 else None
def u16(a):
    b=rd(a,2); return struct.unpack('<H',b)[0] if b else None
def f32s(a,n):
    b=rd(a,4*n); return struct.unpack('<%df'%n,b) if b else None
vt={}; cls={}
for l in open(__import__('os').path.join(__import__('os').path.dirname(__import__('os').path.abspath(__file__)), '../../crates/acb-trace/offsets.toml')):
    m=re.match(r'vtable\.(\w+)\s*=\s*(0x[0-9a-f]+)',l)
    if m: vt[int(m.group(2),16)+BASE]=m.group(1)
    m=re.match(r'class\.(\w+)\s*=\s*(0x[0-9a-f]+)',l)
    if m: cls[int(m.group(2),16)]=m.group(1)
def classid(obj):
    v=u32(obj)
    if not v or not (BASE<=v<BASE+0x2400000): return None
    for i in range(40):
        fn=u32(v+4*i)
        if not fn or not (BASE<=fn<BASE+0x2400000): continue
        b=rd(fn,6)
        if b and b[0]==0xb8 and b[5]==0xc3:
            cid=struct.unpack('<I',b[1:5])[0]
            if cid in cls: return cls[cid]
    return vt.get(v)
