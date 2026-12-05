//! Freerun jumps, after retail's targeted jumps.
//!
//! **Where:** a landing is any floor of the collision geometry (railing and
//! beam tops and posts included, not only guidance edges) inside the
//! retail landing detection polygon [`DETECTION`]: forward distance against
//! height relative to the feet at takeoff. Narrow tops are centred under
//! the feet ([`Ground::settle_top`]).
//!
//! **How long, which path:** retail flies a targeted jump on its clips
//! (`IgnoreGravity`): the takeoff clip `xx_h_run_{dir}_{dist}_*_to_air`
//! then the air clip `xx_h_air_{dir}_{dist}_*_to_freestep`, back to back,
//! the jump's progress being elapsed time over the two lengths, and the
//! clips' root displacement warped onto the target. The distance classes
//! (050 / 300 / 550 cm) are blended by the actual distance. So flight time
//! and arc come from the data; [`Flight`] reproduces that in closed form
//! of the elapsed time, stepped on the 60 Hz tick.
//!
//! **Falling** (no target: off an edge, dropping from a wall) is
//! ballistic under [`GRAVITY`].

use acb_anim::pose::Clip;
use glam::{Mat3, Vec2, Vec3};

use crate::ground::{Ground, STEP};
use crate::locomotion::{self, Clips};
use crate::player::Player;
use acb_anim::pose::Skeleton;

/// Free-fall gravity, m/s^2 (HumanInAir's drop time and in-air speed).
pub const GRAVITY: f32 = 9.81;

/// Retail `LandingType` (HealthSettings `FallDamageSetting.LandingType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LandingType {
    Safe,
    SmallDamage,
    HeavyDamage,
    Fatal,
}

/// Player fall damage, retail data (DataPC.forge `HealthSettings`
/// 0x16bc5031 `PlayerDamageFall`): from this fall height (m) on, this
/// percentage of the maximum life is lost, with this landing. 200 % kills.
/// `HealthSettings::LookupFallDamage` takes the highest row at or below
/// the fall height (`HumanInAir::ComputeFallHeight`: start/peak height
/// minus landing height).
pub const FALL_DAMAGE: [(f32, u32, LandingType); 4] = [
    (8.0, 30, LandingType::SmallDamage),
    (12.0, 50, LandingType::HeavyDamage),
    (16.0, 75, LandingType::HeavyDamage),
    (20.0, 200, LandingType::Fatal),
];

/// Safe falls from this height on use the hard forward landing. Retail
/// constant: `HumanInAir::IsHurtFallLandingWithoutRagdoll` (used by
/// `CheckForLanding`) is `fall height < 5.25`; it is retail's only
/// sub-damage landing height (the HealthSettings rows start at 8 m), so the
/// soft / hard animation pair splits there.
pub const HARD_LANDING: f32 = 5.25;

/// Damage percentage and landing type of a fall of `height` metres.
pub fn landing(height: f32) -> (u32, LandingType) {
    FALL_DAMAGE.iter().rev().find(|r| height >= r.0).map_or((0, LandingType::Safe), |r| (r.1, r.2))
}

/// Retail landing detection polygon for a running jump onto the feet
/// (`HumanSharedData` jump detection curve set, the default source's
/// first curve): (forward, up) metres from the feet at takeoff, along the
/// facing. Up to 1.3 m up within 3.5 m, level ground out to about 5.5 m,
/// 8 m when 3 m lower, nothing deeper than 5 m.
pub const DETECTION: [(f32, f32); 7] = [(0.5, -5.0), (0.5, 1.3), (3.5, 1.3), (4.7, 0.8), (6.0, -0.5), (8.0, -3.0), (8.0, -5.0)];

/// Scale of the polygon's forward reach (retail
/// `Human::ForwardJumpDetectionScale`, 1 by default; it applies to the
/// inner points, the near and far columns stay).
pub const FORWARD_SCALE: f32 = 1.0;

/// How far ahead targets are searched (retail: 9 m times the scale).
pub const SEARCH: f32 = 9.0 * FORWARD_SCALE;

/// Highest landing the polygon allows `fwd` metres ahead (`None` outside
/// its forward range).
pub fn ceiling(fwd: f32) -> Option<f32> {
    let pts: Vec<(f32, f32)> =
        DETECTION.iter().enumerate().map(|(i, &(f, u))| (if (2..DETECTION.len() - 1).contains(&i) { f * FORWARD_SCALE } else { f }, u)).collect();
    let top = &pts[1..pts.len() - 1];
    if fwd < top[0].0 || fwd > top[top.len() - 1].0 {
        return None;
    }
    top.windows(2).find(|w| fwd <= w[1].0).map(|w| {
        let s = if w[1].0 > w[0].0 { (fwd - w[0].0) / (w[1].0 - w[0].0) } else { 1.0 };
        w[0].1 + (w[1].1 - w[0].1) * s
    })
}

/// Whether a landing `fwd` ahead and `up` higher is in [`DETECTION`].
pub fn reachable(fwd: f32, up: f32) -> bool {
    ceiling(fwd).is_some_and(|c| up <= c && up >= DETECTION[0].1)
}

/// Launch velocity that covers `d` in `t` seconds under gravity, passing
/// 0.05 m above the target then (descending there, so it clears the edge
/// before it).
pub fn launch(d: Vec3, t: f32) -> Vec3 {
    (d.truncate() / t).extend((d.z + 0.05 + 0.5 * GRAVITY * t * t) / t)
}

/// Jump direction classes: indices into [`locomotion::JUMPS`].
const UP: [usize; 2] = [0, 1];
const FRONT: [usize; 3] = [2, 3, 4];
const DOWN: [usize; 3] = [5, 6, 7];

