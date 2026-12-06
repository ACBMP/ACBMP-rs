"""Drive one capture-protocol move in retail ACBMP (acbctl) and record it as a trace CSV.

  python3 retail_move.py ENTITY MOVE OUT.csv [--x X --y Y --z Z --yaw D] [--script "0=w,hp,legs 1.5= ..."]

Runs inside the acbctl sandbox (needs 127.0.0.1:27099 and /proc of the game).
Script keys (times in s from the first input): w a s d (directions relative to the start yaw),
hp (RT), legs (A), hand (B, empty hand), f (= hand). An empty set releases everything.
"""
import math, struct, sys, threading, time, json, socket, argparse
sys.path.insert(0, __import__('os').path.dirname(__import__('os').path.abspath(__file__)))
ACBCTL = __import__('os').environ.get('ACBCTL', __import__('os').path.expanduser('~/Music/acb2/acb2/tools/acbctl'))
from mem import u32, f32s
import os, signal, subprocess
TRACE_BIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), '../../target/release/acb-trace')

MOVES = {  # docs/capture-protocol.md
    'walk':     ((-18, 44.6, 2.22, -97), "0=w 2="),
    'run':      ((-18, 44.6, 2.22, -97), "0=w,hp 2="),
    'sprint':   ((-18, 44.6, 2.22, -97), "0=w,hp,legs 2="),
    'turn180':  ((-18, 44.6, 2.22, -97), "0=w,hp 1=s,hp 2="),
    'climb':    ((-18, 44.6, 2.22, -97), "0=w,hp,legs 1.5= 2.5=d 8= 8.5=s 8.8="),
    'railing':  ((34.5, -54.38, 0.1, -90), "0=w,hp,legs 1.1="),
    'parapet':  ((-13, 0, 6, -97), "0=w,hp,legs 0.9="),
    'eject':    ((-18, 44.6, 2.22, -97), "0=w,hp,legs 1.5= 3=s,hand 3.3="),
    'sidejump': ((-24.0, 43.3, 3.8, 180), "0=w,hp,legs 1.5= 2.5=a,hp,legs 2.7="),
    'leap':     ((5.21, 14.8, 3, 180), "0=w,hp,legs 1.0= 3=w,hand 3.2="),
    'pulldown': ((-12.0, 43.99, 6.5, 90), "0=w 3= 3.2=w,hand 3.4="),
    'beamend':  ((34.5, -54.38, 0.1, -90), "0=w,hp,legs 1.1= 2=d 5="),
    'roll':     ((31, 20.4, 9.5, -90), "0=w 4="),
    # long straight runs on open ground (ours: 18.7 m clear), for top speeds and stops
    'lwalk':    ((42, 45, 0.02, 0), "0=w 3="),
    'lrun':     ((42, 45, 0.02, 0), "0=w,hp 3="),
    'lsprint':  ((42, 45, 0.02, 0), "0=w,hp,legs 2.5="),
}


class Ctl:
    def __init__(self):
        self.s = socket.create_connection(('127.0.0.1', 27099), timeout=30)
        self.buf = b''

    def __call__(self, line):
        self.s.sendall(line.encode() + b'\n')
        while b'\n' not in self.buf:
            self.buf += self.s.recv(65536)
        l, self.buf = self.buf.split(b'\n', 1)
        r = json.loads(l)
        if not r.get('ok'):
            raise RuntimeError(f'{line}: {r}')
        return r


def pose(E):
    m = f32s(E + 0x10, 16)
    fx, fy = m[4], m[5]
    return (m[12], m[13], m[14]), math.degrees(math.atan2(-fx, fy))


def stick_for(h, cam):
    rel = math.radians(h - cam)
    return -math.sin(rel), math.cos(rel)


class Recorder(threading.Thread):
    def __init__(self, E):
        super().__init__(daemon=True)
        self.E, self.rows, self.stop, self.t0 = E, [], False, None

    def run(self):
        dt = 1 / 60
        self.t0 = time.monotonic()
        nxt = self.t0
        while not self.stop:
            t = time.monotonic() - self.t0
            p, y = pose(self.E)
            self.rows.append((t, p, y))
            nxt += dt
            time.sleep(max(0, nxt - time.monotonic()))


