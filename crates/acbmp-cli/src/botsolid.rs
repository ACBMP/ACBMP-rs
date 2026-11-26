//! Collision fixes for `botmap`. The MP maps' navmeshes ignore many solid
//! props (stacked crates, market blocks): the ground mesh runs straight under
//! and through them, and nothing covers their tops. This cuts nav links that
//! run through collision walls and adds walkable collision tops reached from a
//! ledge as extra nav triangles.

use std::collections::{HashMap, HashSet};

use acb_world::{collision::xform, Archive, NavGraph};
use glam::Vec3;

const CELL: f32 = 2.0;
/// Heights above the floor at which a link is checked against walls (m).
const PROBE: [f32; 2] = [0.5, 1.3];
/// Headroom needed on an added top (m).
const HEADROOM: f32 = 1.7;
const WALL_NZ: f32 = 0.5;
const UP_NZ: f32 = 0.7;
/// Ledge seeds: this far behind the lip, every this far along it (m).
const SEED_IN: f32 = 0.15;
const SEED_STEP: f32 = 1.0;
/// Smallest added top (m^2).
const MIN_PATCH: f32 = 1.0;

pub struct Solid {
    v: Vec<Vec3>,
    t: Vec<[u32; 3]>,
    n: Vec<Vec3>,
    grid: HashMap<(i32, i32), Vec<u32>>,
}

fn cell(x: f32, y: f32) -> (i32, i32) {
    ((x / CELL).floor() as i32, (y / CELL).floor() as i32)
}

fn cells(lo: Vec3, hi: Vec3) -> impl Iterator<Item = (i32, i32)> {
    let (a, b) = (cell(lo.x, lo.y), cell(hi.x, hi.y));
    (a.0..=b.0).flat_map(move |x| (a.1..=b.1).map(move |y| (x, y)))
}

/// Segment a-b against triangle p (Moller-Trumbore).
fn seg_hits(a: Vec3, b: Vec3, p: [Vec3; 3]) -> bool {
    let d = b - a;
    let (e1, e2) = (p[1] - p[0], p[2] - p[0]);
    let h = d.cross(e2);
    let det = e1.dot(h);
    if det.abs() < 1e-9 {
        return false;
    }
    let f = 1.0 / det;
    let s = a - p[0];
    let u = f * s.dot(h);
    if !(0.0..=1.0).contains(&u) {
        return false;
    }
    let q = s.cross(e1);
    let v = f * d.dot(q);
    if v < 0.0 || u + v > 1.0 {
        return false;
    }
    (0.0..=1.0).contains(&(f * e2.dot(q)))
}

/// Height of triangle p at (x, y), or None outside it.
fn z_on(p: [Vec3; 3], x: f32, y: f32) -> Option<f32> {
    let [a, b, c] = p;
    let d = (b.y - c.y) * (a.x - c.x) + (c.x - b.x) * (a.y - c.y);
    if d.abs() < 1e-9 {
        return None;
    }
    let l1 = ((b.y - c.y) * (x - c.x) + (c.x - b.x) * (y - c.y)) / d;
    let l2 = ((c.y - a.y) * (x - c.x) + (a.x - c.x) * (y - c.y)) / d;
    let l3 = 1.0 - l1 - l2;
    (l1.min(l2).min(l3) >= -1e-4).then(|| l1 * a.z + l2 * b.z + l3 * c.z)
}