/// End height of a direction class's clips (their mean), metres: retail
/// up / front / down jumps end 1.3 m up, 0.5 m and 3 m down.
fn class_height(clips: &Clips, kinds: &[usize]) -> f32 {
    kinds.iter().map(|&k| root_path(clips.jump(k, 0).0, clips.jump(k, 0).1).0[SAMPLES].z).sum::<f32>() / kinds.len() as f32
}

/// The jump kinds blended for a displacement `d`, `(kind, weight)`: the
/// two direction classes whose clips end nearest above and below `d.z`,
/// by height, each blended over its distance classes by the horizontal
/// distance.
pub fn weights(clips: &Clips, d: Vec3) -> Vec<(usize, f32)> {
    let h = d.truncate().length();
    let classes: [&[usize]; 3] = [&DOWN, &FRONT, &UP];
    let zs: Vec<f32> = classes.iter().map(|c| class_height(clips, c)).collect();
    let (lo, hi, w) = if d.z <= zs[0] {
        (0, 0, 0.0)
    } else if d.z >= zs[2] {
        (2, 2, 0.0)
    } else {
        let i = usize::from(d.z > zs[1]);
        (i, i + 1, (d.z - zs[i]) / (zs[i + 1] - zs[i]))
    };
    let mut out: Vec<(usize, f32)> = Vec::new();
    for (c, cw) in [(lo, 1.0 - w), (hi, w)] {
        for (k, kw) in blend(clips, classes[c], h) {
            if kw * cw > 0.0 {
                out.push((k, kw * cw));
            }
        }
    }
    out
}

/// The kind of most weight in a blend.
pub fn main_kind(kinds: &[(usize, f32)]) -> usize {
    kinds.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map_or(2, |k| k.0)
}

/// Samples per flight.
const SAMPLES: usize = 32;

/// A clip pair's root path: the takeoff's root track then the air clip's
/// from where the takeoff ends, `SAMPLES + 1` points uniform in time
/// (local: +Y forward, +Z up), and the total length.
fn root_path(takeoff: &Clip, air: &Clip) -> (Vec<Vec3>, f32) {
    let (a, b) = (takeoff.length, air.length);
    let end = takeoff.root_motion(a);
    let pts = (0..=SAMPLES)
        .map(|i| {
            let t = (a + b) * i as f32 / SAMPLES as f32;
            if t <= a {
                takeoff.root_motion(t).w_axis.truncate()
            } else {
                (end * air.root_motion(t - a)).w_axis.truncate()
            }
        })
        .collect();
    (pts, a + b)
}

/// The two jump kinds blended for a horizontal distance `h` within a
/// direction class, by the clips' own distances: (kind, weight).
fn blend(clips: &Clips, kinds: &[usize], h: f32) -> [(usize, f32); 2] {
    let reach = |k: usize| {
        let (p, _) = root_path(clips.jump(k, 0).0, clips.jump(k, 0).1);
        p[SAMPLES].truncate().length()
    };
    let r: Vec<f32> = kinds.iter().map(|&k| reach(k)).collect();
    if h <= r[0] {
        return [(kinds[0], 1.0), (kinds[0], 0.0)];
    }
    for i in 1..kinds.len() {
        if h <= r[i] {
            let w = (h - r[i - 1]) / (r[i] - r[i - 1]).max(1e-3);
            return [(kinds[i - 1], 1.0 - w), (kinds[i], w)];
        }
    }
    [(kinds[kinds.len() - 1], 1.0), (kinds[kinds.len() - 1], 0.0)]
}

/// A targeted jump in flight: the path is a closed-form function of the
/// elapsed time, so it does not depend on the tick or render rate.
#[derive(Clone)]
pub struct Flight {
    /// World positions of the feet, uniform in time over `dur`.
    path: Vec<Vec3>,
    pub dur: f32,
    pub t: f32,
    pub target: Vec3,
    /// Horizontal progress `u^lag` (held back over an edge close ahead).
    pub lag: f32,
    /// See [`Flight::new`].
    pub edge: Option<f32>,
    /// A jump to a hang: the hold grabbed when it arrives and its grab
    /// point (retail `HumanInAir::CheckForTargetedLedgeGrab` 0131c1e4).
    pub grab: Option<(crate::climb::Hold, Vec3)>,
}

/// How far the feet rise over a top they jump up onto, metres.
pub const APEX: f32 = 0.1;
/// Toes ahead of the feet (root), metres: kept off the face of a top.
const TOE: f32 = 0.1;
/// How far the feet may cut into the top they jump onto, metres.
const SINK: f32 = 0.05;

