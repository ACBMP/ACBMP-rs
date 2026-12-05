"""Retail state transitions (host m20/m21 seen by acb-bot) mapped onto the take CSVs.
  python3 re/states.py BOT.jsonl TAKE...   (TAKE = retail/<move>-<n>, needs .csv and .log)"""
import json, sys, struct, math, csv, bisect
sys.path.insert(0, __import__('os').environ.get('ACBBOT_DIR', __import__('os').path.expanduser('~/Music/acb-bot')))
from acbbot import netplayer as npl
HOST = 83886081
CTX = {4: 'Ground', 5: 'Climb', 6: 'InAir', 7: 'Ledge', 8: 'Walling', 9: 'WallingV', 10: 'FreeRun', 0xd: 'Boat', 0x1a: 'HayStack', 0x1e: 'Elevator'}
pos, tr = [], []
for l in open(sys.argv[1]):
    r = json.loads(l)
    if r.get('obj') != HOST or r.get('dir') != 'in':
        continue
    m = bytes.fromhex(r['hex'])
    if r['type'] == 'UPDATE' and r.get('ds') == 1:
        try:
            v, _ = npl.parse_dataset(1, m, 6)
        except Exception:
            continue
        p = v.get('m_NetPos')
        if not p:
            continue
        pos.append((r['t'], p['x'] / 100, p['y'] / 100))
    elif r['type'] == 'RMC_CALL' and r['method'] in (20, 21):
        a = m[17:]
        if r['method'] == 20:
            typ, seq = a[6], a[7]
            ctx, sub = a[12], a[13]
            tr.append((r['t'], 20, typ, ctx, sub, a.hex()))
        else:
            tr.append((r['t'], 21, None, None, None, a.hex()))
pt = [p[0] for p in pos]
def bot_pos(t):
    i = bisect.bisect_left(pt, t)
    i = min(max(i, 0), len(pos) - 1)
    return pos[i][1:]
takes = []
for base in sys.argv[2:]:
    t0 = None
    for l in open(base + '.log'):
        if 'mono_rec_t0' in l:
            t0 = float(l.split('mono_rec_t0')[1].split()[0])
    rows = [(float(r['t']), float(r['x']), float(r['y'])) for r in csv.DictReader(open(base + '.csv'))]
    takes.append((base, t0, rows))
# bot t = mono - T0 - delay: fit one offset on all moving samples
best = None
t0s = [t0 for _, t0, _ in takes if t0]
guess0 = None
for base, t0, rows in takes:
    pass
lo, hi = -2000000, 2000000
# coarse: offset = mono_t0 - bot_t of the first take's moment of motion, search all bot times
cands = []
b, t0, rows = takes[0]
for bt, x, y in pos[::5]:
    if math.hypot(x - rows[len(rows)//2][1], y - rows[len(rows)//2][2]) < 0.5:
        cands.append(t0 + rows[len(rows)//2][0] - bt)
def err(off):
    e = 0; n = 0
    for _, t0, rows in takes:
        for t, x, y in rows[::10]:
            bx, by = bot_pos(t0 + t - off)
            e += min(math.hypot(bx - x, by - y), 3); n += 1
    return e / n
cands = sorted(set(round(c, 1) for c in cands))
best = min(cands, key=err)
for step in (0.05, 0.01):
    best = min([best + k * step for k in range(-20, 21)], key=err)
print(f'offset {best:.3f}  mean pos err {err(best):.3f} m', file=sys.stderr)
for base, t0, rows in takes:
    lo, hi = t0 - best, t0 - best + rows[-1][0]
    ev = [(bt - lo, *x) for bt, *x in tr if lo <= bt <= hi]
    with open(base + '.states', 'w') as f:
        for e in ev:
            t, meth, typ, ctx, sub, hx = e
            name = f'm20 type {typ} {CTX.get(ctx, ctx)}({ctx}) sub {sub:#x}' if meth == 20 else 'm21'
            f.write(f'{t:.3f} {name} {hx}\n')
    print(base, ' | '.join(f'{e[0]:.2f} ' + (f'{CTX.get(e[3], e[3])}:{e[4]:#x}' if e[1] == 20 else 'm21') for e in ev))