impl Solid {
    /// Triangles of the active, fixed colliders (no out-of-bounds walls) in world space.
    pub fn new(archive: &Archive) -> Self {
        let mut s = Solid { v: Vec::new(), t: Vec::new(), n: Vec::new(), grid: HashMap::new() };
        let mut cache = HashMap::new();
        for c in archive.colliders().iter().filter(|c| c.active && c.fixed && !c.out_of_bounds) {
            let mesh = cache.entry(c.shape).or_insert_with(|| archive.collision_mesh(c.shape).ok().flatten());
            let Some(m) = mesh else { continue };
            let base = s.v.len() as u32;
            s.v.extend(m.vertices.iter().map(|p| Vec3::from(xform(&c.matrix, *p))));
            s.t.extend(m.triangles.iter().map(|t| t.map(|i| i + base)));
        }
        for (i, t) in s.t.iter().enumerate() {
            let p = t.map(|k| s.v[k as usize]);
            s.n.push((p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero());
            let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
            for k in cells(lo, hi) {
                s.grid.entry(k).or_default().push(i as u32);
            }
        }
        s
    }

    fn tri(&self, i: u32) -> [Vec3; 3] {
        self.t[i as usize].map(|k| self.v[k as usize])
    }

    /// Does segment a-b cross a solid triangle passing `keep` (by its normal)?
    fn blocked(&self, a: Vec3, b: Vec3, keep: impl Fn(Vec3) -> bool) -> bool {
        let mut seen = HashSet::new();
        cells(a.min(b), a.max(b)).any(|k| {
            self.grid.get(&k).into_iter().flatten().any(|&i| {
                seen.insert(i) && keep(self.n[i as usize]) && seg_hits(a, b, self.tri(i))
            })
        })
    }

    /// Removes nav links whose path (centre -> crossing point -> centre) runs
    /// through a wall at PROBE heights. Returns how many neighbour pairs were cut.
    pub fn cut_links(&self, g: &mut NavGraph) -> usize {
        let centre: Vec<Vec3> = g
            .triangles
            .iter()
            .map(|t| t.iter().map(|&k| Vec3::from(g.vertices[k as usize])).sum::<Vec3>() / 3.0)
            .collect();
        let mut cut = HashSet::new();
        for (i, ls) in g.links.iter().enumerate() {
            for &(j, q) in ls {
                let (i, j) = (i as u32, j);
                if i > j {
                    continue;
                }
                let (a, m, b) = (centre[i as usize], Vec3::from(q), centre[j as usize]);
                let wall = PROBE.iter().any(|&h| {
                    let up = Vec3::Z * h;
                    self.blocked(a + up, m + up, |n| n.z.abs() < WALL_NZ)
                        || self.blocked(m + up, b + up, |n| n.z.abs() < WALL_NZ)
                });
                if wall {
                    cut.insert((i, j));
                }
            }
        }
        for (i, ls) in g.links.iter_mut().enumerate() {
            let i = i as u32;
            ls.retain(|&(j, _)| !cut.contains(&(i.min(j), i.max(j))));
        }
        cut.len()
    }

    /// Adds the walkable collision faces reachable from just behind a ledge's
    /// lip (flooding over shared edges) that have headroom and no navmesh at
    /// their height, as nav triangles linked to each other. Returns how many.
    pub fn add_tops(&self, g: &mut NavGraph, ledges: &[[f64; 16]]) -> usize {
        // navmesh coverage, to skip faces it already has
        let mut nav_grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        let nav_tri = |i: usize| g.triangles[i].map(|k| Vec3::from(g.vertices[k as usize]));
        for i in 0..g.triangles.len() {
            let p = nav_tri(i);
            for k in cells(p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2])) {
                nav_grid.entry(k).or_default().push(i);
            }
        }
        let covered = |c: Vec3| {
            nav_grid
                .get(&cell(c.x, c.y))
                .into_iter()
                .flatten()
                .any(|&i| z_on(nav_tri(i), c.x, c.y).is_some_and(|z| (z - c.z).abs() < 0.5))
        };
        let key = |v: Vec3| [(v.x * 50.0).round() as i32, (v.y * 50.0).round() as i32, (v.z * 50.0).round() as i32];
        let up = |i: u32| self.n[i as usize].z > UP_NZ;
        // walkable faces by welded edge
        let mut edges: HashMap<([i32; 3], [i32; 3]), Vec<u32>> = HashMap::new();
        for i in (0..self.t.len() as u32).filter(|&i| up(i)) {
            let p = self.tri(i);
            for e in 0..3 {
                let (a, b) = (key(p[e]), key(p[(e + 1) % 3]));
                edges.entry((a.min(b), a.max(b))).or_default().push(i);
            }
        }
        let ok = |i: u32| {
            let p = self.tri(i);
            let c = (p[0] + p[1] + p[2]) / 3.0;
            // a corner pulled 10 cm in towards the centre, so edges shared with the navmesh count
            let inside = p.iter().map(|&v| v + (c - v).normalize_or_zero() * 0.1);
            !covered(c)
                && !inside.into_iter().any(covered)
                && !self.blocked(c + Vec3::Z * 0.05, c + Vec3::Z * HEADROOM, |_| true)
        };
        let mut accepted: Vec<u32> = Vec::new();
        let mut state: HashMap<u32, bool> = HashMap::new();
        let mut stack = Vec::new();
        for l in ledges {
            let l = l.map(|x| x as f32);
            let (a, b, w) = (Vec3::new(l[0], l[1], l[2]), Vec3::new(l[3], l[4], l[5]), Vec3::new(l[6], l[7], 0.0));
            let n = ((b - a).truncate().length() / SEED_STEP).round().max(1.0) as usize;
            for k in 0..n {
                let q = a + (b - a) * ((k as f32 + 0.5) / n as f32);
                let p = q - w * SEED_IN;
                for &i in self.grid.get(&cell(p.x, p.y)).into_iter().flatten() {
                    if up(i) && z_on(self.tri(i), p.x, p.y).is_some_and(|z| (z - q.z).abs() < 0.2) {
                        stack.push(i);
                    }
                }
            }
        }
        while let Some(i) = stack.pop() {
            if state.contains_key(&i) {
                continue;
            }
            let good = ok(i);
            state.insert(i, good);
            if !good {
                continue;
            }
            accepted.push(i);
            let p = self.tri(i);
            for e in 0..3 {
                let (a, b) = (key(p[e]), key(p[(e + 1) % 3]));
                stack.extend(edges[&(a.min(b), a.max(b))].iter().filter(|&&j| !state.contains_key(&j)));
            }
        }
        // drop patches under MIN_PATCH m^2 (clutter next to the navmesh, not a top to stand on)
        let mut patch: HashMap<u32, usize> = HashMap::new();
        let acc: HashSet<u32> = accepted.iter().copied().collect();
        let mut areas = Vec::new();
        for &s0 in &accepted {
            if patch.contains_key(&s0) {
                continue;
            }
            let id = areas.len();
            let (mut area, mut st) = (0.0, vec![s0]);
            patch.insert(s0, id);
            while let Some(i) = st.pop() {
                let p = self.tri(i);
                area += (p[1] - p[0]).cross(p[2] - p[0]).length() / 2.0;
                for e in 0..3 {
                    let (a, b) = (key(p[e]), key(p[(e + 1) % 3]));
                    for &j in &edges[&(a.min(b), a.max(b))] {
                        if acc.contains(&j) && !patch.contains_key(&j) {
                            patch.insert(j, id);
                            st.push(j);
                        }
                    }
                }
            }
            areas.push(area);
        }
        accepted.retain(|i| areas[patch[i]] >= MIN_PATCH);
        // append: own welded vertices, links over edges shared by two added faces
        let before = g.triangles.len();
        let mut weld: HashMap<[i32; 3], u32> = HashMap::new();
        let mut shared: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
        for &i in &accepted {
            let ids = self.tri(i).map(|v| {
                *weld.entry(key(v)).or_insert_with(|| {
                    g.vertices.push(v.to_array());
                    g.vertices.len() as u32 - 1
                })
            });
            if ids[0] == ids[1] || ids[1] == ids[2] || ids[0] == ids[2] {
                continue;
            }
            let t = g.triangles.len() as u32;
            g.triangles.push(ids);
            g.links.push(Vec::new());
            for e in 0..3 {
                let (a, b) = (ids[e], ids[(e + 1) % 3]);
                shared.entry((a.min(b), a.max(b))).or_default().push(t);
            }
        }
        for (&(a, b), ts) in shared.iter().filter(|(_, ts)| ts.len() == 2) {
            let (va, vb) = (Vec3::from(g.vertices[a as usize]), Vec3::from(g.vertices[b as usize]));
            let mid = ((va + vb) / 2.0).to_array();
            g.links[ts[0] as usize].push((ts[1], mid));
            g.links[ts[1] as usize].push((ts[0], mid));
        }
        g.triangles.len() - before
    }
}