impl Flight {
    /// The flight from `start` to `target`, facing along the jump, on the
    /// blend of `kinds` (`(kind, weight)`) off `foot`: the blended clip
    /// path rotated onto the jump, its end error (target - clip end)
    /// spread linearly in time over the takeoff + air clips, which the
    /// flight lasts (retail `Human::ComputeTargetedJumpData` 00d04b86 stores
    /// the error at InAirData +0xe0; `HumanInAir::UpdateMainMain` 01328022
    /// adds progress * error to the clips' root, progress = t / (len1 +
    /// len2)).
    ///
    /// `edge` is the horizontal distance along the jump to the near face
    /// of a top the jump goes up onto. The feet must be over the top's
    /// height before they pass it (the up clips' root rises in a straight
    /// line and only reaches the top at the end, cutting through the
    /// edge): the vertical then follows a ballistic arc (time-to-apex and
    /// fall split by g) to [`APEX`] over the top, and the horizontal
    /// progress is held back as `u^lag` with the smallest `lag` that keeps
    /// the toes off the face until the feet are over it.
    pub fn new(clips: &Clips, kinds: &[(usize, f32)], foot: usize, start: Vec3, target: Vec3, edge: Option<f32>) -> Flight {
        let d = target - start;
        let yaw = (-d.x).atan2(d.y);
        let rot = Mat3::from_rotation_z(yaw);
        let mut local = vec![Vec3::ZERO; SAMPLES + 1];
        let mut dur = 0.0;
        for &(k, w) in kinds {
            if w <= 0.0 {
                continue;
            }
            let (c, l) = clips.jump(k, foot);
            let (p, len) = root_path(c, l);
            for (o, q) in local.iter_mut().zip(p) {
                *o += q * w;
            }
            dur += len * w;
        }
        let err = d - rot * local[SAMPLES];
        let horiz = |u: f32| {
            let x = u * SAMPLES as f32;
            let i = (x.floor() as usize).min(SAMPLES - 1);
            let q = local[i].lerp(local[i + 1], x - i as f32);
            (rot * q).truncate() + err.truncate() * u
        };
        let clip_z = |i: usize| {
            (rot * local[i]).z + err.z * (i as f32 / SAMPLES as f32)
        };
        // onto a top: a ballistic arc over it, horizontal held back
        let up = edge.filter(|_| d.z > STEP);
        let (vert, lag): (Vec<f32>, f32) = match up {
            None => ((0..=SAMPLES).map(clip_z).collect(), 1.0),
            Some(e) => {
                let apex = (d.z + APEX).max(local[SAMPLES].z);
                let (rise, fall) = ((2.0 * apex / GRAVITY).sqrt(), (2.0 * (apex - d.z) / GRAVITY).sqrt());
                let ua = rise / (rise + fall);
                let arc = |u: f32| {
                    if u <= ua {
                        apex * (1.0 - (1.0 - u / ua).powi(2))
                    } else {
                        apex - (apex - d.z) * ((u - ua) / (1.0 - ua)).powi(2)
                    }
                };
                // first time the feet are over the top (plus a margin)
                let over = ua * (1.0 - (1.0 - (d.z + 0.02) / apex).max(0.0).sqrt());
                let len = d.truncate().length().max(1e-3);
                let frac = ((e - TOE) / len).clamp(0.05, 1.0);
                let lag = if over > 0.0 && over < 1.0 && frac < 1.0 { (frac.ln() / over.ln()).max(1.0) } else { 1.0 };
                ((0..=SAMPLES).map(|i| arc(i as f32 / SAMPLES as f32)).collect(), lag)
            }
        };
        let path = (0..=SAMPLES)
            .map(|i| {
                let u = i as f32 / SAMPLES as f32;
                start + horiz(u.powf(lag)).extend(vert[i])
            })
            .collect();
        Flight { path, dur: dur.max(1.0 / 60.0), t: 0.0, target, lag, edge, grab: None }
    }

    /// Feet position `t` seconds into the flight.
    pub fn at(&self, t: f32) -> Vec3 {
        let x = (t / self.dur).clamp(0.0, 1.0) * SAMPLES as f32;
        let i = (x.floor() as usize).min(SAMPLES - 1);
        self.path[i].lerp(self.path[i + 1], x - i as f32)
    }

    /// Advances by `dt`: the new feet position and whether it landed.
    pub fn step(&mut self, dt: f32) -> (Vec3, bool) {
        self.t += dt;
        (self.at(self.t), self.t >= self.dur)
    }

    /// How deep the feet go into the obstacle they jump onto: the most a
    /// floor higher than a step over the start (the top and anything at
    /// its height) is above the feet while they are over it, metres, and
    /// at which sample. The feet are taken 0.1 m ahead of the root along
    /// the jump (toes).
    pub fn sink(&self, ground: &Ground) -> (f32, usize) {
        let start = self.path[0];
        let dir = (self.target - start).truncate().normalize_or_zero();
        let mut worst = (0.0f32, 0);
        // (not the landing itself: toes past a narrow top)
        for (i, &p) in self.path.iter().enumerate().take(SAMPLES) {
            for toe in [0.0, TOE] {
                let q = p + (dir * toe).extend(0.0);
                if let Some(f) = ground.floor_below(q.with_z(self.target.z.max(p.z) + 0.3)) {
                    if f > start.z + STEP && f - p.z > worst.0 {
                        worst = (f - p.z, i);
                    }
                }
            }
        }
        worst
    }

    /// Nothing in the way of the body (feet, waist and head height) and
    /// the feet not through the top ([`Flight::sink`] within 5 cm); the
    /// feet are not checked over the last half metre, where they come
    /// onto the top (up jumps arrive rising, at their clips' apex, over
    /// the edge in front of the target).
    pub fn clear(&self, ground: &Ground) -> bool {
        self.sink(ground).0 <= SINK && self.path.windows(2).all(|w| {
            let near = (w[1] - self.target).truncate().length() < 0.5;
            [0.2, 0.9, 1.6].iter().filter(|&&h| !(near && h < 0.5)).all(|&h| ground.ray(w[0] + Vec3::Z * h, w[1] - w[0]).is_none())
        })
    }
}

/// How far ahead a ledge or obstacle starts an up jump.
const UP_REACH: f32 = 2.0;
/// Sample spacing of the floor profile ahead, metres.
const PROFILE_STEP: f32 = 0.05;
/// Lateral offsets of the profiles (posts slightly off the line).
const LANES: [f32; 3] = [0.0, -0.25, 0.25];

/// Feet below the grab point of a hang a targeted jump flies to, metres
/// (ours: inside the 1.3-2.2 m hand band of `Ground::catch_hold`).
pub const HANG_HANDS: f32 = 1.8;
/// Feet out from the wall at that hang, metres (ours).
pub const HANG_OFF: f32 = 0.35;

