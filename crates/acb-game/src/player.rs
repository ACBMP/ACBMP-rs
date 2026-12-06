//! A player-driven character: per-tick input -> kills, climbing,
//! locomotion, falls and freerun jumps (`jump.rs`).

use glam::{Mat4, Quat, Vec2, Vec3};

use crate::climb::{Climb, Dir, Outcome};
use crate::ground::Ground;
use crate::human::{self, Air, EdgeStop};
use crate::locomotion::{Gait, Locomotion};
use crate::{jump, kill, rules, Body, Clipset, PlayerInput, Scripted};

/// A character under player control and its movement state.
#[derive(Clone)]
pub struct Player {
    /// The body it drives (`World::bodies`).
    pub body: usize,
    pub pos: Vec3,
    /// Facing: entity +Y is (-sin yaw, cos yaw).
    pub yaw: f32,
    pub loco: Locomotion,
    /// Velocity while airborne, m/s.
    pub vel: Vec3,
    /// Height the current fall started at.
    pub fall_from: f32,
    /// A targeted freerun jump in flight (`jump.rs`).
    pub flight: Option<jump::Flight>,
    pub kill: Option<PlayerKill>,
    pub climb: Option<Climb>,
    /// Walking in to a kill (`rules::approach`).
    pub approach: Option<PlayerApproach>,
    /// `pos` before the last tick, for render interpolation.
    pub prev_pos: Vec3,
    /// Seconds left in which a fall does not grab holds (after a back
    /// eject, so the wall just left is not caught again).
    pub catch_block: f32,
    /// This tick's touchdown after a fall: height (m), damage (% of max
    /// life, retail `HealthSettings`) and landing type (reset every tick;
    /// the match takes the damage off its health, fatal = dead).
    pub landing: Option<(f32, u32, jump::LandingType)>,
    /// In a hiding spot (haystack): the rules' [`rules::Stance::Hidden`]
    /// (set from `hide` while fully inside).
    pub hidden: bool,
    /// Entering, inside or leaving a hiding spot (`hide.rs`).
    pub hide: Option<crate::hide::Hiding>,
    /// Blended in a crowd group ([`rules::blended`], set by the world step).
    pub blended: bool,
    /// Horizontal speed over the last tick, m/s (the rules' running test).
    pub moved: f32,
    /// Retail `HumanInAir` data of the current fall (start height and
    /// landing-test delay, `human::in_air`).
    pub air: Air,
    /// Stopped at a drop (retail `HumanGround` EdgeStop, `human::ground`).
    pub edge: Option<EdgeStop>,
    /// Retail `HumanGround` ObstacleCollision: bumped into a wall that is
    /// neither climbed nor wall-run (human::ground::obstacle).
    pub obstacle: Option<human::Obstacle>,
    /// The Legs button (`PlayerInput::sprint`) over time: the jump gate's
    /// held / pressed-within-0.5 s window (`human::jump`).
    pub legs: human::Legs,
    /// The drop button (`PlayerInput::jump`) last tick: a release on a wall
    /// wants a fresh press, not one still held from what led there.
    pub drop_held: bool,
    /// Time scale of the ground move cycle this tick, set by the match
    /// (`mode::Match::time_scale`: chase boost, Sprint Boost, knives); 1 in
    /// free play.
    pub time_scale: f32,
    /// The Wall Runner perk is equipped (set by the match each tick): wall
    /// runs reach higher (`Ground::wall_run_hold`).
    pub wall_runner: bool,
    /// Riding a lift (`breakers.rs`): its clips, no control, unkillable.
    pub lift: Option<crate::breakers::Ride>,
}

/// Low profile stops at a drop deeper than this instead of walking off
/// (retail brain `SetBreakHard`, [`human::ground::BREAK_HARD_DEPTH`]); the
/// jump button then lowers onto the wall below (`Climb::pulldown`) or steps
/// off. Shallower drops are walked off (a 1 m hop out, retail FallOffEdge).
pub const LEDGE_STOP: f32 = human::ground::BREAK_HARD_DEPTH;

impl Player {
    pub fn new(body: usize, pos: Vec3, yaw: f32, loco: Locomotion) -> Player {
        Player { body, pos, yaw, loco, vel: Vec3::ZERO, fall_from: pos.z, flight: None, kill: None, climb: None, approach: None, prev_pos: pos, catch_block: 0.0, landing: None, hidden: false, hide: None, blended: false, moved: 0.0, air: Air { respawn: true, ..Air::start(pos.z, Some(0.0)) }, edge: None, obstacle: None, legs: human::Legs::default(), drop_held: false, time_scale: 1.0, wall_runner: false, lift: None }
    }

    pub fn entity(&self) -> Mat4 {
        Mat4::from_rotation_translation(Quat::from_rotation_z(self.yaw), self.pos)
    }

    /// On the ground in control: no kill, climb, hiding spot, flight or
    /// lift ride, and not on a beam.
    pub fn free_on_ground(&self) -> bool {
        self.lift.is_none()
            && self.kill.is_none()
            && self.approach.is_none()
            && self.climb.is_none()
            && self.hide.is_none()
            && self.flight.is_none()
            && !self.loco.airborne()
            && !self.loco.on_beam()
    }

    /// Lets go of a hold that is no longer there (a platform fell): into
    /// a fall from the pose shown.
    pub fn lose_hold(&mut self, pose: crate::Pose) {
        self.climb = None;
        self.loco.resume(pose);
        self.loco.start_fall();
        self.vel = Vec3::ZERO;
        self.fall_from = self.pos.z;
        self.air = Air::start(self.pos.z, Some(0.0));
        self.catch_block = RELEASE_NO_CATCH;
    }

    /// Position between the last two ticks (`alpha` 0 = previous, 1 = last).
    pub fn pos_at(&self, alpha: f32) -> Vec3 {
        if alpha >= 1.0 {
            self.pos
        } else {
            self.prev_pos.lerp(self.pos, alpha)
        }
    }
}

impl Player {
    /// `ACBMP_TRACE=csv` state column: (our state, nearest retail Human* state or "").
    /// The full mapping table is left to tasks A2/B2 (findings/human-states.md).
    pub fn trace_state(&self) -> (&'static str, &'static str) {
        if self.kill.is_some() {
            ("kill", "")
        } else if self.lift.is_some() {
            ("lift", "HumanElevator")
        } else if self.hide.as_ref().is_some_and(|h| h.seated()) {
            ("sit", "")
        } else if self.hide.is_some() {
            ("hide", "HumanHayStack")
        } else if self.climb.as_ref().is_some_and(|c| c.swinging()) {
            ("swing", "HumanLedge")
        } else if let Some(c) = &self.climb {
            ("climb", c.retail_context())
        } else if self.flight.is_some() || self.loco.airborne() {
            ("air", "HumanInAir")
        } else if self.loco.on_beam() {
            ("beam", "HumanNarrowObject")
        } else {
            ("ground", "HumanGround")
        }
    }