/// Point lookups on a nav graph (its triangles' heights at x, y).
struct NavIndex<'a> {
    g: &'a NavGraph,
    grid: HashMap<(i32, i32), Vec<usize>>,
}

impl<'a> NavIndex<'a> {
    fn new(g: &'a NavGraph) -> Self {
        let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for i in 0..g.triangles.len() {
            let p = Self::tri_of(g, i);
            for k in cells(p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2])) {
                grid.entry(k).or_default().push(i);
            }
        }
        NavIndex { g, grid }
    }

    fn tri_of(g: &NavGraph, i: usize) -> [Vec3; 3] {
        g.triangles[i].map(|k| Vec3::from(g.vertices[k as usize]))
    }

    /// Is there nav ground under p within tol of its height?
    fn on(&self, p: Vec3, tol: f32) -> bool {
        self.grid
            .get(&cell(p.x, p.y))
            .into_iter()
            .flatten()
            .any(|&i| z_on(Self::tri_of(self.g, i), p.x, p.y).is_some_and(|z| (z - p.z).abs() < tol))
    }

    /// Height of the highest nav ground under (x, y) between zmin and zmax.
    fn below(&self, x: f32, y: f32, zmax: f32, zmin: f32) -> Option<f32> {
        self.grid
            .get(&cell(x, y))
            .into_iter()
            .flatten()
            .filter_map(|&i| z_on(Self::tri_of(self.g, i), x, y))
            .filter(|z| (zmin..=zmax).contains(z))
            .reduce(f32::max)
    }
}