/// A jump to a hang for feet at `pos` running along `fwd` (unit): a wall
/// edge facing us across the gap (within [`DETECTION`]), the hang's feet
/// reachable, and the flight that ends there carrying the hold to grab
/// (retail `HumanInAir::CheckForTargetedLedgeGrab` 0131c1e4).
pub fn hang_target(ground: &Ground, clips: &Clips, pos: Vec3, fwd: Vec2) -> Option<(Vec3, Flight, bool)> {
    let (hold, q) = ground.hang_hold(pos, fwd, DETECTION[0].0, SEARCH)?;
    let feet = q + (hold.wall * HANG_OFF).extend(-HANG_HANDS);
    let d = feet - pos;
    if !reachable(d.truncate().dot(fwd), d.z) {
        return None;
    }
    // a top no higher than a running jump reaches: on the feet, running on
    // (the user's playtest: a roof across a gap is no place for a hang, and
    // the targeted-jump polygon alone stops short of what a hang reaches)
    if !hold.bar && hold.top && q.z - pos.z <= DETECTION[1].1 {
        if let Some(spot) = feet_on_top(ground, clips, pos, &hold, q) {
            return Some(spot);
        }
    }
    let mut flight = Flight::new(clips, &weights(clips, d), 0, pos, feet, None);
    flight.grab = Some((hold, q));
    Some((feet, flight, false))
}

/// The flight from feet at `pos` onto the floor behind the top edge `hold`
/// (hands would be at `q`), if there is room to stand and the way is clear.
pub fn feet_on_top(ground: &Ground, clips: &Clips, pos: Vec3, hold: &crate::climb::Hold, q: Vec3) -> Option<(Vec3, Flight, bool)> {
    let spot = ground.pullup_spot(hold, q)?;
    let d = spot - pos;
    let dir = d.truncate().normalize_or_zero();
    let flight = Flight::new(clips, &weights(clips, d), 0, pos, spot, Some((q - pos).truncate().dot(dir).max(0.0)));
    flight.clear(ground).then_some((spot, flight, false))
}

/// The hop from the top of an empty wall run (feet at `pos`, `away` off the
/// wall) to an overhead edge behind it ([`Ground::overhead_behind`]), the
/// flight ending with the hands on the edge.
pub fn wall_run_back(ground: &Ground, clips: &Clips, pos: Vec3, away: Vec2) -> Option<(Vec3, Flight, bool)> {
    let (hold, q) = ground.overhead_behind(pos, away)?;
    let stance = ground.hang_stance(q, hold.wall);
    let feet = crate::climb::entity_for(q, hold.wall, stance);
    let d = feet - pos;
    let mut flight = Flight::new(clips, &weights(clips, d), 0, pos, feet, None);
    flight.grab = Some((hold, q));
    flight.clear(ground).then_some((feet, flight, false))
}

/// A jump to swing on a pole for feet at `pos` running along `fwd`: a
/// pole ahead in reach of [`DETECTION`], the flight ending with the hands on
/// it (retail `xx_h_air_*_to_swing`; those clips reach 6.5 m ahead on the
/// level, ours flies the plain jump clips).
pub fn bar_target(ground: &Ground, clips: &Clips, pos: Vec3, fwd: Vec2) -> Option<(Vec3, Flight, bool)> {
    let (hold, q) = ground.bar_hold(pos, fwd, DETECTION[0].0, SEARCH)?;
    let feet = crate::climb::entity_for(q, hold.wall, crate::climb::Stance::HangFree);
    let d = feet - pos;
    if !reachable(d.truncate().dot(fwd), d.z) {
        return None;
    }
    let mut flight = Flight::new(clips, &weights(clips, d), 0, pos, feet, Some((q - pos).truncate().dot(fwd).max(0.0)));
    flight.grab = Some((hold, q));
    flight.clear(ground).then_some((feet, flight, false))
}

