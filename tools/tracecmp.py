#!/usr/bin/env -S python3 -I
"""Compare two movement traces (retail `acb-trace record` vs ours `ACBMP_TRACE=csv:`).

Columns: findings/trace-format.md (tick,t,x,y,z,yaw_deg,vx,vy,vz,hspeed,state,retail_state,anim,anim_t).
Both traces are aligned on movement onset (first sample 5 cm from the start position) and
compared relative to their own start, so a retail start a few cm off the spot doesn't count.

  tools/tracecmp.py A.csv B.csv [--pos-tol 0.10] [--tick-tol 2] [--min-seg N] [--coarse]
Exit status 1 when the state sequence differs or a tolerance is exceeded.

The state table lines the two state sequences up (difflib) and gives each context's
start and duration in both traces, so a missing or extra context shows as a row with
one side empty. Retail MP's locomotion contexts are Ground/InAir/WallingVertical/Ledge
(HumanGround/HumanInAir/HumanWalling/HumanLedge); ours maps to the same names.
--coarse folds HumanWalling/HumanLedge/HumanClimb into one 'HumanWall'.
--min-seg N folds runs shorter than N samples into the run before them (flicker).
"""
import argparse, csv, difflib, math, sys

COARSE = {'HumanWalling': 'HumanWall', 'HumanLedge': 'HumanWall', 'HumanClimb': 'HumanWall'}

ONSET_M = 0.05


def load(path):
    rows = []
    with open(path, newline='') as f:
        for r in csv.DictReader(f):
            rows.append({
                't': float(r['t']), 'x': float(r['x']), 'y': float(r['y']), 'z': float(r['z']),
                'yaw': float(r['yaw_deg']), 'h': float(r['hspeed'] or 0),
                'st': r.get('retail_state') or r.get('state') or '?',
            })
    if not rows:
        sys.exit(f'{path}: no samples')
    s = rows[0]
    onset = next((r['t'] for r in rows
                  if math.dist((r['x'], r['y'], r['z']), (s['x'], s['y'], s['z'])) > ONSET_M), s['t'])
    for r in rows:
        r['t'] -= onset
        r['dx'], r['dy'], r['dz'] = r['x'] - s['x'], r['y'] - s['y'], r['z'] - s['z']
    return rows


def segments(rows, min_seg=0):
    """Collapse to (state, t_start, t_end, first_row, last_row, samples).
    t_end is the start of the next run (the last run ends at its last sample)."""
    out = []
    for r in rows:
        if out and out[-1][0] == r['st']:
            out[-1][4] = r; out[-1][5] += 1
        else:
            if out:
                out[-1][2] = r['t']
            out.append([r['st'], r['t'], r['t'], r, r, 1])
    if out:
        out[-1][2] = out[-1][4]['t']
    if min_seg > 1:
        merged = []
        for sg in out:
            if merged and (sg[5] < min_seg or merged[-1][0] == sg[0]):
                m = merged[-1]
                m[2], m[4], m[5] = sg[2], sg[4], m[5] + sg[5]
            else:
                merged.append(sg)
        out = merged
    return out


def state_table(sa, sb, tol):
    """Line the two state sequences up; print start/duration of each context in A and B.
    Returns the names of rows whose duration differs by more than tol."""
    na, nb = [x[0] for x in sa], [x[0] for x in sb]
    bad = []
    print(f'  {"context":<16}{"A start":>9}{"A dur":>8}{"B start":>9}{"B dur":>8}{"dur B-A":>9}')

    def row(x, y):
        name = (x or y)[0]
        cells = []
        for z in (x, y):
            cells.append(f'{z[1]:>9.3f}{z[2] - z[1]:>8.3f}' if z else f'{"-":>9}{"-":>8}')
        d = ''
        if x and y:
            dd = (y[2] - y[1]) - (x[2] - x[1])
            d = f'{dd:>+9.3f}'
            if abs(dd) > tol and x is not sa[0] and x is not sa[-1] and y is not sb[-1]:  # first: recording start, last: recording end
                d += ' !'; bad.append(name)
        else:
            d = f'{"only " + ("A" if x else "B"):>9}'
        print(f'  {name:<16}{"".join(cells)}{d}')

    for op, a0, a1, b0, b1 in difflib.SequenceMatcher(None, na, nb, autojunk=False).get_opcodes():
        if op == 'equal':
            for i, j in zip(range(a0, a1), range(b0, b1)):
                row(sa[i], sb[j])
        else:
            for i in range(a0, a1):
                row(sa[i], None)
            for j in range(b0, b1):
                row(None, sb[j])
    return bad