// Gap jumps between ledges (retail JumpToTarget onto a guidance edge, 2022 captures:
// lip to lip 3.4-8.9 m, level or down; apex about 0.6 m, so g 12.5 m/s^2 and v0z 3.87).
const JUMP_MIN: f32 = 2.5;
const JUMP_MAX: f32 = 7.0;
const JUMP_UP: f32 = 0.5;
const JUMP_DOWN: f32 = 4.0;
const JUMP_COS: f32 = 0.82; // both lips within 35 degrees of the jump direction
const TAKEOFF_IN: f32 = 0.3;
const GAP_DEPTH: f32 = 1.5;
pub const JUMP_G: f32 = 12.5;
pub const JUMP_VZ: f32 = 3.87;

/// Air time of a jump that lands dz above its take-off.
pub fn jump_time(dz: f32) -> f32 {
    (JUMP_VZ + (JUMP_VZ * JUMP_VZ + 2.0 * JUMP_G * (-dz).max(-0.55)).max(0.0).sqrt()) / JUMP_G
}

impl Solid {
    /// Jump links from just behind a ledge's lip across a gap onto another ledge's lip.
    /// Row = [take-off x, y, z, landing x, y, z (on the far lip), take-off wall wx, wy,
    /// landing wall wx, wy, landing ledge entity, landing point in that entity's frame].
    pub fn jumps(&self, g: &NavGraph, ledges: &[[f64; 16]]) -> Vec<[f64; 14]> {
        let nav = NavIndex::new(g);
        // ledge samples every 0.5 m: (point, wall, ledge index, t)
        let mut samples: Vec<(Vec3, Vec3, usize, f32)> = Vec::new();
        let mut sgrid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (li, l) in ledges.iter().enumerate() {
            let l32 = l.map(|x| x as f32);
            let (a, b) = (Vec3::new(l32[0], l32[1], l32[2]), Vec3::new(l32[3], l32[4], l32[5]));
            let w = Vec3::new(l32[6], l32[7], 0.0);
            let n = ((b - a).truncate().length() / 0.5).round().max(1.0) as usize;
            for k in 0..n {
                let t = (k as f32 + 0.5) / n as f32;
                let p = a + (b - a) * t;
                // walkable just behind the lip (take-off or landing top)
                if !nav.on(p - w * TAKEOFF_IN, 0.3) {
                    continue;
                }
                sgrid.entry(cell(p.x, p.y)).or_default().push(samples.len());
                samples.push((p, w, li, t));
            }
        }
        let r = |x: f32| ((x * 100.0).round() / 100.0) as f64;
        let mut out = Vec::new();
        let mut last: Option<(usize, Vec3)> = None;
        for &(pa, wa, la, _) in &samples {
            // one link per metre of take-off ledge
            if let Some((l, p)) = last {
                if l == la && p.distance(pa) < 1.0 {
                    continue;
                }
            }
            let reach = (JUMP_MAX / CELL).ceil() as i32;
            let c = cell(pa.x, pa.y);
            let mut best: Option<(f32, usize)> = None;
            for dx in -reach..=reach {
                for dy in -reach..=reach {
                    for &si in sgrid.get(&(c.0 + dx, c.1 + dy)).into_iter().flatten() {
                        let (pb, wb, lb, _) = samples[si];
                        if lb == la {
                            continue;
                        }
                        let d = (pb - pa).truncate();
                        let (h, dz) = (d.length(), pb.z - pa.z);
                        if !(JUMP_MIN..=JUMP_MAX).contains(&h) || !(-JUMP_DOWN..=JUMP_UP).contains(&dz) {
                            continue;
                        }
                        let u = d / h;
                        if u.dot(wa.truncate()) < JUMP_COS || -u.dot(wb.truncate()) < JUMP_COS {
                            continue;
                        }
                        let score = h - 2.0 * u.dot(wa.truncate());
                        if best.is_none_or(|(s, _)| score < s) && self.jump_clear(pa - wa * TAKEOFF_IN, pb) {
                            best = Some((score, si));
                        }
                    }
                }
            }
            let Some((_, si)) = best else { continue };
            last = Some((la, pa));
            let (pb, wb, lb, t) = samples[si];
            let l = &ledges[lb];
            let local = [10, 11, 12].map(|k| l[k] + (l[k + 3] - l[k]) * t as f64);
            let to = pa - wa * TAKEOFF_IN;
            out.push([r(to.x), r(to.y), r(to.z), r(pb.x), r(pb.y), r(pb.z), r(wa.x), r(wa.y), r(wb.x), r(wb.y),
                      l[9], (local[0] * 100.0).round() / 100.0, (local[1] * 100.0).round() / 100.0,
                      (local[2] * 100.0).round() / 100.0]);
        }
        out
    }