/// A freerun jump target for feet at `pos` running along `fwd` (unit):
/// with `off_edge` false, the top of an obstacle rising more than a step
/// within [`UP_REACH`]; with it true (the floor ends), the first floor
/// past the gap, preferring one no more than 1.75 m lower. Targets are
/// in [`DETECTION`], stood on (centred on narrow tops) with headroom, and
/// returned with the flight that reaches them unobstructed.
pub fn target(ground: &Ground, clips: &Clips, pos: Vec3, fwd: Vec2, off_edge: bool) -> Option<(Vec3, Flight, bool)> {
    let side = Vec2::new(fwd.y, -fwd.x);
    for lane in LANES {
        let line = |d: f32| pos.truncate() + fwd * d + side * lane;
        // floor profile ahead, probed under the polygon's ceiling
        let n = ((if off_edge { SEARCH } else { UP_REACH }) / PROFILE_STEP) as usize;
        let prof: Vec<(f32, Option<f32>)> = (1..=n)
            .map(|i| {
                let d = i as f32 * PROFILE_STEP;
                let top = ceiling(d.max(DETECTION[0].0)).unwrap_or(DETECTION[1].1);
                (d, ground.floor_below(line(d).extend(pos.z + top + 0.05)))
            })
            .collect();
        if std::env::var_os("ACBMP_JUMPDBG").is_some() && lane == 0.0 {
            let zs: Vec<String> = prof.iter().step_by(4).map(|(_, z)| z.map_or("-".into(), |z| format!("{:.2}", z - pos.z))).collect();
            eprintln!("dbg prof {off_edge} {:.2?} {}", pos.to_array(), zs.join(" "));
        }
        let mut picks: Vec<(f32, f32)> = Vec::new();
        if off_edge {
            let Some(gap) = prof.iter().position(|(_, z)| z.is_none_or(|z| z < pos.z - STEP)) else { continue };
            let after: Vec<(f32, f32)> = prof[gap..]
                .iter()
                .filter_map(|&(d, z)| z.filter(|z| *z >= pos.z - STEP).map(|z| (d, z)))
                .take(1)
                .collect();
            picks.extend(after);
            // or down onto the first floor below the edge
            if let Some((d, z)) = prof[gap..].iter().find_map(|&(d, z)| z.map(|z| (d, z))) {
                picks.push((d, z));
            }
        } else {
            let mut last = pos.z;
            for &(d, z) in &prof {
                let Some(z) = z else { break };
                if z - last > STEP {
                    picks.push((d, z));
                    break;
                }
                if z < last - STEP {
                    break;
                }
                last = z;
            }
        }
        for (d, z) in picks {
            let edge = line(d).extend(z);
            // land a little past the edge, or centred on a narrow top
            // (from the profile sample itself: a 5 cm railing is missed a
            // step further on)
            let (at, narrow) = ground.settle_top(edge, fwd);
            let at = if narrow { at } else { ground.settle_top(edge + (fwd * 0.4).extend(0.0), fwd).0 };
            let rel = at - pos;
            let ahead = rel.truncate().dot(fwd);
            if std::env::var_os("ACBMP_JUMPDBG").is_some() {
                eprintln!("dbg cand {:.2?} ahead {ahead:.2} dz {:.2} narrow {narrow}", at.to_array(), rel.z);
            }
            if !reachable(ahead.max(DETECTION[0].0), rel.z) || (off_edge && rel.z < -3.2) {
                continue;
            }
            if let Some(t) = ground.headroom(at) {
                if std::env::var_os("ACBMP_JUMPDBG").is_some() {
                    eprintln!("dbg no headroom: {:.2} m", 0.3 + 1.5 * t);
                }
                continue;
            }
            let kinds = weights(clips, rel);
            // near face of the top along the jump (the sample before it)
            let dir = rel.truncate().normalize_or_zero();
            let edge = (!off_edge || rel.z > STEP).then(|| (line(d - PROFILE_STEP) - pos.truncate()).dot(dir).max(0.0));
            let flight = Flight::new(clips, &kinds, 0, pos, at, edge);
            let sink = flight.sink(ground);
            if flight.clear(ground) {
                if std::env::var_os("ACBMP_JUMPDBG").is_some() {
                    eprintln!("dbg chose lag {:.2} edge {edge:?} sink {:?}", flight.lag, flight.sink(ground));
                    let row: Vec<String> = flight.path.iter().step_by(2).map(|q| format!("{:.2}/{:.2}", (*q - pos).truncate().dot(fwd), q.z - pos.z)).collect();
                    eprintln!("dbg path {}", row.join(" "));
                }
                return Some((at, flight, narrow));
            }
            if std::env::var_os("ACBMP_JUMPDBG").is_some() {
                let hit = flight.path.windows(2).enumerate().find_map(|(i, w)| [0.9f32, 1.6].iter().find(|&&h| ground.ray(w[0] + Vec3::Z * h, w[1] - w[0]).is_some()).map(|h| (i, *h, w[0])));
                eprintln!("dbg blocked path to {:.2?} narrow {narrow} dur {:.3} lag {:.2} sink {sink:?} at {hit:?}", at.to_array(), flight.dur, flight.lag);
            }
        }
    }
    None
}

/// Launches the player on `flight` to `target`; `why` names the trigger
/// for `ACBMP_TRACE`.
pub(crate) fn take_off(p: &mut Player, clips: &Clips, sk: &Skeleton, target: Vec3, flight: Flight, why: &str) {
    let (edge, grab) = (flight.edge, flight.grab);
    let d = target - p.pos;
    let kinds = weights(clips, d);
    let main = main_kind(&kinds);
    let foot = p.loco.start_jump(clips, sk, main);
    // the flight on the clips of the foot it takes off from
    let mut flight = if foot == 0 { flight } else { Flight::new(clips, &kinds, foot, p.pos, target, edge) };
    flight.grab = grab;
    p.yaw = (-d.x).atan2(d.y);
    p.vel = Vec3::ZERO;
    p.fall_from = p.pos.z.max(target.z);
    if crate::trace() {
        eprintln!(
            "jump {} {} ({why}) from {:.2?} to {:.2?}: {:.2} m ahead {:+.2} m in {:.3} s",
            locomotion::JUMPS[main].0,
            locomotion::JUMPS[main].1,
            p.pos.to_array(),
            target.to_array(),
            d.truncate().length(),
            d.z,
            flight.dur,
        );
    }
    p.flight = Some(flight);
}

/// Falls off an edge the retail way (`HumanGround::ExecuteFallOffEdge`
/// 00fd2406, [`crate::human::ground::fall_off`]): a targeted jump to
/// `target`, a point in the open past the edge, on the jump clips the
/// drop picks, moving at `vel` (m/s, horizontal) as it leaves. Retail
/// warps the takeoff and air clips onto the target (a ground targeted jump
/// does not set the ballistic flag InAirData +0x1fa); ours flies there on
/// retail's ballistic homing instead ([`crate::human::in_air::home`], the
/// model of ledge releases), starting at the edge, so that the fall's own
/// checks run on the way: a floor nearer than the target lands early, holds
/// are grabbed, walls received. Past the target's height it drops straight
/// down.
pub(crate) fn fall_off(p: &mut Player, clips: &Clips, sk: &Skeleton, vel: Vec2, target: Vec3) {
    let d = target - p.pos;
    let main = main_kind(&weights(clips, d));
    p.loco.start_leap(clips, sk, main);
    p.yaw = (-d.x).atan2(d.y);
    p.vel = vel.extend(0.0);
    p.fall_from = p.pos.z;
    p.air = crate::human::Air { home: Some(target), ..crate::human::Air::start(p.pos.z, Some(0.0)) };
    p.edge = None;
    if crate::trace() {
        eprintln!(
            "jump: fall off edge ({} {}) from {:.2?} to {:.2?} at {:.2} m/s",
            locomotion::JUMPS[main].0,
            locomotion::JUMPS[main].1,
            p.pos.to_array(),
            target.to_array(),
            vel.length()
        );
    }
}