    /// The player as the rules see it.
    pub fn actor(&self) -> rules::Actor {
        let stance = if self.kill.is_some() {
            rules::Stance::Down
        } else if self.lift.is_some() {
            rules::Stance::Lift
        } else if self.climb.is_some() {
            rules::Stance::Climb
        } else if self.loco.airborne() || self.flight.is_some() {
            rules::Stance::Air
        } else if self.hidden {
            rules::Stance::Hidden
        } else if self.hide.as_ref().is_some_and(|h| h.seated()) {
            rules::Stance::Seated
        } else {
            rules::Stance::Ground
        };
        rules::Actor { pos: self.pos, yaw: self.yaw, stance, speed: self.moved }
    }
}

/// A non-player body as the rules see it (crowd NPCs walk the ground;
/// one playing a scripted clip is being killed or stunned).
pub fn body_actor(b: &Body) -> rules::Actor {
    let (_, rot, pos) = b.entity.to_scale_rotation_translation();
    let yaw = rot.to_euler(glam::EulerRot::ZXY).0;
    let stance = if b.scripted.is_some() { rules::Stance::Down } else { rules::Stance::Ground };
    rules::Actor { pos, yaw, stance, speed: 0.0 }
}

/// Body `b` as player-side rules see it: `past` (a player's actor from
/// the lag-compensation history) when given, else its present placement
/// with the player's `stance`; anyone being killed or stunned now is
/// [`rules::Stance::Down`] either way.
pub fn seen_actor(b: &Body, past: Option<&rules::Actor>, stance: Option<rules::Stance>) -> rules::Actor {
    let mut a = match past {
        Some(a) => *a,
        None => {
            let mut a = body_actor(b);
            if let Some(s) = stance {
                a.stance = s;
            }
            a
        }
    };
    if b.scripted.is_some() {
        a.stance = rules::Stance::Down;
    }
    a
}

/// A walk-in towards a kill's start point.
#[derive(Clone)]
pub struct PlayerApproach {
    /// Victim body.
    pub victim: usize,
    /// Seconds since it began.
    pub t: f32,
}

/// The kill set ([`kill::WALK`], ...) for a granted situation.
pub fn kill_kind(situation: rules::Situation, act: rules::Act) -> usize {
    use rules::Situation as S;
    match (act, situation) {
        (rules::Act::Stun, _) => kill::STUN,
        (_, S::Ground2Ground) => kill::WALK,
        (_, S::Run2Ground) => kill::RUN,
        (_, S::AirDrop2Ground) => kill::AIR,
        (_, S::Drop2Ground) => kill::DROP,
        (_, S::Ground2Haystack) => kill::TO_HAY,
        (_, S::Haystack2Ground) => kill::HAY_GRAB,
        (_, S::Ground2Bench) => kill::TO_BENCH,
        (_, S::Bench2Ground) => kill::FROM_BENCH,
    }
}

/// Gravity of the closing leap of air and drop kills, m/s^2.
const LEAP_GRAVITY: f32 = 9.81;

/// Start the paired kill (or stun) of body `vi` with set `kind`: the
/// victim plays its clip in the shared frame, the player blends into the
/// assassin's. Kinds that start away from the clip's start point (run,
/// air, drop, haystack) first close the gap: the player leaps (air, drop:
/// ballistic) or lunges there during a lead time while the victim holds
/// its clip's first frame.
#[allow(clippy::too_many_arguments)]
fn start_paired(p: &mut Player, bodies: &mut [Body], kills: &kill::KillClips, idle: &acb_anim::pose::Clip, vi: usize, kind: usize, dies: bool, time: f32) {
    let victim = body_actor(&bodies[vi]);
    let stun = kind == kill::STUN;
    // a kill plays in the victim's frame; a stun in the player's, with the
    // victim's frame ahead of it
    let plan = if stun {
        let side = kill::STUN + kill::side(p.pos, victim.pos, victim.yaw);
        let (at, yaw) = rules::stun_placement(&p.actor(), kill::STUN_SPACING);
        Some((side, p.entity(), Mat4::from_rotation_translation(Quat::from_rotation_z(yaw), at)))
    } else {
        kills.plan(kind, p.pos, victim.pos, victim.yaw).map(|(side, frame)| (side, frame, frame))
    };
    let Some((side, frame, victim_frame)) = plan else { return };
    let lead = if matches!(kind, kill::WALK | kill::STUN) {
        None
    } else {
        let (goal, goal_yaw) = kills.start_point(side, frame, idle);
        let gap = (goal - p.pos).truncate().length();
        let drop = (p.pos.z - goal.z).max(0.0);
        let leap = matches!(kind, kill::AIR | kill::DROP);
        let t = if leap {
            (2.0 * drop / LEAP_GRAVITY).sqrt().max(gap / 8.0).clamp(0.2, 1.0)
        } else {
            (gap / p.moved.max(rules::RUN_SPEED)).clamp(0.1, 0.4)
        };
        let t = (t * crate::TICK_HZ as f32).round() / crate::TICK_HZ as f32;
        Some(Lead { time: t, from: p.pos, from_yaw: p.yaw, to: goal, to_yaw: goal_yaw, leap })
    };
    if crate::trace() {
        eprintln!(
            "kill: start set {side} body {vi} at {:.2} {:.2} {:.2} victim d {:.2} lead {:.2}",
            p.pos.x,
            p.pos.y,
            p.pos.z,
            (victim.pos - p.pos).truncate().length(),
            lead.as_ref().map_or(0.0, |l| l.time)
        );
    }
    let v = &mut bodies[vi];
    v.agent = None;
    let start = time + lead.as_ref().map_or(0.0, |l| l.time);
    v.scripted = Some(Scripted { clip: kills.sets[side].1.clone(), frame: victim_frame, start, dies });
    let from_pose = p.loco.last_pose().clone();
    p.flight = None;
    p.climb = None;
    p.hidden = false;
    p.hide = None;
    p.vel = Vec3::ZERO;
    p.kill = Some(PlayerKill { side, frame, t: 0.0, from_pose, from_world: p.entity(), lead });
}

/// The closing move before a kill clip starts.
#[derive(Clone)]
pub struct Lead {
    /// Seconds (whole ticks).
    pub time: f32,
    from: Vec3,
    from_yaw: f32,
    to: Vec3,
    to_yaw: f32,
    /// Ballistic (air and drop kills) rather than a straight lunge.
    leap: bool,
}

