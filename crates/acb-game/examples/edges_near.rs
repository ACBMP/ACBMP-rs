//! Raw guidance edges near a point, with our hold verdict:
//! `edges_near MAP.forge X Y Z [R]` (env ACBMP_SCHEMAS).
use glam::{Vec2, Vec3};
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let schema = Box::leak(Box::new(acb_world::load_schema(std::path::Path::new(&std::env::var("ACBMP_SCHEMAS")?))?));
    let archive = acb_world::open_map(std::path::Path::new(&a[1]), schema)?;
    let p = Vec3::new(a[2].parse()?, a[3].parse()?, a[4].parse()?);
    let r: f32 = a.get(5).map(|s| s.parse()).transpose()?.unwrap_or(1.5);
    let g = acb_game::ground::Ground::load(&archive)?;
    for e in archive.guidance_edges() {
        let (s, t) = (Vec3::from(e.a), Vec3::from(e.b));
        let d = t - s;
        let k = ((p - s).dot(d) / d.length_squared().max(1e-6)).clamp(0.0, 1.0);
        let q = s + d * k;
        if q.distance(p) > r {
            continue;
        }
        let n = Vec2::new(e.normals[0][0], e.normals[0][1]).normalize_or_zero();
        println!("sub {} {:.2?} -> {:.2?} nearest {:.2?} d {:.2} normals {:?} {:?} fault(n0) {:?}", e.sub_type, s.to_array(), t.to_array(), q.to_array(), q.distance(p), e.normals[0], e.normals[1], g.hold_fault(q, n));
    }
    for h in g.holds_around(p, r) {
        println!("hold {:.2?} -> {:.2?} wall {:.2?} top {} bar {}", h.a.to_array(), h.b.to_array(), h.wall.to_array(), h.top, h.bar);
    }
    Ok(())
}