def write_csv(rows, path):
    with open(path, 'w') as f:
        f.write('tick,t,x,y,z,yaw_deg,vx,vy,vz,hspeed,state,retail_state,anim,anim_t\n')
        for i, (t, p, y) in enumerate(rows):
            if i:
                t0, p0, _ = rows[i - 1]
                d = max(t - t0, 1e-3)
                v = [(p[k] - p0[k]) / d for k in range(3)]
            else:
                v = [0, 0, 0]
            hs = math.hypot(v[0], v[1])
            f.write(f'{i},{t:.4f},{p[0]:.4f},{p[1]:.4f},{p[2]:.4f},{y:.2f},{v[0]:.4f},{v[1]:.4f},{v[2]:.4f},{hs:.4f},,,,\n')


def find_cc(E):
    """CharacterController component: [[cc+0xd4]+0x18]+0x30 = proxy position (z + 0.37)."""
    from mem import u16
    arr = u32(E + 0x74); n = u16(E + 0x7a) & 0x3fff
    P = pose(E)[0]
    for i in range(n):
        cc = u32(arr + 4 * i)
        p = u32(cc + 0xd4)
        if not p or p < 0x100000:
            continue
        q = u32(p + 0x18)
        if not q or q < 0x100000:
            continue
        t = f32s(q + 0x30, 3)
        if t and abs(t[0] - P[0]) < 0.6 and abs(t[1] - P[1]) < 0.6:
            return cc, q
    raise RuntimeError('no CharacterController')


def settle(c, E, x, y, z, secs=1.0):
    for _ in range(6):
        _settle(c, E, x, y, z, secs)
        p = pose(E)[0]
        if math.hypot(p[0] - x, p[1] - y) < 0.3 and abs(p[2] - z) < 1.0:
            return
        # hanging or climbing: let go (empty hand), wait for the ground
        c('press b 150'); time.sleep(1.5)
    raise RuntimeError(f'could not reach {x},{y},{z}: at {pose(E)[0]}')