/// Rise of a leap into the open, m/s: an arc of 0.46 m (ours: retail's clips
/// warp onto the target, `xx_h_run_front_550cm` tops out about there).
pub const LEAP_RISE: f32 = 3.0;

/// A freerun leap off an edge with nothing to land on: out towards `target`
/// (retail `Human::DoTargetedJumpOrFarthestJump` 00d06d30 falling back on
/// `GetFarthestFootHoldInDirection` 00d14144, 8 m out and 3 m down), on a
/// ballistic arc so that the fall's checks run on the way. Ours: past the
/// target's height it keeps going rather than dropping straight down.
pub(crate) fn leap(p: &mut Player, clips: &Clips, sk: &Skeleton, target: Vec3) {
    let d = target - p.pos;
    let main = main_kind(&weights(clips, d));
    p.loco.start_leap(clips, sk, main);
    let t = (LEAP_RISE + (LEAP_RISE * LEAP_RISE + 2.0 * GRAVITY * (-d.z).max(0.0)).sqrt()) / GRAVITY;
    p.yaw = (-d.x).atan2(d.y);
    p.vel = (d.truncate() / t).extend(LEAP_RISE);
    p.fall_from = p.pos.z;
    p.air = crate::human::Air::start(p.pos.z, Some(0.0));
    p.edge = None;
    if crate::trace() {
        eprintln!("jump: leap from {:.2?} towards {:.2?} at {:.2} m/s", p.pos.to_array(), target.to_array(), p.vel.truncate().length());
    }
}

/// Body radius for the headroom over a landing, metres.
const BODY: f32 = 0.12;

impl Ground {
    /// Something over a landing at `p` within the body (1.5 m up from
    /// 0.3 m over the feet, on the axis and [`BODY`] around it): the
    /// fraction of the ray at the first hit.
    pub fn headroom(&self, p: Vec3) -> Option<f32> {
        let rings = [Vec2::ZERO, Vec2::X, Vec2::Y, -Vec2::X, -Vec2::Y];
        rings.iter().filter_map(|d| self.ray(p + (*d * BODY).extend(0.3), Vec3::Z * (crate::ground::BODY_HEIGHT - 0.3))).min_by(f32::total_cmp)
    }

    /// Where to stand on the top under `p` (its floor height in `p.z`):
    /// a top narrower than [`NARROW`] across or along `fwd` (railing,
    /// beam, post) is centred on that axis. Returns the spot and whether
    /// the top was narrow.
    pub fn settle_top(&self, p: Vec3, fwd: Vec2) -> (Vec3, bool) {
        let Some(z) = self.floor_below(p + Vec3::Z * 0.15) else { return (p, false) };
        let mut at = p.with_z(z);
        let mut narrow = false;
        for axis in [fwd, Vec2::new(fwd.y, -fwd.x)] {
            let extent = |s: f32| {
                (1..=(NARROW / SETTLE_STEP) as usize)
                    .map(|i| i as f32 * SETTLE_STEP)
                    .find(|&e| {
                        let q = at + (axis * s * e).extend(0.0);
                        self.floor_below(q + Vec3::Z * 0.15).is_none_or(|f| (f - z).abs() > 0.12)
                    })
                    .unwrap_or(NARROW)
            };
            let (a, b) = (extent(1.0), extent(-1.0));
            if a + b < NARROW {
                narrow = true;
                at += (axis * (a - b) * 0.5).extend(0.0);
            }
        }
        (at, narrow)
    }
}

/// Probe spacing of [`Ground::beam_anchor`], metres (ours).
const BEAM_GRID: f32 = 0.05;

/// [`Ground::pilotis`] answers kept (a few ticks of falls of every player).
const PILOTIS_MEMO: usize = 256;

/// A narrow top under feet at `p`: its long axis (unit; zero on a post,
/// narrow both ways) and the offset from `p` to its centre line.
#[derive(Clone, Copy, Debug)]
pub struct Beam {
    pub axis: Vec2,
    pub centre: Vec2,
}

impl Ground {
    /// The beam (railing, narrow wall top, post) the feet at `p` stand
    /// on, if the top under them is narrower than [`NARROW`] across.
    pub fn beam(&self, p: Vec3) -> Option<Beam> {
        let z = self.beam_top(p)?;
        let on = |d: Vec2, e: f32| self.beam_on(p, z, d, e);
        // width across each of 8 directions, 2 cm probes. Only widths
        // under NARROW decide anything (the narrowest pair, the long axis
        // test), so a probe stops at NARROW and the second side of a pair
        // is skipped once the first reaches it: same result, far fewer
        // rays (a fall runs it for many candidates of its pilotis scan)
        let ext = |d: Vec2| (1..=50).map(|i| i as f32 * 0.02).find(|&e| e >= NARROW || !on(d, e)).unwrap_or(1.0);
        let widths: Vec<(Vec2, f32, f32)> = (0..8)
            .map(|i| {
                let a = i as f32 * std::f32::consts::PI / 8.0;
                let d = Vec2::new(a.cos(), a.sin());
                let a = ext(d);
                (d, a, if a >= NARROW { NARROW } else { ext(-d) })
            })
            .collect();
        let &(across, a, b) = widths.iter().min_by(|x, y| (x.1 + x.2).total_cmp(&(y.1 + y.2)))?;
        if a + b >= NARROW {
            return None;
        }
        let centre = across * (a - b) * 0.5;
        let axis = Vec2::new(-across.y, across.x);
        let long = ext(axis) + ext(-axis);
        Some(Beam { axis: if long < NARROW { Vec2::ZERO } else { axis }, centre })
    }