    /// A real gap under the middle of the jump, and nothing solid in the way of the
    /// body along the arc.
    fn jump_clear(&self, from: Vec3, to: Vec3) -> bool {
        let mid = (from + to) / 2.0;
        let floor = from.z.min(to.z);
        if self.blocked(Vec3::new(mid.x, mid.y, floor - 0.3), Vec3::new(mid.x, mid.y, floor - GAP_DEPTH), |_| true) {
            return false;
        }
        let air = jump_time(to.z - from.z);
        let at = |s: f32| {
            let t = s * air;
            let p = from + (to - from) * s;
            Vec3::new(p.x, p.y, from.z + JUMP_VZ * t - JUMP_G * t * t / 2.0)
        };
        let steps = 10;
        (2..steps - 1).all(|k| {
            let (a, b) = (at(k as f32 / steps as f32), at((k + 1) as f32 / steps as f32));
            [0.5, 1.4].iter().all(|&h| !self.blocked(a + Vec3::Z * h, b + Vec3::Z * h, |_| true))
        })
    }
}

// Jumps down from just behind a ledge's lip onto the ground or a lower roof (retail
// JumpToTarget with an untargeted FootHold aimed 9.6 m out and 3 m down; arc with g 10 m/s^2
// and v0z 3.14, apex about 0.5 m). The jumper keeps going forward all the way down, so
// the landing is wherever that arc meets the ground: 2022 captures land 6.3 m out from
// 0.3 m down, 8.9 m from 3 m, 9.6 m from 4 m; live 2026-11-26 the host landed 14.6-16.1 m
// out from 15.7-18.1 m. A bot landing short of that is pulled forward by the other
// clients and then snaps back to its stream.
const DOWN_TURN: [f32; 3] = [0.0, 0.35, -0.35]; // radians off the wall's outward normal
const DOWN_MIN: f32 = 0.8;
// MP has no fall damage or drop limit: live 2026-11-26 the host jumped down 16-18.6 m (Ground
// 0x40, plain InAir -> Ground landing) in 2.12-2.21 s, which this arc predicts (2.15-2.27 s).
const DOWN_MAX: f32 = 30.0;
pub const DOWN_G: f32 = 10.0;
pub const DOWN_VZ: f32 = 3.14;
// horizontal distance covered (s on this arc's clock, m), retail; then on at DOWN_RUN m/s
const DOWN_REACH: [(f32, f32); 4] = [(0.0, 0.0), (0.72, 6.25), (1.15, 8.9), (2.18, 15.2)];
const DOWN_RUN: f32 = 6.1;
const DOWN_DT: f32 = 0.01;

