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
    pub fn add_tops(&self, g: &mut NavGraph, ledges: &[[f32; 8]]) -> usize {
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
}