    /// Floor `e` m out from `p` along `d` still counts as the same top
    /// (height `z`): within 12 cm plus a walkable slope's rise (stairs and
    /// ramps are not beams; a railing or wall top drops away by far more).
    fn beam_on(&self, p: Vec3, z: f32, d: Vec2, e: f32) -> bool {
        let tol = 0.12 + SLOPE * e;
        self.floor_below((p.truncate() + d * e).extend(z + 0.05 + tol)).is_some_and(|f| (f - z).abs() <= tol)
    }

    /// The cheap first part of [`Self::beam`]: the top height under `p`,
    /// unless it is not at the feet or the top reaches NARROW / 2 out on
    /// all four sides (no beam).
    fn beam_top(&self, p: Vec3) -> Option<f32> {
        let z = self.floor_below(p + Vec3::Z * 0.15)?;
        if (z - p.z).abs() > 0.05 {
            return None;
        }
        let half = NARROW * 0.5;
        (![Vec2::X, Vec2::Y, -Vec2::X, -Vec2::Y].iter().all(|&d| self.beam_on(p, z, d, half))).then_some(z)
    }

    /// Retail `GetBeamAnchor` (0130fb08) for a fall: the beam with its top
    /// in the [`crate::human::in_air::BEAM_BOX_HALF`] box around `feet` +
    /// [`crate::human::in_air::BEAM_BOX_UP`] (side / `sight` (unit) / up),
    /// nearest the feet: the anchor (the feet projected onto its centre
    /// line, top height) and the beam. Posts (no long axis) are freestep targets in retail.
    pub fn beam_anchor(&self, feet: Vec3, sight: Vec2) -> Option<(Vec3, Beam)> {
        use crate::human::in_air::{BEAM_BOX_HALF as H, BEAM_BOX_UP};
        let side = Vec2::new(sight.y, -sight.x);
        let mid = feet.z + BEAM_BOX_UP;
        let mut cands: Vec<(f32, Vec3)> = Vec::new();
        // 0.1 m grid over the box footprint (ours: retail asks its beam
        // descriptions, we probe the floor)
        let (ni, nj) = ((H.x / BEAM_GRID).round() as i32, (H.y / BEAM_GRID).round() as i32);
        for i in -ni..=ni {
            for j in -nj..=nj {
                let q = feet.truncate() + side * (BEAM_GRID * i as f32) + sight * (BEAM_GRID * j as f32);
                if let Some(f) = self.floor_below(q.extend(mid + H.z)).filter(|&f| f >= mid - H.z) {
                    cands.push(((q.extend(f) - feet).length_squared(), q.extend(f)));
                }
            }
        }
        cands.sort_by(|a, b| a.0.total_cmp(&b.0));
        cands.into_iter().take(3).find_map(|(_, q)| {
            let b = self.beam(q).filter(|b| b.axis != Vec2::ZERO)?;
            // the feet projected onto the centre line (retail
            // PointSegmentProjection), if the top is still there
            let c = q.truncate() + b.centre;
            let a = c + b.axis * (feet.truncate() - c).dot(b.axis);
            let on = self.floor_below(a.extend(q.z + 0.15)).is_some_and(|f| (f - q.z).abs() <= 0.05);
            Some((if on { a } else { c }.extend(q.z), b))
        })
    }

    /// Retail `CheckForPilotis` (00d1109a) for a fall: a post top (a beam
    /// with no long axis, see [`Self::beam`]) in the
    /// [`crate::human::in_air::PILOTIS_BOX_HALF`] box around `feet`
    /// (side / `sight` (unit)), its top within
    /// [`crate::human::in_air::PILOTIS_BOX_Z`] of the feet, passing
    /// [`crate::human::in_air::pilotis`] on its four edges (ours: edges
    /// probed on the floor, 2 cm steps; retail asks the guidance hole
    /// detector) with nothing over it: the post centre, top height.
    pub fn pilotis(&self, feet: Vec3, sight: Vec2) -> Option<Vec3> {
        let key = [feet.x.to_bits(), feet.y.to_bits(), feet.z.to_bits(), sight.x.to_bits(), sight.y.to_bits()];
        if let Some(&(_, c)) = self.pilotis_memo.lock().ok().and_then(|m| m.iter().find(|e| e.0 == key).copied()).as_ref() {
            return c;
        }
        let c = self.pilotis_scan(feet, sight);
        if let Ok(mut m) = self.pilotis_memo.lock() {
            if m.len() >= PILOTIS_MEMO {
                m.pop_front();
            }
            m.push_back((key, c));
        }
        c
    }