/// Air time of a jump down that lands dz (< 0) below its take-off.
pub fn down_time(dz: f32) -> f32 {
    (DOWN_VZ + (DOWN_VZ * DOWN_VZ - 2.0 * DOWN_G * dz.min(0.0)).sqrt()) / DOWN_G
}

/// Horizontal distance a jump down has covered t s after take-off.
pub fn down_reach(t: f32) -> f32 {
    let t = t.max(0.0);
    for w in DOWN_REACH.windows(2) {
        let ((t0, d0), (t1, d1)) = (w[0], w[1]);
        if t <= t1 {
            return d0 + (d1 - d0) * (t - t0) / (t1 - t0);
        }
    }
    let (tl, dl) = DOWN_REACH[DOWN_REACH.len() - 1];
    dl + DOWN_RUN * (t - tl)
}

impl Solid {
    /// Jump-down links: [take-off x, y, z (0.3 m behind a lip), landing x, y, z, wall wx, wy].
    /// One per metre of ledge, landing where the retail arc meets nav ground, with a clear arc.
    pub fn downs(&self, g: &NavGraph, ledges: &[[f64; 16]]) -> Vec<[f64; 8]> {
        let nav = NavIndex::new(g);
        let r = |x: f32| ((x * 100.0).round() / 100.0) as f64;
        let mut out = Vec::new();
        for l in ledges {
            let l32 = l.map(|x| x as f32);
            let (a, b) = (Vec3::new(l32[0], l32[1], l32[2]), Vec3::new(l32[3], l32[4], l32[5]));
            let w = Vec3::new(l32[6], l32[7], 0.0);
            let len = (b - a).truncate().length();
            if len < 0.6 {
                continue;
            }
            let n = len.round().max(1.0) as usize;
            for k in 0..n {
                let p = a + (b - a) * ((k as f32 + 0.5) / n as f32);
                let from = p - w * TAKEOFF_IN;
                if !nav.on(from, 0.3) {
                    continue;
                }
                let found = DOWN_TURN.iter().find_map(|&turn| {
                    let (s, c) = turn.sin_cos();
                    let u = Vec3::new(w.x * c - w.y * s, w.x * s + w.y * c, 0.0);
                    let to = self.down_landing(&nav, from, u)?;
                    // room to land: ground around the landing at its height
                    let room = [u, -u, Vec3::new(-u.y, u.x, 0.0), Vec3::new(u.y, -u.x, 0.0)]
                        .iter()
                        .all(|&e| nav.on(to + e * 0.6, 0.3));
                    (room && self.down_clear(from, to)).then_some(to)
                });
                if let Some(to) = found {
                    out.push([r(from.x), r(from.y), r(from.z), r(to.x), r(to.y), r(to.z), r(w.x), r(w.y)]);
                }
            }
        }
        out
    }