impl Lead {
    /// Position and yaw at `t` seconds in.
    fn at(&self, t: f32) -> (Vec3, f32) {
        let s = (t / self.time).clamp(0.0, 1.0);
        let mut pos = self.from.lerp(self.to, s);
        if self.leap {
            let tt = t.clamp(0.0, self.time);
            let v0 = (self.to.z - self.from.z + 0.5 * LEAP_GRAVITY * self.time * self.time) / self.time;
            pos.z = self.from.z + v0 * tt - 0.5 * LEAP_GRAVITY * tt * tt;
        }
        let dy = (self.to_yaw - self.from_yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
        (pos, self.from_yaw + dy * s)
    }
}

/// The player's kill in progress.
#[derive(Clone)]
pub struct PlayerKill {
    side: usize,
    frame: Mat4,
    t: f32,
    /// Pose and placement it blends in from.
    from_pose: Vec<(Vec3, Quat)>,
    from_world: Mat4,
    /// Closing move first (run, air, drop, haystack kills).
    lead: Option<Lead>,
}

impl PlayerKill {
    /// Index into [`kill::KillClips::sets`].
    pub fn set(&self) -> usize {
        self.side
    }
}

/// Blend-in time of a kill from wherever the player was.
const KILL_BLEND: f32 = 0.25;

/// How close the player gets to other people, metres: two retail body
/// capsules side by side.
const PERSONAL: f32 = 2.0 * crate::ground::BODY_RADIUS;

/// Seconds a back eject keeps the fall from grabbing holds: the length of
/// retail's untargeted push-off (`xx_h_rebound_footl_tr_fall`, 0.467 s).
const EJECT_NO_CATCH: f32 = 0.467;

/// Seconds a release with the drop button keeps the fall from grabbing
/// anything: the rest of the fall, cleared on the ground (ours; the button
/// means down, not down to the next hold).
const RELEASE_NO_CATCH: f32 = 30.0;

/// Flat speed from which a leap running up against a top edge lands on its
/// feet behind it rather than hanging from it, m/s (ours: the user's
/// playtest; a walk off an edge or a plain drop still grabs on).
const FEET_ON_TOP_SPEED: f32 = 2.5;

/// How far a withheld move tests the wanted direction, metres.
const STALL_PROBE: f32 = 0.05;

/// One tick of player control: kills, climbing, locomotion (input -> gait
/// and facing, clip-driven pose and root motion with wall sliding, floor
/// snapping, falls and jumps), then the body's pose and placement.
pub(crate) fn drive(
    p: &mut Player,
    bodies: &mut [Body],
    clipset: &Clipset,
    ground: Option<&Ground>,
    input: &PlayerInput,
    rules: &rules::Rules,
    relation: &dyn Fn(usize) -> rules::Relation,
    seen: &dyn Fn(usize, &Body) -> rules::Actor,
    time: f32,
    dt: f32,
) {
    let Some(clips) = &clipset.loco else { return };
    if bodies.is_empty() {
        return;
    }
    let me = p.body;
    // the Legs button ticks in every state, so a press made while landing
    // or climbing still counts for 0.5 s (retail ButtonJustPressedWithDelay)
    p.legs.tick(input.sprint, dt);
    let drop_press = input.jump && !p.drop_held;
    p.drop_held = input.jump;
    let c = bodies[me].character.clone();
    let sk = &c.skeleton;
    // being killed or stunned: the victim clip, no control; a stun (or a
    // free-play kill) gets up at its end
    if let Some(sc) = &bodies[me].scripted {
        let ct = (time - sc.start).clamp(0.0, sc.clip.length);
        let pose = sc.clip.sample(sk, ct);
        let world = sc.frame * sc.clip.root_motion(ct);
        let ended = time - sc.start >= sc.clip.length;
        let free = ended && !sc.dies;
        let neutral = clips.idle();
        let neutral = kill::reference(neutral, 0.0).unwrap_or((Vec3::Z * 0.96, 66f32.to_radians()));
        if let Some((rp, ry)) = kill::reference(&sc.clip, ct) {
            let (pos, yaw) = kill::reroot(sc.frame, rp, ry, neutral);
            p.pos = pos.with_z(sc.frame.w_axis.z);
            p.yaw = crate::locomotion::norm_yaw(yaw);
        }
        p.kill = None;
        p.approach = None;
        p.climb = None;
        p.flight = None;
        p.hide = None;
        p.lift = None;
        p.hidden = false;
        p.vel = Vec3::ZERO;
        if free {
            bodies[me].scripted = None;
            p.loco.resume(pose.clone());
        }
        bodies[me].show(world, pose);
        return;
    }
    // riding a lift: its clips, no control, then in the air over the roof
    if let (Some(r), Some(lift)) = (&mut p.lift, &clipset.lifts) {
        let (pose, world, pos, yaw, out) = r.update(lift, sk, dt);
        p.pos = pos;
        p.yaw = crate::locomotion::norm_yaw(yaw);
        p.vel = Vec3::ZERO;
        p.approach = None;
        if out {
            if crate::trace() {
                eprintln!("lift: off at {:.2} {:.2} {:.2}", p.pos.x, p.pos.y, p.pos.z);
            }
            p.lift = None;
            p.loco.resume(pose.clone());
            p.loco.start_fall();
            p.fall_from = p.pos.z;
            p.air = Air::start(p.pos.z, Some(0.0));
        }
        bodies[me].show(world, pose);
        return;
    }
    // E: kill, Q: stun the nearest valid victim (rules.rs decides who and
    // from where); a walking kill walks in to the kill's start point first
    let mut input = *input;
    if (input.kill || input.stun) && p.kill.is_none() && p.approach.is_none() {
        if let Some(kills) = &clipset.kills {
            let act = if input.stun { rules::Act::Stun } else { rules::Act::Kill };
            let me_actor = p.actor();
            let candidates = bodies
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != me)
                .map(|(i, b)| (i, seen(i, b), relation(i)));
            match rules::best_victim(act, &me_actor, candidates, rules, kills.spacing()) {
                Some((vi, grant)) => {
                    if crate::trace() {
                        eprintln!("kill: {act:?} body {vi} granted {grant:?}");
                    }
                    if grant.approach {
                        p.approach = Some(PlayerApproach { victim: vi, t: 0.0 });
                    } else {
                        let kind = kill_kind(grant.situation, act);
                        start_paired(p, bodies, kills, clips.idle(), vi, kind, act == rules::Act::Kill && !rules.free_play, time);
                    }
                }
                None if crate::trace() => {
                    // why the nearest one was refused
                    let why = bodies
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i != me)
                        .map(|(i, b)| (i, seen(i, b)))
                        .min_by(|a, b| a.1.pos.distance(p.pos).total_cmp(&b.1.pos.distance(p.pos)))
                        .map(|(i, v)| (i, rules::check(act, &me_actor, &v, relation(i), rules, kills.spacing())));
                    eprintln!("kill: {act:?} refused, nearest {why:?}");
                }
                None => {}
            }
        }
    }
    // the walk-in: steer the locomotion at the kill's start point
    if let (Some(ap), Some(kills)) = (&mut p.approach, &clipset.kills) {
        ap.t += dt;
        let vi = ap.victim;
        let victim = body_actor(&bodies[vi]);
        let goal = kills.plan(kill::WALK, p.pos, victim.pos, victim.yaw).map(|(side, frame)| kills.start_point(side, frame, clips.idle()));
        let step = match goal {
            Some(_) if bodies[vi].scripted.is_some() || victim.stance != rules::Stance::Ground => rules::Approach::Abort,
            // the contract went away during the walk-in
            Some(_) if !matches!(relation(vi), rules::Relation::Target | rules::Relation::Mutual) && !(relation(vi) == rules::Relation::Npc && (rules.allow_killing_npcs || rules.free_play)) => rules::Approach::Abort,
            Some((goal, _)) => rules::approach(p.pos, goal, victim.pos, ap.t, kills.spacing() + rules::DIST_GAP),
            None => rules::Approach::Abort,
        };
        if crate::trace() {
            let g = goal.map(|g| g.0).unwrap_or_default();
            eprintln!(
                "kill: approach t {:.3} pos {:.2} {:.2} goal {:.2} {:.2} victim d {:.2} -> {step:?}",
                ap.t,
                p.pos.x,
                p.pos.y,
                g.x,
                g.y,
                (victim.pos - p.pos).truncate().length()
            );
        }
        match step {
            rules::Approach::Move { heading, run, .. } => {
                input = PlayerInput { forward: true, cam_yaw: heading, run, ..PlayerInput::default() };
            }
            rules::Approach::Arrived => {
                p.approach = None;
                start_paired(p, bodies, kills, clips.idle(), vi, kill::WALK, !rules.free_play, time);
            }
            rules::Approach::Abort => p.approach = None,
        }
    }
    let input = &input;
    if let (Some(kill), Some(kills)) = (&mut p.kill, &clipset.kills) {
        let clip = &kills.sets[kill.side].0;
        kill.t += dt;
        let lead_time = kill.lead.as_ref().map_or(0.0, |l| l.time);
        if let Some(lead) = kill.lead.as_ref().filter(|l| kill.t < l.time - 1e-4) {
            // closing in: pose eases into the clip's first frame
            let (pos, yaw) = lead.at(kill.t);
            p.pos = pos;
            p.yaw = crate::locomotion::norm_yaw(yaw);
            let mut pose = kill.from_pose.clone();
            acb_anim::pose::blend(&mut pose, &clip.sample(sk, 0.0), (kill.t / lead.time).min(1.0));
            bodies[me].show(p.entity(), pose);
            return;
        }
        let ct = kill.t - lead_time;
        let t = ct.min(clip.length);
        let mut pose = clip.sample(sk, t);
        let w = if kill.lead.is_some() { 1.0 } else { (kill.t / KILL_BLEND).min(1.0) };
        if w < 1.0 {
            let mut from = kill.from_pose.clone();
            acb_anim::pose::blend(&mut from, &pose, w);
            pose = from;
        }
        // the camera follows the pelvis; the hand-off re-roots there
        let neutral = kill::reference(clips.idle(), 0.0).unwrap_or((Vec3::Z * 0.96, 66f32.to_radians()));
        if let Some((rp, ry)) = kill::reference(clip, t) {
            let (pos, yaw) = kill::reroot(kill.frame, rp, ry, neutral);
            p.pos = pos.with_z(kill.frame.w_axis.z);
            p.yaw = crate::locomotion::norm_yaw(yaw);
        }
        let mut world = kill.frame * clip.root_motion(t);
        if w < 1.0 {
            let (_, r0, t0) = kill.from_world.to_scale_rotation_translation();
            let (_, r1, t1) = world.to_scale_rotation_translation();
            world = Mat4::from_rotation_translation(r0.slerp(r1, w), t0.lerp(t1, w));
        }
        if ct >= clip.length {
            p.kill = None;
            p.loco.resume(pose.clone());
        }
        bodies[me].show(world, pose);
        return;
    }
    // in a hiding spot: its clips, any move input leaves
    if let (Some(h), Some(hide)) = (&mut p.hide, &clipset.hide) {
        let fwd = Vec2::new(input.cam_yaw.cos(), input.cam_yaw.sin());
        let right = Vec2::new(fwd.y, -fwd.x);
        let mut dir = Vec2::ZERO;
        if input.forward { dir += fwd; }
        if input.back { dir -= fwd; }
        if input.right { dir += right; }
        if input.left { dir -= right; }
        let leave = (dir != Vec2::ZERO).then(|| dir.normalize());
        let (pose, world, pos, yaw, out) = h.update(hide, sk, leave, dt);
        p.pos = pos;
        p.yaw = yaw;
        p.hidden = h.hidden();
        p.vel = Vec3::ZERO;
        if out {
            if crate::trace() {
                eprintln!("hide: out of spot {} at {:.2} {:.2} {:.2}", h.spot, p.pos.x, p.pos.y, p.pos.z);
            }
            p.hide = None;
            p.hidden = false;
            p.fall_from = p.pos.z;
            p.loco.resume(pose.clone());
        }
        bodies[me].show(world, pose);
        return;
    }
    // on a wall: climb
    if let (Some(cl), Some(cc), Some(ground)) = (&mut p.climb, &clipset.climbs, ground) {
        let want = if input.forward {
            Some(Dir::Up)
        } else if input.back {
            Some(Dir::Down)
        } else if input.left {
            Some(Dir::Left)
        } else if input.right {
            Some(Dir::Right)
        } else {
            None
        };
        let (pose, outcome) = cl.update(cc, sk, ground, want, input.jump, drop_press, input.high(), dt);
        p.pos = cl.pos;
        p.yaw = crate::locomotion::norm_yaw(cl.yaw);
        if crate::trace() && (time * 4.0).floor() != ((time - dt) * 4.0).floor() {
            eprintln!("t {:.2} pos {:.2} {:.2} {:.2} yaw {:.0} {}", time, p.pos.x, p.pos.y, p.pos.z, p.yaw.to_degrees(), cl.describe());
        }
        match outcome {
            Outcome::Climbing => {}
            Outcome::Stand(pos, yaw) => {
                p.climb = None;
                p.pos = pos;
                p.yaw = crate::locomotion::norm_yaw(yaw);
                p.vel = Vec3::ZERO;
                p.loco.resume(pose.clone());
            }
            Outcome::Drop(v) => {
                p.climb = None;
                p.loco.resume(pose.clone());
                p.loco.start_fall();
                p.vel = v;
                p.fall_from = p.pos.z;
                p.air = Air::start(p.pos.z, Some(0.0));
                // not the hold just let go of
                p.catch_block = EJECT_NO_CATCH;
            }
            Outcome::WallRunEnd(v) => {
                p.climb = None;
                p.loco.resume(pose.clone());
                let away = v.truncate().normalize_or_zero();
                if crate::trace() {
                    eprintln!("wall run end at {:.2?} away {:.2?}: edge behind {:?}", p.pos.to_array(), away.to_array(), ground.overhead_behind(p.pos, away).map(|h| h.1));
                }
                if let Some((target, flight, _)) = jump::wall_run_back(ground, clips, p.pos, away) {
                    jump::take_off(p, clips, sk, target, flight, "off the wall run to the edge behind");
                } else {
                    p.loco.start_fall();
                    p.vel = v;
                    p.fall_from = p.pos.z;
                    p.air = Air::start(p.pos.z, Some(0.0));
                    p.catch_block = EJECT_NO_CATCH;
                }
            }
            Outcome::Release(v) => {
                p.climb = None;
                p.loco.resume(pose.clone());
                p.loco.start_fall();
                p.vel = v;
                p.fall_from = p.pos.z;
                p.air = Air::start(p.pos.z, Some(0.0));
                p.catch_block = RELEASE_NO_CATCH;
            }
            Outcome::SwingJump(dir) => {
                p.climb = None;
                p.loco.resume(pose.clone());
                p.catch_block = EJECT_NO_CATCH;
                match jump::target(ground, clips, p.pos, dir, true) {
                    Some((target, flight, _)) => jump::take_off(p, clips, sk, target, flight, "off a swing"),
                    None => jump::leap(p, clips, sk, human::ledge::farthest(p.pos, dir)),
                }
            }
            Outcome::Eject(away) => {
                // retail rebound (`HumanLedge::ProcessReboundTransition`
                // 00d8d890 -> `Human::DoTargetedJumpOrFarthestJump`): a
                // targeted jump to the best jump target along `away` (ours:
                // the freerun gap search, a hang beating a floor more than
                // 1.75 m lower), else to the farthest foothold 8 m out and
                // 3 m down (`human::ledge::farthest`), flown like a fall
                // off an edge
                p.climb = None;
                p.loco.resume(pose.clone());
                p.catch_block = EJECT_NO_CATCH;
                let floor = jump::target(ground, clips, p.pos, away, true);
                let low = |t: &(Vec3, jump::Flight, bool)| t.0.z < p.pos.z - 1.75;
                let to = if floor.as_ref().is_none_or(low) { jump::hang_target(ground, clips, p.pos, away).or(floor) } else { floor };
                match to {
                    Some((target, flight, _)) => {
                        let why = if flight.grab.is_some() { "rebound to a hang" } else { "rebound" };
                        jump::take_off(p, clips, sk, target, flight, why);
                    }
                    None => {
                        let target = human::ledge::farthest(p.pos, away);
                        jump::fall_off(p, clips, sk, away * crate::climb::EJECT_SPEED, target);
                        p.air.delay = Some(EJECT_NO_CATCH);
                    }
                }
            }
        }
        bodies[me].show(p.entity(), pose);
        return;
    }
    let fwd = Vec2::new(input.cam_yaw.cos(), input.cam_yaw.sin());
    let right = Vec2::new(fwd.y, -fwd.x);
    let mut dir = Vec2::ZERO;
    if input.forward { dir += fwd; }
    if input.back { dir -= fwd; }
    if input.right { dir += right; }
    if input.left { dir -= right; }
    let gait = if input.sprint {
        Gait::Sprint
    } else if input.run {
        Gait::Run
    } else {
        Gait::Walk
    };
    // into a hiding spot: running into one, or falling onto it (not during
    // a targeted jump: it lands first, else the flight resumes after the
    // exit), or a jump aimed into one crossing it (retail leap of faith)
    // the respawn drop ends on the ground (any later air state is a new one)
    if !p.loco.airborne() && p.flight.is_none() {
        p.air.respawn = false;
        p.catch_block = 0.0;
    }
    let leap = match (&clipset.hide, &p.flight) {
        (Some(hide), Some(f)) => crate::hide::deep_target(&hide.spots, f.target).filter(|&i| {
            let (next, _) = f.clone().step(dt);
            crate::hide::leap_entry(&hide.spots, i, f.target, p.pos, next)
        }),
        _ => None,
    };
    if let (Some(hide), true) = (&clipset.hide, p.flight.is_none() || leap.is_some()) {
        let air = p.loco.airborne() || leap.is_some();
        let high = input.high();
        let facing = Vec2::new(-p.yaw.sin(), p.yaw.cos());
        // retail InAir order (human::in_air::ORDER): a hold in reach is
        // grabbed (below, in the fall) before a haystack is entered; no
        // haystack during a respawn drop or while the ignore timer runs
        // (CheckForHayStacks 01319100; ours never arms the timer)
        let grasp = air && ground.is_some_and(|g| air_grasp(p, g, clipset).is_some());
        let vetoed = air && !human::haystack::air_check_allowed(time, None, p.air.respawn);
        let entry = if leap.is_some() {
            leap
        } else if grasp || vetoed {
            None
        } else {
            crate::hide::entry(&hide.spots, p.pos, dir.normalize_or_zero(), facing, air)
        };
        if let Some(i) = entry {
            p.flight = None;
            if crate::trace() {
                eprintln!("hide: enter spot {i} from {:.2} {:.2} {:.2}{}", p.pos.x, p.pos.y, p.pos.z, if air { " (air)" } else { "" });
            }
            let pose = p.loco.last_pose().clone();
            p.hide = Some(crate::hide::Hiding::enter(hide, i, p.pos, p.yaw, air, pose.clone(), bodies[me].world));
            p.loco.resume(pose);
            p.vel = Vec3::ZERO;
            p.approach = None;
            p.fall_from = p.pos.z;
            let input = PlayerInput { kill: false, stun: false, ..*input };
            return drive(p, bodies, clipset, ground, &input, rules, relation, seen, time, 0.0);
        }
        // onto a bench seat: the jump button at low profile next to one
        let seat = if input.jump && !high && !air && hide.clips.sit.is_some() { crate::hide::seat(&hide.spots, p.pos) } else { None };
        if let Some(i) = seat {
            if crate::trace() {
                eprintln!("hide: sit on seat {i} from {:.2} {:.2} {:.2}", p.pos.x, p.pos.y, p.pos.z);
            }
            let pose = p.loco.last_pose().clone();
            p.hide = Some(crate::hide::Hiding::sit(hide, i, p.yaw, pose.clone(), bodies[me].world));
            p.loco.resume(pose);
            p.vel = Vec3::ZERO;
            p.approach = None;
            p.fall_from = p.pos.z;
            let input = PlayerInput { kill: false, stun: false, jump: false, ..*input };
            return drive(p, bodies, clipset, ground, &input, rules, relation, seen, time, 0.0);
        }
    }
    // balancing on a beam (railing, narrow wall top): beam clip set, moves
    // kept on its centre line, no climb entry
    let beam = match ground {
        Some(g) if p.flight.is_none() && !p.loco.airborne() => g.beam(p.pos),
        _ => None,
    };
    p.loco.set_beam(clips, sk, beam.is_some());
    // retail plays the whole action faster (ActionComponent::SetTimeScale),
    // so the cycle's root motion and its pose speed up together
    let loco_dt = if p.flight.is_none() && !p.loco.airborne() { dt * p.time_scale } else { dt };
    let step = p.loco.update(clips, sk, dir.normalize_or_zero(), gait, &mut p.yaw, loco_dt);
    let delta = step.delta;
    if let Some(ground) = ground {
        if let Some(f) = &mut p.flight {
            // a targeted jump: on its path, down on the target
            let (at, done) = f.step(dt);
            p.pos = at;
            if done {
                if crate::trace() {
                    eprintln!("landed at {:.2?} after {:.3} s", at.to_array(), f.t);
                }
                let grab = f.grab;
                p.flight = None;
                // a jump to a hang: grab the targeted hold
                if let Some((hold, q)) = grab.filter(|_| clipset.climbs.is_some()) {
                    let stance = ground.hang_stance(q, hold.wall);
                    p.climb = Some(Climb::catch(hold, stance, p.pos, p.loco.last_pose().clone()));
                    p.loco.resume(p.loco.last_pose().clone());
                    p.vel = Vec3::ZERO;
                    if crate::trace() {
                        eprintln!("climb: targeted ledge grab at {:.2?}", q.to_array());
                    }
                    return;
                }
                // retail CheckForTargetedLedgeGrab (0131c1e4) arrival on a
                // beam foothold (0x100): NarrowObject, entry type 8 (ours:
                // the beam clip set, the target already settled on its
                // centre line; no beam landing clip)
                let on_beam = ground.beam(at).is_some();
                if on_beam && crate::trace() {
                    eprintln!("air: targeted beam landing at {:.2?} ({:?})", at.to_array(), human::in_air::arrival(human::in_air::FOOTHOLD_BEAM));
                }
                p.loco.set_beam(clips, sk, on_beam);
                p.loco.land(0.0, dir != Vec2::ZERO);
            }
        } else if p.loco.airborne() {
            p.obstacle = None;
            // a targeted jump into the open homes onto its target
            if let Some(t) = p.air.home {
                let v = human::in_air::home(p.pos, p.vel, t, dt);
                p.vel.x = v.x;
                p.vel.y = v.y;
            }
            p.vel.z -= jump::GRAVITY * dt;
            p.catch_block = (p.catch_block - dt).max(0.0);
            // fall height counts from the highest point (retail
            // ComputeFallHeight: InAirData start/peak z - z)
            p.fall_from = p.fall_from.max(p.pos.z);
            p.air.tick(dt);
            // a leap running up against a top edge: on the feet behind it
            // and running on, however far under the edge it arrives (ours:
            // the user's playtest; before the wall turns it round below)
            let sight = Vec2::new(-p.yaw.sin(), p.yaw.cos());
            if p.catch_block <= 0.0 && p.vel.truncate().length() >= FEET_ON_TOP_SPEED {
                let top = ground.top_hold(p.pos, sight, human::in_air::GRASP_PROBE);
                if let Some((target, flight, _)) = top.and_then(|(h, q)| jump::feet_on_top(ground, clips, p.pos, &h, q)) {
                    jump::take_off(p, clips, sk, target, flight, "onto a top");
                    return;
                }
            }
            // falling past a hold: grab it (retail DefaultGrasp: the first
            // 2 m of a fall, not right after letting go)
            if let Some(hold) = air_grasp(p, ground, clipset) {
                let stance = ground.hang_stance(hold.nearest(p.pos), hold.wall);
                p.climb = Some(Climb::catch(hold, stance, p.pos, p.loco.last_pose().clone()));
                p.loco.resume(p.loco.last_pose().clone());
                p.vel = Vec3::ZERO;
                return;
            }
            // a beam in reach of a short fall: onto it (retail DefaultGrasp
            // -> GetBeamAnchor 0130fb08 -> InAir.NarrowObject; ours lands on
            // its centre line in the beam clip set, no entry clip)
            // a post top first (retail CheckForPilotis 00d1109a, before
            // GetBeamAnchor; ours snaps onto its centre, no Pilotis state)
            let beam = if p.vel.z <= 0.0 && human::in_air::grasp_allowed(p.fall_from - p.pos.z, p.catch_block) {
                let post = ground.pilotis(p.pos, sight).filter(|c| human::in_air::beam_catch_allowed(p.air.start_z, c.z));
                if let (Some(c), true) = (post, crate::trace()) {
                    eprintln!("air: pilotis at {:.2?}", c.to_array());
                }
                post.and_then(|c| ground.beam(c).map(|b| (c, b)))
                    .or_else(|| ground.beam_anchor(p.pos, sight).filter(|(a, _)| human::in_air::beam_catch_allowed(p.air.start_z, a.z)))
            } else {
                None
            };
            let (mut at, wall) = ground.slide_hit(p.pos, p.vel.truncate() * dt);
            // retail TurnOnWall (WallReception, 01315f90): running face
            // first into a wall in the air turns the back to it and drops
            // down it (ours: no reception clip, the fall pose stays)
            let facing = Vec2::new(-p.yaw.sin(), p.yaw.cos());
            if let Some(n) = wall {
                if p.air.wall(human::in_air::wall_reception(n, p.vel, facing, p.air.time)) {
                    if crate::trace() {
                        eprintln!("air: turn on wall at {:.2} {:.2} {:.2} after {:.2} s", p.pos.x, p.pos.y, p.pos.z, p.air.time);
                    }
                    p.yaw = (-n.x).atan2(n.y);
                    p.vel.x = 0.0;
                    p.vel.y = 0.0;
                    p.air.home = None;
                }
            }
            // retail InAir -> StepOff (00cef704): falling onto a surface
            // whose collision material forbids standing pushes off it,
            // 0.4 m out along the mean contact normal and 0.4 m up over
            // 0.2 s (00d129e8; ours as a velocity, then the fall goes on)
            let contacts = if beam.is_none() && p.vel.z <= 0.0 { ground.step_contacts(at) } else { Vec::new() };
            let step_off = !contacts.is_empty()
                && human::in_air::step_off(&contacts, || ground.floor_below(at).map_or(f32::INFINITY, |f| at.z - f));
            let z = p.pos.z + p.vel.z * dt;
            match ground.floor_hit(at + Vec3::Z * 0.1) {
                _ if step_off => {
                    let d = human::in_air::step_off_dir(&contacts);
                    let t = human::in_air::STEP_OFF_TIME;
                    p.vel = (d * human::in_air::STEP_OFF_PUSH / t).extend(human::in_air::STEP_OFF_RISE / t);
                    if crate::trace() {
                        eprintln!("air: step off at {:.2?} dir {:.2?}", at.to_array(), d.to_array());
                    }
                }
                _ if let Some((a, _)) = beam => {
                    at = a;
                    p.vel = Vec3::ZERO;
                    p.loco.set_beam(clips, sk, true);
                    let height = p.fall_from - a.z;
                    let (damage, kind) = jump::landing(height);
                    if crate::trace() {
                        eprintln!("air: onto beam at {:.2?} from {:.2?}, fall {height:.2} m", a.to_array(), p.pos.to_array());
                    }
                    p.landing = Some((height, damage, kind));
                    p.loco.land(height, dir != Vec2::ZERO);
                }
                // retail TestGroundCollision: near the start height the
                // landing waits for the landing-test delay (stand on it)
                Some((f, _)) if f >= z && !p.air.landing_allowed(f) => {
                    at.z = f;
                    p.vel.z = 0.0;
                }
                Some((f, n)) if f >= z => {
                    // our floors are <= 53 deg, so ground or slope; retail
                    // slides on a slope, ours lands (human::in_air::Contact)
                    if crate::trace() && human::in_air::classify(n) != Some(human::Contact::Ground) {
                        eprintln!("land: contact {:?} ({:.0} deg)", human::in_air::classify(n), n.z.clamp(-1.0, 1.0).acos().to_degrees());
                    }
                    at.z = f;
                    p.vel = Vec3::ZERO;
                    p.loco.set_beam(clips, sk, ground.beam(at).is_some());
                    let height = p.fall_from - f;
                    let (damage, kind) = jump::landing(height);
                    if crate::trace() {
                        eprintln!("land: fall {height:.2} m {kind:?} damage {damage}% at {:.2?}", at.to_array());
                    }
                    p.landing = Some((height, damage, kind));
                    p.loco.land(height, dir != Vec2::ZERO);
                }
                _ => at.z = z,
            }
            p.pos = at;
        } else {
            let fwd = Vec2::new(-p.yaw.sin(), p.yaw.cos());
            let push = dir.normalize_or_zero();
            // a stopped move has no root motion to test: try the stick's way,
            // to tell a move still refused from one that's free again
            let probing = p.loco.stalled() && push != Vec2::ZERO;
            let delta = if probing { push * STALL_PROBE } else { delta };
            // retail jump flag (0166fb1c): Legs held or pressed within
            // 0.5 s, stick within 80 deg of the facing; ours also needs a
            // run's speed unless standing (ForwardFromIdle). There is no
            // manual jump: jumps only come out of freerunning at an edge or
            // gap.
            // Standing still (or early in a start) the jump goes through retail
            // ForwardFromIdle (00f6720c); ours flies the same jump clips.
            let idle = human::jump::forward_from_idle(p.loco.speed < human::jump::IDLE_SPEED, p.loco.action_ratio(clips));
            let running = (p.loco.speed >= 1.5 || idle.is_some()) && human::jump::freerun(&p.legs, dir, fwd);
            // freerun: up onto a ledge ahead
            // (never onto a haystack's top: running into one hides)
            let haystack = |t: Vec3| clipset.hide.as_ref().is_some_and(|h| crate::hide::deep_target(&h.spots, t).is_some());
            // a pole in reach comes first: it's what the run was aimed at
            let bar = running.then(|| jump::bar_target(ground, clips, p.pos, fwd)).flatten();
            let up = if bar.is_some() { None } else { running.then(|| jump::target(ground, clips, p.pos, fwd, false)).flatten().filter(|u| !haystack(u.0)) };
            let up = up.or(bar);
            // drops < 0.53 m are stepped down, deeper ones fallen off
            let (mut to, ledge) = ground.move_on_edge(p.pos, jump::balance_on(beam, delta), human::ground::FALL_OFF_EDGE);
            let len = delta.length();
            if p.edge.is_some_and(|e| !e.still_at(p.pos)) {
                p.edge = None;
            }
            // the drop button: lower onto the wall below (retail LedgePullDown)
            // or step off into a fall, from any walk or stand near an edge
            if input.jump {
                match drop_off(p, ground, clipset, push, fwd) {
                    Some(DropOff::Lower(c)) => {
                        if crate::trace() {
                            eprintln!("climb: {} from {:.2} {:.2} {:.2}", c.describe(), p.pos.x, p.pos.y, p.pos.z);
                        }
                        p.climb = Some(c);
                        p.edge = None;
                        p.vel = Vec3::ZERO;
                        return;
                    }
                    Some(DropOff::Stepped) => {
                        let world = p.entity() * bodies[me].model;
                        bodies[me].show(world, step.pose);
                        return;
                    }
                    None => {}
                }
            }
            // pressing into a wall: ease out of the cycle instead of
            // running on the spot (the run lean would put the head through)
            // retail Move -> ObstacleCollision (00ceee20 / 00fd0fd2): a wall
            // contact within 45 deg of the stick; the bump stops the move
            // (ours: the cycle eases out, no bump clip). A move refused for
            // want of floor eases out the same way (ours).
            let contact = (push != Vec2::ZERO).then(|| ground.slide_hit(p.pos, push * human::ground::OBSTACLE_PROBE).1).flatten();
            let obstacle = contact.filter(|_| up.is_none()).and_then(|n| human::ground::obstacle(n, push, fwd, p.vel.z));
            if crate::trace() && obstacle.is_some() && p.obstacle.is_none() {
                let o = obstacle.unwrap();
                eprintln!("obstacle: at {:.2} {:.2} {:.2} angle {:.0} deg side blend {:.2}{}", p.pos.x, p.pos.y, p.pos.z, o.angle.to_degrees(), o.blend, if o.faced() { "" } else { " (behind)" });
            }
            p.obstacle = obstacle;
            let blocked = len > 1e-4 && (to - p.pos).truncate().dot(delta) / (len * len) < 0.3;
            if up.is_none() && (blocked || p.obstacle.is_some()) {
                p.loco.blocked(dt);
            }
            // onto the wall (retail entry order): a wall run when running at
            // a wall in high profile, else climbing straight on from a foot
            // hold when pushing into it. Neither needs the move to be
            // blocked this tick: the easing out of a blocked cycle stops the
            // feet, so a blocked test never fires again after first contact.
            // Retail's beam state (HumanNarrowObjectBeam) has no wall-run or
            // vertical-stance climb transition: off the beam first.
            // The wall is taken squarely whatever the approach (within
            // `climb::CLIMB_CONE`, ours), and speed doesn't matter: a change of
            // gait or a stop against the wall is no reason to wait.
            if clipset.climbs.is_some() && up.is_none() && push != Vec2::ZERO && beam.is_none() {
                let start = ground.climb_wall(p.pos, fwd, push).and_then(|n| {
                    let square = -n;
                    // a wall run with something to grab, else climbing straight
                    // on, else a run up the wall and back down. The mount's
                    // turn would otherwise never come: nothing delays the run
                    // now that a stop isn't followed by a speed ramp.
                    let ahead = input.high().then(|| ground.wall_ahead(p.pos, square, square * 5.0)).flatten();
                    let target = ahead.and_then(|(hit, n)| ground.wall_run_hold(hit, n, p.pos.z, p.wall_runner));
                    let run = |target: Option<(crate::climb::Hold, Vec3, bool)>| {
                        let long = target.is_some_and(|t| t.2);
                        ahead.map(|(hit, n)| Climb::wall_run(target.map(|t| (t.0, t.1)), long, hit, n, p.pos, p.yaw, p.loco.last_pose().clone()))
                    };
                    let mount = || ground.climb_entry(p.pos, square).map(|(hold, point)| Climb::mount(hold, point, p.pos, p.yaw, p.loco.last_pose().clone()));
                    target.and_then(|t| run(Some(t))).or_else(mount).or_else(|| run(None))
                });
                if let Some(c) = start {
                    if crate::trace() {
                        eprintln!("climb: {} from {:.2} {:.2} {:.2}", c.describe(), p.pos.x, p.pos.y, p.pos.z);
                    }
                    p.climb = Some(c);
                    p.vel = Vec3::ZERO;
                    return;
                }
            }
            // freerun: over a gap instead of dropping into it
            let why = if up.is_some() { "up" } else { "gap" };
            let across = (ledge && running && up.is_none()).then(|| jump::target(ground, clips, p.pos, fwd, true)).flatten();
            // a hang across the gap (retail TargetedLedgeGrab) beats a floor
            // more than 1.75 m lower
            let low = |t: &(Vec3, jump::Flight, bool)| t.0.z < p.pos.z - 1.75;
            let across = if ledge && running && up.is_none() && across.as_ref().is_none_or(low) {
                jump::hang_target(ground, clips, p.pos, fwd).or(across)
            } else {
                across
            };
            let why = if across.as_ref().is_some_and(|t| t.1.grab.is_some()) { "hang" } else { why };
            // low profile at a drop over 2.5 m brakes hard at the edge (retail
            // SetBreakHard, `human::ground::BREAK_HARD_DEPTH`), and so does a
            // beam end at any drop (retail HumanNarrowObjectBeam EdgeStop)
            let depth = ground.floor_below(to + Vec3::Z * 0.1).map(|f| p.pos.z - f);
            if ledge && !input.high() && up.is_none() && len > 1e-4 && (beam.is_some() || human::ground::break_hard(depth)) {
                p.edge = Some(EdgeStop { at: p.pos, along: delta / len });
                p.loco.blocked(dt);
                if crate::trace() && (time * 4.0).floor() != ((time - dt) * 4.0).floor() {
                    eprintln!("ledge stop at {:.2} {:.2} {:.2}", p.pos.x, p.pos.y, p.pos.z);
                }
                let world = p.entity() * bodies[me].model;
                bodies[me].show(world, step.pose);
                return;
            }
            if let Some((target, flight, narrow)) = up.or(across) {
                jump::take_off(p, clips, sk, target, flight, if narrow { "narrow top" } else { why });
            } else {
                // retail TestIsEdgeValidForFall (00fc38ca, clearance box
                // 00d01166): no falling off into a blocked space past the
                // edge (a railing, a wall, a low overhang); stay on the edge
                let blocked = ledge && len > 1e-4 && !ground.box_clear(human::ground::fall_box(to, delta / len), delta / len, human::ground::FALL_BOX_HALF);
                if blocked {
                    if crate::trace() {
                        eprintln!("edge: fall blocked at {:.2} {:.2} {:.2}", to.x, to.y, to.z);
                    }
                    to = p.pos;
                } else if ledge {
                    // off the edge with nothing to jump to: retail
                    // FallOffEdge, a targeted jump into the open (farther
                    // in high profile and the faster the move), or backing
                    // over it a plain fall
                    let vel = delta / dt.max(1e-4);
                    let high = input.high();
                    match human::ground::fall_off(p.pos, fwd, delta / len, crate::locomotion::anim_speed(p.loco.speed), high) {
                        // freerunning: a leap as far as a jump goes
                        human::ground::FallOff::Target(_) if running => jump::leap(p, clips, sk, human::ledge::farthest(p.pos, fwd)),
                        human::ground::FallOff::Target(t) => jump::fall_off(p, clips, sk, vel, t),
                        human::ground::FallOff::Back => {
                            p.loco.start_fall();
                            p.vel = vel.extend(0.0);
                            p.fall_from = p.pos.z;
                            p.air = Air::start(p.pos.z, Some(human::ground::FALL_OFF_BACK_DELAY));
                            p.edge = None;
                        }
                    }
                }
                // the test of a withheld move goes nowhere itself
                if probing && !p.loco.airborne() {
                    to = p.pos;
                }
                // shoulder past people rather than through them (walls win)
                let mut push = Vec2::ZERO;
                for a in bodies.iter().enumerate().filter(|(i, a)| *i != me && a.scripted.is_none()).map(|x| x.1) {
                    let o = a.entity.w_axis.truncate();
                    let d = (to - o).truncate();
                    let len = d.length();
                    if len > 1e-3 && len < PERSONAL && (to.z - o.z).abs() < 1.5 {
                        push += d / len * (PERSONAL - len);
                    }
                }
                p.pos = if push == Vec2::ZERO { to } else { ground.move_on(to, push).0 };
            }
        }
    } else {
        p.pos += delta.extend(0.0);
    }

    // ACBMP_TRACE=1: player state four times a second (simulated time)
    if crate::trace() && (time * 4.0).floor() != ((time - dt) * 4.0).floor() {
        eprintln!(
            "t {:.2} pos {:.2} {:.2} {:.2} yaw {:.0} speed {:.2}{}",
            time,
            p.pos.x,
            p.pos.y,
            p.pos.z,
            p.yaw.to_degrees(),
            p.loco.speed,
            if p.loco.airborne() { " AIR" } else { "" }
        );
    }
    let world = p.entity() * bodies[me].model;
    bodies[me].show(world, step.pose);
}