def flights(segs):
    res = []
    for st, t0, t1, a, b, _ in segs:
        if st == 'HumanInAir':
            res.append({'t0': t0, 'dur': t1 - t0,
                        'dist': math.hypot(b['x'] - a['x'], b['y'] - a['y']), 'drop': a['z'] - b['z']})
    return res


def turn_rate(rows):
    best = 0.0
    for a, b in zip(rows, rows[3:]):
        dt = b['t'] - a['t']
        if dt > 0:
            d = (b['yaw'] - a['yaw'] + 180) % 360 - 180
            best = max(best, abs(d) / dt)
    return best


def accel_time(rows):
    """Seconds from onset to 90 % of the top horizontal speed."""
    top = max(r['h'] for r in rows)
    return next((r['t'] for r in rows if r['t'] >= 0 and r['h'] >= 0.9 * top), 0.0) if top > 0 else 0.0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('a'); ap.add_argument('b')
    ap.add_argument('--pos-tol', type=float, default=0.10, help='metres')
    ap.add_argument('--tick-tol', type=int, default=2, help='60 Hz ticks')
    ap.add_argument('--dur-tol', type=float, default=0.1, help='context duration tolerance, s')
    ap.add_argument('--min-seg', type=int, default=0, help='fold runs shorter than N samples')
    ap.add_argument('--coarse', action='store_true', help='Walling/Ledge/Climb as one HumanWall')
    o = ap.parse_args()
    A, B = load(o.a), load(o.b)
    if o.coarse:
        for r in A + B:
            r['st'] = COARSE.get(r['st'], r['st'])
    sa, sb = segments(A, o.min_seg), segments(B, o.min_seg)
    tick = 1 / 60
    fails = []

    def line(name, va, vb, tol=None, unit=''):
        d = vb - va
        bad = tol is not None and abs(d) > tol
        if bad:
            fails.append(name)
        print(f'  {name:<22}{va:>9.3f}{vb:>9.3f}{d:>+9.3f} {unit:<4}{"FAIL" if bad else ""}')

    seq_a, seq_b = [s[0] for s in sa], [s[0] for s in sb]
    print(f'A {o.a}\nB {o.b}')
    print('states A:', ' > '.join(seq_a))
    print('states B:', ' > '.join(seq_b))
    if seq_a != seq_b:
        fails.append('state sequence')
        print('  state sequence differs')
    for name in state_table(sa, sb, o.dur_tol):
        fails.append(f'{name} duration')
    print(f'  {"metric":<22}{"A":>9}{"B":>9}{"B-A":>9}')
    for i, (x, y) in enumerate(zip(sa[1:], sb[1:])):
        if x[0] == y[0]:
            line(f'enter {x[0][5:] or x[0]}#{i + 1}', x[1], y[1], o.tick_tol * tick, 's')
    for i, (fa, fb) in enumerate(zip(flights(sa), flights(sb))):
        line(f'flight{i} time', fa['dur'], fb['dur'], o.tick_tol * tick, 's')
        line(f'flight{i} distance', fa['dist'], fb['dist'], o.pos_tol, 'm')
        line(f'flight{i} drop', fa['drop'], fb['drop'], o.pos_tol, 'm')
    ea, eb = A[-1], B[-1]
    for k in ('dx', 'dy', 'dz'):
        line(f'end {k}', ea[k], eb[k], o.pos_tol, 'm')
    line('top speed', max(r['h'] for r in A), max(r['h'] for r in B), unit='m/s')
    line('time to 90% speed', accel_time(A), accel_time(B), o.tick_tol * tick * 3, 's')
    line('peak turn rate', turn_rate(A), turn_rate(B), unit='°/s')
    print('RESULT', 'PASS' if not fails else 'FAIL: ' + ', '.join(fails))
    return 1 if fails else 0


if __name__ == '__main__':
    sys.exit(main())