    /// Where the retail arc from `from` along `u` first meets nav ground at least DOWN_MIN
    /// below the take-off; None when it comes down on ground higher than that first.
    fn down_landing(&self, nav: &NavIndex, from: Vec3, u: Vec3) -> Option<Vec3> {
        let z_at = |t: f32| from.z + DOWN_VZ * t - DOWN_G * t * t / 2.0;
        let mut t = DOWN_VZ / DOWN_G; // apex: the arc only comes down after it
        while z_at(t) > from.z - DOWN_MAX {
            let (z0, z1) = (z_at(t), z_at(t + DOWN_DT));
            t += DOWN_DT;
            let q = from + u * down_reach(t);
            if let Some(z) = nav.below(q.x, q.y, z0, z1) {
                return (z <= from.z - DOWN_MIN).then(|| Vec3::new(q.x, q.y, z));
            }
        }
        None
    }

    /// Nothing solid in the way of the body along a jump-down's arc.
    fn down_clear(&self, from: Vec3, to: Vec3) -> bool {
        let air = down_time(to.z - from.z);
        let span = down_reach(air);
        let at = |s: f32| {
            let t = s * air;
            let p = from + (to - from) * (down_reach(t) / span);
            Vec3::new(p.x, p.y, from.z + DOWN_VZ * t - DOWN_G * t * t / 2.0)
        };
        let steps = 12;
        (1..steps).all(|k| {
            let (a, b) = (at(k as f32 / steps as f32), at((k + 1) as f32 / steps as f32));
            let hs: &[f32] = if k + 1 == steps { &[0.9, 1.6] } else { &[0.5, 1.4] };
            hs.iter().all(|&h| !self.blocked(a + Vec3::Z * h, b + Vec3::Z * h, |_| true))
        })
    }
}

// Lifts (`ElevatorComponent`, chase breaker type 2). Retail ride (2022 captures, San Marco
// GEN_Elevator_16_01A_003): the rider stands on the lift's start point on its base, rises,
// and steps out 2.35 m along the lift's facing onto the roof, 16.36 m above the start
// point's floor for a 16 m lift.
const LIFT_EXIT_OUT: [f32; 4] = [2.35, 2.0, 2.8, 1.6];
const LIFT_EXIT_UP: f32 = 0.36;
const LIFT_APPROACH: [f32; 4] = [0.0, 0.9, 1.3, 1.8];

impl Solid {
    /// Height of the highest walkable solid face under (x, y) between zmin and zmax.
    fn floor(&self, x: f32, y: f32, zmin: f32, zmax: f32) -> Option<f32> {
        self.grid
            .get(&cell(x, y))
            .into_iter()
            .flatten()
            .filter(|&&i| self.n[i as usize].z > UP_NZ)
            .filter_map(|&i| z_on(self.tri(i), x, y))
            .filter(|z| (zmin..=zmax).contains(z))
            .reduce(f32::max)
    }