/// A hold the falling player grabs this tick (retail
/// `HumanInAir::CheckForDefaultGrasp`: gate and probe in `human::in_air`).
fn air_grasp(p: &Player, ground: &Ground, clipset: &Clipset) -> Option<crate::climb::Hold> {
    if clipset.climbs.is_none() || p.flight.is_some() || !human::in_air::grasp_allowed(p.fall_from - p.pos.z, p.catch_block) {
        return None;
    }
    let fwd = Vec2::new(-p.yaw.sin(), p.yaw.cos());
    ground.catch_hold(p.pos, fwd, human::in_air::GRASP_PROBE)
}

/// What the drop button did on foot.
enum DropOff {
    /// Lowering onto the wall below.
    Lower(Climb),
    /// Stepped off, falling.
    Stepped,
}

/// The drop button on foot: along the move or the stick if there is one,
/// else the facing and then any other way round, lower onto a wall below
/// or step off an edge. Falls don't grab anything on the way down.
fn drop_off(p: &mut Player, ground: &Ground, clipset: &Clipset, push: Vec2, fwd: Vec2) -> Option<DropOff> {
    let side = Vec2::new(fwd.y, -fwd.x);
    let ways: &[Vec2] = if push != Vec2::ZERO { &[push] } else { &[fwd, side, -side, -fwd] };
    for &way in ways {
        if let Some(c) = pulldown(p, ground, clipset, way) {
            return Some(DropOff::Lower(c));
        }
        if step_off_edge(p, ground, way) {
            return Some(DropOff::Stepped);
        }
    }
    None
}