    fn pilotis_scan(&self, feet: Vec3, sight: Vec2) -> Option<Vec3> {
        use crate::human::in_air::{pilotis, PILOTIS_BOX_HALF as H, PILOTIS_BOX_Z as Z, PILOTIS_CLEAR_FROM, PILOTIS_CLEAR_TO, PILOTIS_MAX_WIDTH};
        let side = Vec2::new(sight.y, -sight.x);
        let (ni, nj) = ((H.x / BEAM_GRID).round() as i32, (H.y / BEAM_GRID).round() as i32);
        let mut cands: Vec<(f32, Vec3)> = Vec::new();
        for i in -ni..=ni {
            for j in -nj..=nj {
                let q = feet.truncate() + side * (BEAM_GRID * i as f32) + sight * (BEAM_GRID * j as f32);
                if let Some(f) = self.floor_below(q.extend(feet.z + Z.1)).filter(|&f| f >= feet.z + Z.0) {
                    let q = q.extend(f);
                    cands.push(((q - feet).length_squared(), q));
                }
            }
        }
        // nearest first; the (costly) post test only until one passes
        cands.sort_by(|a, b| a.0.total_cmp(&b.0));
        // the last point still on the top `from` stands on, going along `d`
        // (probed out to 0.70 m: a side reaching further makes the top
        // wider than PILOTIS_MAX_WIDTH, which `pilotis` refuses anyway)
        let edge = |from: Vec3, d: Vec2| {
            let on = |e: f32| self.floor_below((from.truncate() + d * e).extend(from.z + 0.17)).is_some_and(|f| (f - from.z).abs() <= 0.12);
            let e = (1..=35).map(|i| i as f32 * 0.02).find(|&e| !on(e))?;
            Some((from.truncate() + d * (e - 0.01)).extend(from.z))
        };
        // the tests of a candidate cheapest first (all must pass): not a
        // wide top, the edges and their widths, then the full post test
        cands.into_iter().find_map(|(_, q)| {
            self.beam_top(q)?;
            let (e0, e1) = (edge(q, -sight)?, edge(q, sight)?);
            if (e0.truncate() - e1.truncate()).length() > PILOTIS_MAX_WIDTH {
                return None;
            }
            let m = (e0 + e1) * 0.5;
            let c = pilotis(feet, [e0, e1, edge(m, side)?, edge(m, -side)?])?;
            self.beam(q).filter(|b| b.axis == Vec2::ZERO)?;
            let over = self.floor_below(c + Vec3::Z * PILOTIS_CLEAR_TO).is_some_and(|f| f > c.z + PILOTIS_CLEAR_FROM);
            (!over).then_some(c)
        })
    }

    /// Walking on a beam: a move mostly along it stays on its centre
    /// line (retail's walk-on-beam); a move across it (or any move on a
    /// post) is left alone, stepping or jumping off.
    pub fn balance(&self, p: Vec3, delta: Vec2) -> Vec2 {
        if delta.length() < 1e-6 {
            return delta;
        }
        balance_on(self.beam(p), delta)
    }
}

/// [`Ground::balance`] with the beam under the feet already looked up.
pub fn balance_on(beam: Option<Beam>, delta: Vec2) -> Vec2 {
    let len = delta.length();
    match beam {
        Some(b) if len >= 1e-6 && b.axis != Vec2::ZERO && delta.dot(b.axis).abs() >= 0.5 * len => {
            // centre line, closing the offset at most at the move's pace
            b.axis * delta.dot(b.axis) + b.centre.clamp_length_max(len)
        }
        _ => delta,
    }
}

/// Tops narrower than this are balanced on (centred), metres.
pub const NARROW: f32 = 0.6;

/// Rise per metre the beam probe still treats as the same floor (about
/// 40 degrees: San Donato's ramps and stair runs).
const SLOPE: f32 = 0.85;
/// Resolution of [`Ground::settle_top`]'s width probes (railings are 5-9 cm).
const SETTLE_STEP: f32 = 0.01;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fall_damage_follows_the_retail_health_settings() {
        assert_eq!(landing(7.99), (0, LandingType::Safe));
        assert_eq!(landing(8.0), (30, LandingType::SmallDamage));
        assert_eq!(landing(12.5), (50, LandingType::HeavyDamage));
        assert_eq!(landing(16.0), (75, LandingType::HeavyDamage));
        assert_eq!(landing(20.0), (200, LandingType::Fatal));
    }

    #[test]
    fn a_launch_lands_on_the_target() {
        let d = Vec3::new(1.0, 2.5, 1.1);
        let t = 0.5;
        let v = launch(d, t);
        let at = v * t - Vec3::Z * (0.5 * GRAVITY * t * t);
        assert!((at.truncate() - d.truncate()).length() < 1e-5);
        assert!((at.z - (d.z + 0.05)).abs() < 1e-5);
        // and comes down there
        assert!(v.z - GRAVITY * t < 0.0);
    }

    /// Retail reach (detection polygon): 1.3 m up out to 3.5 m, 0.8 m up
    /// at 4.7 m, level ground to about 5.5 m, 8 m when 3 m lower, not
    /// beyond 8 m or below 5 m, nothing closer than 0.5 m.
    #[test]
    fn retail_reach() {
        assert_eq!(ceiling(0.5), Some(1.3));
        assert_eq!(ceiling(3.5), Some(1.3));
        assert!((ceiling(4.7).unwrap() - 0.8).abs() < 1e-5);
        let level: f32 = 4.7 + 1.3 * 0.8 / 1.3; // where the 0.8 -> -0.5 edge crosses 0
        assert!((level - 5.5).abs() < 1e-5 && ceiling(level).unwrap().abs() < 1e-5);
        assert!(reachable(2.0, 1.0)); // a railing two metres ahead
        assert!(reachable(1.0, 1.3) && !reachable(1.0, 1.35));
        assert!(reachable(5.4, 0.0) && !reachable(5.6, 0.0));
        assert!(reachable(8.0, -3.0) && !reachable(8.1, -3.0));
        assert!(!reachable(0.4, 0.0) && !reachable(3.0, -5.1));
        assert_eq!(GRAVITY, 9.81);
    }
}