    /// Lift rows: [entity, start x, y, base z (the floor the rider stands on), approach x,
    /// y, z (nav ground to walk to), facing x, y, rise, landing x, y, z (nav on the roof)].
    pub fn lifts(&self, g: &NavGraph, lifts: &[acb_world::Lift], ledges: &[[f64; 16]]) -> Vec<[f64; 13]> {
        let nav = NavIndex::new(g);
        let r = |x: f32| ((x * 100.0).round() / 100.0) as f64;
        let mut out = Vec::new();
        for l in lifts {
            let start = Vec3::from(acb_world::collision::xform(&l.matrix, l.assassin_offset));
            let origin = Vec3::new(l.matrix[12], l.matrix[13], l.matrix[14]);
            let f = (origin - start).truncate();
            if f.length() < 0.1 {
                continue;
            }
            let f = f.normalize().extend(0.0);
            // the lift's base top: its own ledges just above the start point (San Marco 0.96 m)
            let base = ledges
                .iter()
                .filter(|e| e[9] as u32 == l.entity)
                .map(|e| e[2].max(e[5]) as f32)
                .filter(|z| (start.z + 0.3..=start.z + 1.5).contains(z))
                .reduce(f32::max)
                .or_else(|| self.floor(start.x, start.y, start.z - 0.2, start.z + 1.5))
                .unwrap_or(start.z);
            let approach = LIFT_APPROACH.iter().find_map(|&d| {
                let q = start - f * d;
                nav.below(q.x, q.y, base + 0.3, start.z - 0.5).map(|z| Vec3::new(q.x, q.y, z))
            });
            let top = start.z + l.rise() + LIFT_EXIT_UP;
            let landing = LIFT_EXIT_OUT.iter().find_map(|&d| {
                let q = start + f * d;
                nav.below(q.x, q.y, top + 1.0, top - 1.5).map(|z| Vec3::new(q.x, q.y, z))
            });
            let (Some(a), Some(b)) = (approach, landing) else { continue };
            out.push([l.entity as f64, r(start.x), r(start.y), r(base), r(a.x), r(a.y), r(a.z), r(f.x), r(f.y),
                      l.rise() as f64, r(b.x), r(b.y), r(b.z)]);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_through_a_wall() {
        let wall = [Vec3::new(0.0, -1.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 3.0)];
        assert!(seg_hits(Vec3::new(-1.0, 0.0, 1.0), Vec3::new(1.0, 0.0, 1.0), wall));
        assert!(!seg_hits(Vec3::new(-1.0, 0.0, 1.0), Vec3::new(-0.1, 0.0, 1.0), wall)); // stops short
        assert!(!seg_hits(Vec3::new(-1.0, 0.9, 2.9), Vec3::new(1.0, 0.9, 2.9), wall)); // passes beside the tip
    }

    #[test]
    fn height_on_a_triangle() {
        let t = [Vec3::new(0.0, 0.0, 1.0), Vec3::new(2.0, 0.0, 1.0), Vec3::new(0.0, 2.0, 3.0)];
        assert!((z_on(t, 0.5, 0.5).unwrap() - 1.5).abs() < 1e-5);
        assert!(z_on(t, 2.0, 2.0).is_none());
    }

    #[test]
    fn jump_down_air_time_matches_retail() {
        // retail jump-downs: 1 m down in ~0.86 s, 2 m in ~1.03, 5.2 m in ~1.38
        assert!((down_time(-1.0) - 0.86).abs() < 0.03);
        assert!((down_time(-2.0) - 1.02).abs() < 0.03);
        assert!((down_time(-5.2) - 1.38).abs() < 0.04);
    }

    #[test]
    fn jump_down_reach_matches_retail() {
        // retail landings: 3 m down 8.9 m out, 4 m down 9.6 m, 15.7 m down 14.9 m, 18.1 m down 16.1 m
        for (dz, out, tol) in [(-3.0, 8.9, 0.4), (-4.06, 9.56, 0.4), (-15.7, 14.9, 0.6), (-18.06, 16.1, 0.9)] {
            let d = down_reach(down_time(dz));
            assert!((d - out).abs() < tol, "{dz} m down: {d} m out, retail {out}");
        }
    }
}