/// Stepping off an edge stop along `along` (no wall below to lower onto):
/// over the edge to where the floor drops away (up to 0.8 m out, no wall
/// in the way, room to fall), then a fall at a walk's pace. `false`: no
/// such spot, stay.
fn step_off_edge(p: &mut Player, ground: &Ground, along: Vec2) -> bool {
    const SPEED: f32 = 1.2;
    let from = p.pos;
    let Some(out) = (1..=16).map(|i| i as f32 * 0.05).find(|&x| {
        let q = from + (along * x).extend(0.0);
        ground.floor_below(q + Vec3::Z * 0.1).is_none_or(|f| f < from.z - crate::ground::STEP)
    }) else {
        return false;
    };
    let to = from + (along * out).extend(0.0);
    if ground.sweep_wall(from + Vec3::Z * 0.5, along * out, 0.0).is_some()
        || !ground.box_clear(human::ground::fall_box(to, along), along, human::ground::FALL_BOX_HALF)
    {
        return false;
    }
    if crate::trace() {
        eprintln!("edge: step off at {:.2} {:.2} {:.2}", to.x, to.y, to.z);
    }
    p.pos = to;
    p.loco.start_fall();
    p.vel = (along * SPEED).extend(0.0);
    p.fall_from = p.pos.z;
    p.air = Air::start(p.pos.z, Some(0.0));
    p.catch_block = RELEASE_NO_CATCH;
    p.edge = None;
    true
}

/// Lowering from an edge onto the wall below, facing over it along `along`.
fn pulldown(p: &Player, ground: &Ground, clipset: &Clipset, along: Vec2) -> Option<Climb> {
    clipset.climbs.as_ref()?;
    let (hold, point) = ground.ledge_hold(p.pos, along)?;
    let stance = ground.hang_stance(point, hold.wall);
    Some(Climb::pulldown(hold, point, stance, p.pos, p.yaw, p.loco.last_pose().clone()))
}