def _settle(c, E, x, y, z, secs):
    try:
        cc, q = find_cc(E)
    except RuntimeError:
        c('press b 150'); time.sleep(1.5)
        cc, q = find_cc(E)
    _, pz = pose(E)[0][:2], None
    off = 0.37
    c(f'poke {q + 0x30:#x} f32 {x} {y} {z + off}')
    c(f'poke {cc + 0x100:#x} u8 1')
    c(f'teleport {x} {y} {z} 3')
    time.sleep(secs)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('entity'); ap.add_argument('move'); ap.add_argument('out')
    ap.add_argument('--x', type=float); ap.add_argument('--y', type=float); ap.add_argument('--z', type=float)
    ap.add_argument('--yaw', type=float); ap.add_argument('--script')
    ap.add_argument('--tail', type=float, default=2.0)
    ap.add_argument('--cam', required=True)
    ap.add_argument('--shot', action='append', default=[], help='T:PATH screenshot at script time T')
    ap.add_argument('--trace', default=TRACE_BIN if os.path.exists(TRACE_BIN) else '',
                    help='acb-trace binary: record the take with `record --entity` (fills retail_state); empty = positions only')
    a = ap.parse_args()
    E = int(a.entity, 16)
    CAM = int(a.cam, 16)
    def camyaw():
        m = f32s(CAM, 8)
        return math.degrees(math.atan2(-m[4], m[5]))
    (x, y, z, yaw), script = MOVES.get(a.move, ((0, 0, 0, 0), ''))
    x = a.x if a.x is not None else x; y = a.y if a.y is not None else y
    z = a.z if a.z is not None else z; yaw = a.yaw if a.yaw is not None else yaw
    script = a.script or script
    c = Ctl()
    c('release all')
    for _ in range(4):
        settle(c, E, x, y, z, 0.3)
        sx, sy = stick_for(yaw, camyaw())
        c(f'stick L {sx:.3f} {sy:.3f}'); time.sleep(0.3); c('stick L off'); time.sleep(0.5)
        if abs(((yaw - pose(E)[1] + 180) % 360) - 180) < 3:
            break
    settle(c, E, x, y, z, 1.5)
    p, fy = pose(E)
    print(f'start {p[0]:.2f},{p[1]:.2f},{p[2]:.2f} yaw {fy:.1f} (want {yaw})', file=sys.stderr)
    # 3. play the script
    ev = []
    for item in script.split():
        t, keys = item.split('=')
        ev.append((float(t), [k for k in keys.split(',') if k]))
    tr = tr_t0 = None
    if a.trace:
        tr = subprocess.Popen([a.trace, 'record', '--entity', f'{E:#x}', '--out', a.out + '.trace'],
                              stderr=subprocess.PIPE, text=True)
        line = tr.stderr.readline()  # "recording ..." once the chain resolved
        tr_t0 = time.monotonic()
        if not line.startswith('recording'):
            tr.kill()
            sys.exit(f'acb-trace: {line.strip()} {tr.stderr.read().strip()}')
    rec = Recorder(E); rec.start()
    time.sleep(0.25)
    t0 = time.monotonic()
    print(f'epoch0 {time.time():.3f} mono_rec_t0 {rec.t0:.4f} rec_t0_offset {t0 - rec.t0:.3f}', file=sys.stderr)
    btn = {'hp': 'rt', 'legs': 'a', 'hand': 'b', 'f': 'b'}
    held = set(); head = None; i = 0; last = None
    shots = sorted((float(x.split(':', 1)[0]), x.split(':', 1)[1]) for x in a.shot)
    end = ev[-1][0] + a.tail if ev else a.tail
    while time.monotonic() - t0 < end:
        now = time.monotonic() - t0
        while i < len(ev) and ev[i][0] <= now:
            keys = ev[i][1]; i += 1
            dirs = [k for k in keys if k in 'wasd']
            want = {btn[k] for k in keys if k in btn}
            if dirs:
                off = {'w': 0, 'a': 90, 's': 180, 'd': -90}
                vx = sum(-math.sin(math.radians(off[d])) for d in dirs); vy = sum(math.cos(math.radians(off[d])) for d in dirs)
                head = yaw + math.degrees(math.atan2(-vx, vy))
            else:
                head = None
            for b in held - want:
                c(f'release {b}')
            for b in want - held:
                c(f'hold {b}')
            held = want
        if head is None:
            if last is not None:
                c('stick L off'); last = None
        else:
            sx, sy = stick_for(head, camyaw())
            cur = (round(sx, 2), round(sy, 2))
            if cur != last:
                c(f'stick L {sx:.3f} {sy:.3f}'); last = cur
        if shots and shots[0][0] <= now:
            t_, pth = shots.pop(0)
            pass
            subprocess.Popen(['python3', ACBCTL + '/acbctl.py', '--raw', 'screenshot', pth, '2'], stdout=subprocess.DEVNULL)
        time.sleep(1 / 60)
    c('release all')
    rec.stop = True; rec.join()
    if tr:
        tr.send_signal(signal.SIGUSR1)
        print(tr.stderr.read().strip(), file=sys.stderr)
        tr.wait(10)
    jumps = [i for i in range(1, len(rec.rows)) if math.dist(rec.rows[i][1], rec.rows[i - 1][1]) > 1.0]
    yerr = abs(((yaw - fy + 180) % 360) - 180)
    if tr and (math.hypot(p[0] - x, p[1] - y) > 0.3 or jumps or yerr > 5) and os.path.exists(a.out + '.trace'):
        os.remove(a.out + '.trace')
    if math.hypot(p[0] - x, p[1] - y) > 0.3:
        sys.exit(f'bad take: started at {p}')
    if jumps or yerr > 5:
        sys.exit(f'bad take: yaw error {yerr:.1f}, jumps at {jumps[:3]}')
    if tr:
        # acb-trace's rows, time rebased onto the recorder's (t = 0 a quarter second before the first input)
        shift = tr_t0 - rec.t0
        with open(a.out + '.trace') as f, open(a.out, 'w') as g:
            g.write(f.readline())
            n = 0
            for l in f:
                c_ = l.split(',')
                c_[1] = f'{float(c_[1]) + shift:.4f}'
                g.write(','.join(c_)); n += 1
        os.remove(a.out + '.trace')
        print(f'wrote {n} acb-trace rows (t shift {shift:+.3f}); end {rec.rows[-1][1]}', file=sys.stderr)
        return
    write_csv(rec.rows, a.out)
    print(f'wrote {len(rec.rows)} rows; end {rec.rows[-1][1]}', file=sys.stderr)


main()
