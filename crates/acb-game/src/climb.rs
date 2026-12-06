//! Wall climbing and hanging on freerun guidance edges.
//!
//! Getting onto a wall follows the retail entry rules (NOTES.md, "Climbing:
//! retail entry"): running in high profile at a wall starts a wall run
//! (`HumanJumpDetector::DoWallingRaycastTest`: a 1.5 m ray at 1.3 m, facing
//! and clearance tests) that grabs the lowest edge within reach (up to
//! 4.3 m) and hangs from it; pushing into a wall with a foot hold and a
//! hand hold 1.2 m above it climbs straight on
//! (`Human::CheckForClimbEntryFromVerticalStance`).
//!
//! On the wall the character is in one of three stances, each with its own
//! pose and hand placement relative to the entity (measured from the
//! clips' hand bones): `Climb` (`xx_climb_wait_1m`, feet on a lower hold),
//! `HangWall` (`xx_h_hangwall_wait`, feet against the wall) and `HangFree`
//! (`xx_h_hangfree_wait`, nothing below). Every move plays a short sequence
//! of the game's clips and carries the entity from its start to its target
//! in proportion to the clips' own root progress (horizontal, vertical and
//! yaw separately), so any hold spacing works: climb moves between holds,
//! shimmies along an edge, inner and outer corner turns, climb <-> hang,
//! pull-up onto the top, steps down to the ground and drops. Guidance poles
//! (retail `GuidanceObjectSubTypePole`) are swung on, see [`Phase::Swing`].

use std::collections::HashMap;

use acb_anim::pose::{Clip, Skeleton};
use acb_anim::BuiltinTracks;
use acb_world::Archive;
use glam::{Mat4, Quat, Vec2, Vec3};

use crate::ground::{cell, Ground};
use crate::human;
use crate::Pose;

/// A guidance edge as a climbing surface.
#[derive(Clone, Copy, Debug)]
pub struct Hold {
    pub a: Vec3,
    pub b: Vec3,
    /// Outward horizontal normal of the wall below the edge.
    pub wall: Vec2,
    /// The edge has walkable ground on top.
    pub top: bool,
    /// A guidance pole (sub type 4): grabbing it swings
    /// (`HumanLedge::TestMovementToSwingOnInterfaceCommand_StartSwing`
    /// 00da2a0e wants both hands on this sub type).
    pub bar: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stance {
    Climb,
    HangWall,
    HangFree,
}

impl Stance {
    /// Hold relative to the entity (forward, up), from the wait poses'
    /// hand bones (`xx_climb_wait_1m` 0.44 / 1.14, `xx_h_hangwall_wait`
    /// 0.45 / 1.0, `xx_h_hangfree_wait` -0.04 / 2.30), except the wall hang's
    /// height: retail hangs with the root 1.155 m under the hold (2026-12-05
    /// traces: a wall run and a pull-down onto the same San Donato edge at
    /// z 6.02 both hang at z 4.865, NOTES "Retail traces with acbctl"). The
    /// wait pose's hand bone is the wrist, 0.155 m under the lip the fingers
    /// close over. The free hang likewise: retail hangs from the awning edge
    /// at x 37.05, z 3.95 by the `railing` start with the root at x 37.047,
    /// z 1.55 (one site; the wait pose's wrist says -0.04 / 2.30).
    pub fn hands(self) -> (f32, f32) {
        match self {
            Stance::Climb => (0.44, 1.14),
            Stance::HangWall => (0.45, 1.155),
            Stance::HangFree => (0.0, 2.40),
        }
    }

    fn wait(self) -> &'static str {
        match self {
            Stance::Climb => "xx_climb_wait_1m",
            Stance::HangWall => "xx_h_hangwall_wait",
            Stance::HangFree => "xx_h_hangfree_wait",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// Every clip the climber plays.
const CLIPS: &[&str] = &[
    "xx_climb_wait_1m",
    "xx_h_hangwall_wait",
    "xx_h_hangfree_wait",
    "xx_h_wait_hipm_footl_tr_climbing_1m",
    // wall run
    "xx_h_impultionstraight_footl_to_wallingfront_step1_footr",
    "xx_h_wallingfront_entry_footl_a",
    "xx_h_wallingfront_step1_footr",
    "IDxx_h_wallingfront_step1_300_footr",
    "xx_h_wallingfront_step1_footr_tr_hangwall_251cm_000cm_a",
    "xx_h_wallingfront_step1_footr_tr_hangwall_430cm_000cm_a",
    // hang
    "xx_h_hangwall_strafe_left_050cm_open",
    "xx_h_hangwall_strafe_left_050cm_close",
    "xx_h_hangwall_strafe_right_050cm_open",
    "xx_h_hangwall_strafe_right_050cm_close",
    "xx_h_hangfree_strafe_left_050cm_open",
    "xx_h_hangfree_strafe_left_050cm_close",
    "xx_h_hangfree_strafe_right_050cm_open",
    "xx_h_hangfree_strafe_right_050cm_close",
    "xx_h_hangwall_corner_left_090_in",
    "xx_h_hangwall_corner_left_090_out",
    "xx_h_hangwall_corner_right_090_in",
    "xx_h_hangwall_corner_right_090_out",
    "xx_h_hangfree_corner_left_090_in",
    "xx_h_hangfree_corner_left_090_out",
    "xx_h_hangfree_corner_right_090_in",
    "xx_h_hangfree_corner_right_090_out",
    // pull-up over a top edge (retail `HumanLedge` Pullup)
    "xx_h_hangwall_tr_hangknee_footl_a",
    "xx_h_hangwall_tr_hangknee_footl_b",
    "xx_h_hangfree_tr_hangwaist_a",
    "xx_h_hangfree_tr_hangwaist_b",
    "xx_h_hangwaist_tr_hangknee_footl",
    "xx_h_hangknee_footl_tr_freestep_entry_footl",
    // swinging on a pole
    "xx_h_swing_cycle_front_down",
    "xx_h_swing_cycle_back_up",
    "xx_h_swing_cycle_back_down",
    "xx_h_swing_cycle_front_up",
    "xx_h_swing_stop_front_a",
    "xx_h_swing_stop_front_b",
    "xx_h_swing_stop_front_c",
    "xx_h_swing_stop_front_d",
    "xx_h_swing_stop_back_a",
    "xx_h_swing_stop_back_b",
    "xx_h_swing_stop_back_c",
    "xx_h_swing_stop_back_d",
    "xx_h_hangwall_tr_fall_a",
    "xx_h_hangfree_tr_fall_a",
    "xx_h_hangwall_d_climb_1m",
    "xx_h_climbing_climb1m_tr_hangwall_down_2_a",
    "xx_h_climbing_climb1m_tr_hangwall_down_2_b",
    "xx_h_climbing_climb1m_tr_hangwall_down_2_c",
    "xx_l_climb_1m_u_hangwall",
    // wall jumps (rebound = back eject)
    "xx_h_hangwall_tr_rebound_footl",
    // walking off a ledge: pull down onto the wall below
    "xx_l_ledge_pulldown_soft_to_climbing_2m_a",
    "xx_l_ledge_pulldown_soft_to_climbing_2m_b",
    "xx_l_ledge_pulldown_soft_tr_climbing_2m",
    // back to the ground
    "xx_l_climb_1m_tr_h_wait_hipm_footl_a",
    "xx_l_climb_1m_to_groundentry_left",
    "xx_l_climb_1m_to_groundentry_left_tr_h_wait_footl",
    "xx_l_climb_1m_to_groundentry_right",
    "xx_l_climb_1m_to_groundentry_right_tr_h_wait_footr",
];

pub struct ClimbClips {
    clips: HashMap<String, Clip>,
    /// Idle Reference bone (position, yaw), for standing up again.
    neutral: (Vec3, f32),
}

impl ClimbClips {
    pub fn load(archive: &Archive, builtins: Option<&BuiltinTracks>) -> anyhow::Result<ClimbClips> {
        let uids = archive.uids_of("Animation");
        let load = |name: &str| {
            uids.iter()
                .copied()
                .find(|u| archive.loc(*u).is_some_and(|l| l.name.eq_ignore_ascii_case(name)))
                .and_then(|u| Clip::load_with(archive, u, builtins))
                .ok_or_else(|| anyhow::anyhow!("{name}: animation not found"))
        };
        let mut clips = HashMap::new();
        let mut names: Vec<String> = CLIPS.iter().map(|s| s.to_string()).collect();
        for (dir, hand) in [("u", "lhand"), ("d", "lhand"), ("l", "lhand"), ("r", "rhand")] {
            for n in [2, 3] {
                names.push(format!("xx_h_climb_1m_tr_climb_{dir}_{hand}_{n}"));
                names.push(format!("xx_h_climb_{dir}_{hand}_{n}"));
                names.push(format!("xx_h_climb_{dir}_{hand}_{n}_tr_climb_1m"));
            }
        }
        for n in [2, 3] {
            for s in ["a", "b", "c"] {
                names.push(format!("xx_h_climbing_hangwall_tr_climb1m_up_l_hand_{n}_{s}"));
            }
        }
        for from in ["hangwall", "hangfree", "climb1m"] {
            for side in ["left", "right"] {
                for n in [2, 3] {
                    for s in ["a", "b", "c"] {
                        names.push(format!("xx_h_climbing_{from}_tr_hangwall_{side}_{n}_{s}"));
                    }
                }
            }
        }
        for k in [120, 180, 240] {
            names.push(format!("xx_h_climbing_hangwall_jump_straight_{k}cm_jump_targeted_start"));
            names.push(format!("xx_h_climbing_hangwall_jump_straight_{k}cm_jump_targeted"));
            names.push(format!("xx_h_climbing_climb1m_jump_straight_{k}cm_jump_targeted_start"));
            names.push(format!("xx_h_climbing_climb1m_jump_straight_{k}cm_jump_targeted"));
            names.push(format!("xx_h_climbing_climb1m_jump_straight_{k}cm_jump_targeted_tr_hangwall"));
        }
        for n in &names {
            clips.insert(n.clone(), load(n)?);
        }
        let idle = load("xx_l_wait_hipm_footl")?;
        let neutral = crate::kill::reference(&idle, 0.0).unwrap_or((Vec3::Z * 0.96, 66f32.to_radians()));
        Ok(ClimbClips { clips, neutral })
    }

    fn get(&self, name: &str) -> &Clip {
        &self.clips[name]
    }
}

/// What happens when a move's clips are done.
#[derive(Clone, Copy, Debug)]
enum Then {
    /// On the wall at `hold` in `stance`.
    Hold(Stance, Hold),
    /// Let go: fall with this velocity.
    Drop(Vec3),
    /// Pushed off the wall (rebound): a targeted jump along this flat direction.
    Eject(Vec2),
    /// A wall run that found nothing to grab comes back off the wall with
    /// this velocity.
    WallRunEnd(Vec3),
    /// Back on the ground (stand up where the last pose stands).
    Stand,
}

/// A sequence of clips played back to back while the entity is carried
/// from `from` to `to` (and turned from `yaw0` to `yaw1`).
#[derive(Clone)]
struct Seq {
    clips: Vec<&'static str>,
    names: Vec<String>,
    stage: usize,
    t: f32,
    from: Vec3,
    to: Vec3,
    yaw0: f32,
    yaw1: f32,
    then: Then,
    /// Playback rate (a standing mount plays its clip in [`MOUNT_TIME`]).
    rate: f32,
    /// Retail-measured timing: per stage, its duration (s) and the entity
    /// position at its end, moved to linearly (instead of the clips' root
    /// motion; each clip is stretched over its stage).
    timed: Option<Vec<(f32, Vec3)>>,
}

#[derive(Clone)]
enum Phase {
    Wait(f32),
    /// Grabbed a hold while falling: glide onto it.
    Catch(f32),
    Seq(Seq),
    /// Swinging on a pole: stage of [`SWING_CYCLE`], time in its clip, whole
    /// cycles done (retail `HumanLedge` Swing).
    Swing(usize, f32, u32),
}

/// The swing, a full cycle: the clips carry no root motion, the body turns
/// about the pole under an entity held at the hang.
const SWING_CYCLE: [&str; 4] = ["xx_h_swing_cycle_front_down", "xx_h_swing_cycle_back_up", "xx_h_swing_cycle_back_down", "xx_h_swing_cycle_front_up"];
/// The forward peak: the end of this stage is where a swing lets go.
const SWING_FRONT: usize = 3;
/// The backward peak.
const SWING_BACK: usize = 1;
/// Cycles with no input before the swing dies down into a hang (ours).
const SWING_CYCLES: u32 = 2;
/// Room a swing needs either side of the pole, metres (ours; retail
/// `CheckClearanceBoxGlobal` in the swing tests, 00da2a0e / 00da28d4).
const SWING_ROOM: f32 = 1.0;

#[derive(Clone)]
pub struct Climb {
    pub hold: Hold,
    pub stance: Stance,
    /// Entity position and facing (yaw, entity +Y = (-sin, cos)).
    pub pos: Vec3,
    pub yaw: f32,
    phase: Phase,
    from: Vec3,
    /// Pose blended out of over the first [`FADE`] seconds.
    fade: Option<(Pose, f32)>,
    /// What the last move was, for the trace.
    pub last: &'static str,
}

const FADE: f32 = 0.15;

/// Letting go with the drop button pushes off the wall this fast, m/s, so
/// the fall clears the ledge it hung from (ours: retail plays the drop clip,
/// `xx_h_hangwall_tr_fall_a`, 0.30 m out in 0.333 s; the user wants the
/// button to let go at once). A free hang drops straight down, as retail's
/// `xx_h_hangfree_tr_fall_a` (no root motion) does.
const RELEASE_PUSH: f32 = 0.5;
/// `xx_h_hangwall_tr_fall_a` ends falling this fast, m/s (root motion over its
/// last 1/30 s, `examples/jumpclips.rs`): the fall after it goes on from there.
const HANGWALL_DROP_SPEED: f32 = 4.98;

/// How long a standing mount takes, seconds. Ours (the user's playtest): the
/// retail clip takes 0.87 s, which reads as charging up, so it plays at speed;
/// the first move can start at once after it.
const MOUNT_TIME: f32 = 0.2;
/// Closer to the wall than this a Wall Runner wall run skips the run-up
/// clip (0.27 s of stepping in place otherwise), metres (ours).
const WALL_RUN_NEAR: f32 = 0.7;
/// A wall run as retail plays it (2026-12-06 traces, 11 wall runs on San
/// Donato, AC RE Memory `acbmp_retail_state_sequences`): no run-up, the
/// entry leap reaches the wall and rises 0.98 m in 0.133 s, the step rises
/// 0.5 m more in 0.217 s (a 0.07 s pause, then the rise), and
/// WallingVertical ends there, 0.35 s and 1.48 m up. The grab is Ledge:
/// 0.367 s to the hang (1.165 m on the 251 cm grab).
const WALL_RUN_ENTRY: (f32, f32) = (0.133, 0.98);
const WALL_RUN_STEP: (f32, f32) = (0.217, 0.5);
const WALL_RUN_GRAB: (f32, f32) = (0.367, 1.165);
/// After the grab the hang settles before a move is taken: a held stick
/// starts retail's pull-up 0.30 s after the root reached the hang (`sprint`
/// takes), and 0.18 s of stick there did nothing (`run`).
const WALL_RUN_SETTLE: f32 = 0.3;
/// The hop from the top of an empty wall run back to an overhead edge
/// behind it: retail glides there in 0.367 s without leaving the Ledge
/// context or turning round (`railing`, 1.07 m back and 0.08 m up).
const HOP_BACK_TIME: f32 = 0.367;
/// The stick down on a hang with no hold below lets go (it did before the
/// 2026-12-06 traces; retail doesn't, see `plan`).
const HANG_DOWN_LETS_GO: bool = false;
/// Length of `xx_h_wait_hipm_footl_tr_climbing_1m`, seconds.
const MOUNT_CLIP: f32 = 0.867;

/// The clips of a wall run before its grab (retail WallingVertical).
fn walling_clip(c: &str) -> bool {
    (c.contains("wallingfront") || c.contains("impultion") || c == WALL_RUNNER_STEP_CLIP) && !c.contains("_tr_hangwall")
}

/// Facing into a wall with outward normal `n`.
pub fn yaw_into(n: Vec2) -> f32 {
    n.x.atan2(-n.y)
}

/// The character's right on a wall facing `n` (it faces -n).
pub fn right_of(n: Vec2) -> Vec2 {
    Vec2::new(-n.y, n.x)
}

/// Entity position that puts the hands on `hold_point` of a wall facing
/// `n` in `stance`.
pub fn entity_for(hold_point: Vec3, n: Vec2, stance: Stance) -> Vec3 {
    let (f, u) = stance.hands();
    hold_point + (n * f).extend(0.0) - Vec3::Z * u
}

fn hands_of(pos: Vec3, n: Vec2, stance: Stance) -> Vec3 {
    let (f, u) = stance.hands();
    pos - (n * f).extend(0.0) + Vec3::Z * u
}

/// Shortest signed angle from `a` to `b`.
fn turn(a: f32, b: f32) -> f32 {
    let mut d = (b - a) % std::f32::consts::TAU;
    if d > std::f32::consts::PI {
        d -= std::f32::consts::TAU;
    } else if d < -std::f32::consts::PI {
        d += std::f32::consts::TAU;
    }
    d
}

impl Hold {
    /// The point of the edge nearest `p` horizontally (kept 5% off the
    /// ends).
    pub fn nearest(&self, p: Vec3) -> Vec3 {
        self.at(self.param(p).clamp(0.05, 0.95))
    }

    /// Edge parameter (0 at `a`, 1 at `b`) of the point nearest `p`
    /// horizontally, unclamped.
    pub fn param(&self, p: Vec3) -> f32 {
        let ab = (self.b - self.a).truncate();
        if ab.length_squared() > 1e-6 {
            (p - self.a).truncate().dot(ab) / ab.length_squared()
        } else {
            0.5
        }
    }

    pub fn at(&self, t: f32) -> Vec3 {
        self.a + (self.b - self.a) * t
    }

    pub fn length(&self) -> f32 {
        (self.b - self.a).truncate().length()
    }
}

/// Per-axis progress of a clip sequence: how far the root has got, 0..1,
/// horizontally, vertically and in yaw; an axis the clips do not move
/// along progresses with time.
fn seq_progress(clips: &[&Clip], stage: usize, t: f32) -> (f32, f32, f32) {
    let ends: Vec<(f32, f32, f32, f32)> = clips
        .iter()
        .map(|c| {
            let m = c.root_motion(c.length);
            let (_, r, p) = m.to_scale_rotation_translation();
            (p.truncate().length(), p.z.abs(), r.to_euler(glam::EulerRot::ZXY).0.abs(), c.length)
        })
        .collect();
    let total = ends.iter().fold((0.0, 0.0, 0.0, 0.0), |s, e| (s.0 + e.0, s.1 + e.1, s.2 + e.2, s.3 + e.3));
    let (mut h, mut z, mut y, mut tt) = (0.0, 0.0, 0.0, 0.0);
    for (i, (c, e)) in clips.iter().zip(&ends).enumerate() {
        if i < stage {
            (h, z, y, tt) = (h + e.0, z + e.1, y + e.2, tt + e.3);
            continue;
        }
        if i == stage {
            let tc = t.clamp(0.0, c.length);
            let (_, r, p) = c.root_motion(tc).to_scale_rotation_translation();
            let end = c.root_motion(c.length).w_axis.truncate();
            let fh = if e.0 > 1e-3 { (p.truncate().dot(end.truncate()) / (e.0 * e.0)).clamp(0.0, 1.0) } else { 0.0 };
            let fz = if e.1 > 1e-3 { (p.z / end.z).clamp(0.0, 1.0) } else { 0.0 };
            let fy = if e.2 > 1e-3 { (r.to_euler(glam::EulerRot::ZXY).0.abs() / e.2).clamp(0.0, 1.0) } else { 0.0 };
            (h, z, y, tt) = (h + e.0 * fh, z + e.1 * fz, y + e.2 * fy, tt + tc);
        }
        break;
    }
    let time = if total.3 > 0.0 { (tt / total.3).min(1.0) } else { 1.0 };
    let f = |v: f32, tot: f32| if tot > 0.02 { (v / tot).min(1.0) } else { time };
    (f(h, total.0), f(z, total.1), f(y, total.2))
}

pub enum Outcome {
    Climbing,
    /// Let go: fall from the current position with this velocity.
    Drop(Vec3),
    /// Pushed off the wall (rebound): a targeted jump along this flat
    /// direction (the wall just left is not grabbed again at once).
    Eject(Vec2),
    /// Standing again at this entity position and facing.
    Stand(Vec3, f32),
    /// The drop button: let go at once and fall past every hold on the way
    /// down, with this velocity.
    Release(Vec3),
    /// Let go of a swing at its forward peak, flying along this direction.
    SwingJump(Vec2),
    /// The end of a wall run with nothing to grab: off the wall with this
    /// velocity, or a hop to an overhead edge behind (`Ground::overhead_behind`).
    WallRunEnd(Vec3),
}

impl Climb {
    fn new(hold: Hold, stance: Stance, pos: Vec3, yaw: f32, phase: Phase, fade: Option<Pose>) -> Climb {
        Climb { hold, stance, pos, yaw, phase, from: pos, fade: fade.map(|p| (p, 0.0)), last: "enter" }
    }

    /// Climbs straight onto the wall from standing at `pos` (retail
    /// vertical-stance entry): `hold` is the hand hold.
    pub fn mount(hold: Hold, point: Vec3, pos: Vec3, yaw: f32, from: Pose) -> Climb {
        let to = entity_for(point, hold.wall, Stance::Climb);
        let mut seq = Seq::new(&["xx_h_wait_hipm_footl_tr_climbing_1m"], pos, to, yaw, yaw_into(hold.wall), Then::Hold(Stance::Climb, hold));
        seq.rate = MOUNT_CLIP / MOUNT_TIME;
        let mut c = Climb::new(hold, Stance::Climb, pos, yaw, Phase::Seq(seq), Some(from));
        c.last = "mount";
        c
    }

    /// Runs up the wall at `wall` (a point on it, outward normal `n`) from
    /// feet at `pos` and grabs `hold` at `point`, or comes back down when
    /// there is none.
    /// `long`: the Wall Runner perk's long step ([`Ground::wall_run_hold`]).
    pub fn wall_run(target: Option<(Hold, Vec3)>, long: bool, wall: Vec3, n: Vec2, pos: Vec3, yaw: f32, from: Pose) -> Climb {
        // the step: 0.5 m (retail action 0x45), or with Wall Runner 2.0 m
        // (perk-only action 0x89587CC9)
        let step = if long { WALL_RUNNER_STEP_CLIP } else { "xx_h_wallingfront_step1_footr" };
        let run = ["xx_h_impultionstraight_footl_to_wallingfront_step1_footr", "xx_h_wallingfront_entry_footl_a", step];
        let yaw1 = yaw_into(n);
        // retail runs straight into the leap (no run-up clip); the Wall
        // Runner's long step keeps ours
        let run: &[&'static str] = if !long || (wall - pos).truncate().length() < WALL_RUN_NEAR { &run[1..] } else { &run };
        // retail timing ([`WALL_RUN_ENTRY`]): the entry ends at the wall
        let profile = |to: Vec3, grab: bool| {
            let at = |dz: f32| to.truncate().extend((pos.z + dz).min(to.z));
            let mut k = vec![(WALL_RUN_ENTRY.0, at(WALL_RUN_ENTRY.1)), (WALL_RUN_STEP.0, at(WALL_RUN_ENTRY.1 + WALL_RUN_STEP.1))];
            if grab {
                let rest = to.z - k[1].1.z;
                k.push((WALL_RUN_GRAB.0 * (rest / WALL_RUN_GRAB.1).max(1.0), to));
                k.push((WALL_RUN_SETTLE, to));
            } else {
                k[1].1 = to;
            }
            k
        };
        let (seq, hold) = match target {
            Some((hold, point)) => {
                let to = entity_for(point, hold.wall, Stance::HangWall);
                // the 251 cm grab ends with the hands 2.51 m above the
                // feet, the 430 cm one rises 1.8 m more (after a long step,
                // both from 1.5 m higher)
                let lift = if long { WALL_RUNNER_STEP_RISE - 0.5 } else { 0.0 };
                let grab = if point.z - pos.z - lift > 2.9 {
                    "xx_h_wallingfront_step1_footr_tr_hangwall_430cm_000cm_a"
                } else {
                    "xx_h_wallingfront_step1_footr_tr_hangwall_251cm_000cm_a"
                };
                let settle: &[&'static str] = if long { &[] } else { &["xx_h_hangwall_wait"] };
                let clips: Vec<&'static str> = run.iter().copied().chain([grab]).chain(settle.iter().copied()).collect();
                let mut seq = Seq::new(&clips, pos, to, yaw, yaw_into(hold.wall), Then::Hold(Stance::HangWall, hold));
                if !long {
                    seq.timed = Some(profile(to, true));
                }
                (seq, hold)
            }
            None => {
                // up 1.5 m against the wall, then push off it
                let to = (wall + (n * 0.5).extend(0.0)).with_z(pos.z + 1.5);
                let hold = Hold { a: wall, b: wall, wall: n, top: false, bar: false };
                let mut seq = Seq::new(run, pos, to, yaw, yaw1, Then::WallRunEnd((n * 1.5).extend(0.0)));
                if !long {
                    seq.timed = Some(profile(to, false));
                }
                (seq, hold)
            }
        };
        let mut c = Climb::new(hold, Stance::HangWall, pos, yaw, Phase::Seq(seq), Some(from));
        c.last = match (target.is_some(), long) {
            (true, true) => "wall run (wall runner)",
            (true, false) => "wall run",
            _ => "wall run (nothing to grab)",
        };
        c
    }

    /// Grabs `hold` while falling past it at `pos`.
    /// Walked off the top of `hold` (low profile, retail
    /// `xx_l_ledge_pulldown_soft_to_climbing_2m`): turns round and lowers
    /// itself onto the wall below, hands at `point`.
    pub fn pulldown(hold: Hold, point: Vec3, stance: Stance, pos: Vec3, yaw: f32, from: Pose) -> Climb {
        let to = entity_for(point, hold.wall, stance);
        let clips =
            ["xx_l_ledge_pulldown_soft_to_climbing_2m_a", "xx_l_ledge_pulldown_soft_to_climbing_2m_b", "xx_l_ledge_pulldown_soft_tr_climbing_2m"];
        let seq = Seq::new(&clips, pos, to, yaw, yaw_into(hold.wall), Then::Hold(stance, hold));
        let mut c = Climb::new(hold, stance, pos, yaw, Phase::Seq(seq), Some(from));
        c.last = "ledge pulldown";
        c
    }

    pub fn catch(hold: Hold, stance: Stance, pos: Vec3, from: Pose) -> Climb {
        let yaw = yaw_into(hold.wall);
        // nothing to put the feet on under a pole
        let stance = if hold.bar { Stance::HangFree } else { stance };
        let mut c = Climb::new(hold, stance, pos, yaw, Phase::Catch(0.0), Some(from));
        c.last = "catch";
        c
    }

    /// Short state description for traces.
    pub fn describe(&self) -> String {
        let phase = match &self.phase {
            Phase::Wait(_) => "wait".to_string(),
            Phase::Catch(_) => "catch".to_string(),
            Phase::Swing(stage, ..) => format!("swing [{}]", SWING_CYCLE[*stage]),
            Phase::Seq(s) => format!("{} [{}]", self.last, s.clips[s.stage]),
        };
        format!("CLIMB {:?} {phase}", self.stance)
    }

    /// Retail MP locomotion context for traces (track 1 only has Ground,
    /// InAir, WallingVertical and Ledge): a wall run is `HumanWalling` until
    /// its grab clip (`…_tr_hangwall_…`) starts, everything else on the wall
    /// is `HumanLedge`. Trace only, no effect on movement.
    /// The last clip of a pull-up, stepping off the lip, is retail's
    /// NarrowObject (0.15 s on the edge before Ground, `sprint` trace).
    pub fn retail_context(&self) -> &'static str {
        match &self.phase {
            Phase::Seq(s) if self.last.starts_with("wall run") && walling_clip(s.clips[s.stage]) => "HumanWalling",
            Phase::Seq(s) if self.last == "pull-up" && s.clips[s.stage].contains("_tr_freestep_entry") => "HumanNarrowObject",
            _ => "HumanLedge",
        }
    }

    /// Swinging on a pole.
    pub fn swinging(&self) -> bool {
        matches!(self.phase, Phase::Swing(..))
    }

    /// Advances one tick; `want` is the stick direction on the wall.
    /// `jump`: the jump button with a stick wall jumps (back eject, side jump,
    /// leap up); `release`: pressed this tick with no stick it lets go, at
    /// once, in any phase; `run`: high profile (a held side stick jumps a
    /// shimmy gap).
    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, clips: &ClimbClips, sk: &Skeleton, ground: &Ground, want: Option<Dir>, jump: bool, release: bool, run: bool, dt: f32) -> (Pose, Outcome) {
        let (pose, outcome) = self.step(clips, sk, ground, want, jump && want.is_some(), run, dt);
        let outcome = match outcome {
            Outcome::Climbing if release && want.is_none() => {
                let push = if self.stance == Stance::HangFree { 0.0 } else { RELEASE_PUSH };
                Outcome::Release((self.hold.wall * push).extend(0.0))
            }
            o => o,
        };
        let pose = match &mut self.fade {
            Some((from, t)) => {
                *t += dt;
                let w = (*t / FADE).min(1.0);
                let mut p = from.clone();
                acb_anim::pose::blend(&mut p, &pose, w);
                if w >= 1.0 {
                    self.fade = None;
                }
                p
            }
            None => pose,
        };
        (pose, outcome)
    }

    #[allow(clippy::too_many_arguments)]
    fn step(&mut self, clips: &ClimbClips, sk: &Skeleton, ground: &Ground, want: Option<Dir>, jump: bool, run: bool, dt: f32) -> (Pose, Outcome) {
        let n = self.hold.wall;
        match &mut self.phase {
            Phase::Catch(t) => {
                const GLIDE: f32 = 0.15;
                *t += dt;
                let target = entity_for(self.hold.nearest(self.from), n, self.stance);
                let k = (*t / GLIDE).min(1.0);
                self.pos = self.from.lerp(target, k * k * (3.0 - 2.0 * k));
                if *t >= GLIDE {
                    self.pos = target;
                    // onto a pole with momentum: the swing starts at its
                    // forward peak, so that a held stick flies on through
                    self.phase = if self.hold.bar && ground.swing_room(self.pos, n) { Phase::Swing(SWING_FRONT, 0.0, 0) } else { Phase::Wait(0.0) };
                }
                (clips.get(self.stance.wait()).sample(sk, 0.0), Outcome::Climbing)
            }
            Phase::Wait(t) => {
                *t += dt;
                let wait = clips.get(self.stance.wait());
                let pose = wait.sample(sk, *t % wait.length.max(1e-3));
                // the stick up on a pole sets it swinging again
                if self.hold.bar && want == Some(Dir::Up) && ground.swing_room(self.pos, n) {
                    self.last = "swing";
                    self.phase = Phase::Swing(0, 0.0, 0);
                    return (pose, Outcome::Climbing);
                }
                let planned = if jump {
                    self.plan_jump(ground, want)
                } else {
                    want.and_then(|dir| {
                        self.plan(ground, dir).or_else(|| {
                            // high profile at a shimmy dead end: jump the gap
                            (run && matches!(dir, Dir::Left | Dir::Right) && self.stance != Stance::Climb)
                                .then(|| self.side_jump(ground, dir))
                                .flatten()
                        })
                    })
                };
                {
                    if let Some((seq, name)) = planned {
                        self.last = name;
                        self.phase = Phase::Seq(seq);
                    }
                }
                (pose, Outcome::Climbing)
            }
            Phase::Swing(stage, t, cycles) => {
                *t += dt;
                let c = clips.get(SWING_CYCLE[*stage]);
                let pose = c.sample(sk, t.min(c.length));
                if *t < c.length {
                    return (pose, Outcome::Climbing);
                }
                let at = *stage;
                *t -= c.length;
                *stage = (*stage + 1) % SWING_CYCLE.len();
                if *stage == 0 {
                    *cycles += 1;
                }
                // at a peak: fly on with the stick held forward (retail
                // `HasEnoughRoomToJumpFromSwing` 00da28d4), stop with it
                // back, die down when left alone
                if at == SWING_FRONT && want == Some(Dir::Up) {
                    return (pose, Outcome::SwingJump(-n));
                }
                let tired = *cycles >= SWING_CYCLES;
                if (at == SWING_FRONT || at == SWING_BACK) && (want == Some(Dir::Down) || tired) {
                    let stop: [&'static str; 4] = if at == SWING_FRONT {
                        ["xx_h_swing_stop_front_a", "xx_h_swing_stop_front_b", "xx_h_swing_stop_front_c", "xx_h_swing_stop_front_d"]
                    } else {
                        ["xx_h_swing_stop_back_a", "xx_h_swing_stop_back_b", "xx_h_swing_stop_back_c", "xx_h_swing_stop_back_d"]
                    };
                    self.last = "swing stop";
                    let then = Then::Hold(Stance::HangFree, self.hold);
                    self.phase = Phase::Seq(Seq::new(&stop, self.pos, self.pos, self.yaw, self.yaw, then));
                }
                (pose, Outcome::Climbing)
            }
            Phase::Seq(s) => {
                let list: Vec<&Clip> = s.names.iter().map(|c| clips.get(c)).collect();
                let c = list[s.stage];
                if let Some(k) = &s.timed {
                    // each clip stretched over its stage, linear moves
                    s.t += dt * c.length.max(1e-3) / k[s.stage].0.max(1e-3);
                    let f = if c.length > 1e-3 { (s.t / c.length).clamp(0.0, 1.0) } else { 1.0 };
                    let a = if s.stage == 0 { s.from } else { k[s.stage - 1].1 };
                    self.pos = a.lerp(k[s.stage].1, f);
                    let total: f32 = k.iter().map(|x| x.0).sum();
                    let done = k[..s.stage].iter().map(|x| x.0).sum::<f32>() + f * k[s.stage].0;
                    self.yaw = s.yaw0 + turn(s.yaw0, s.yaw1) * (done / total.max(1e-3)).min(1.0);
                } else {
                    s.t += dt * s.rate;
                    let (fh, fz, fy) = seq_progress(&list, s.stage, s.t);
                    let h = s.from.truncate().lerp(s.to.truncate(), fh);
                    self.pos = h.extend(s.from.z + (s.to.z - s.from.z) * fz);
                    self.yaw = s.yaw0 + turn(s.yaw0, s.yaw1) * fy;
                }
                let pose = c.sample(sk, s.t.min(c.length));
                if s.t < c.length {
                    return (pose, Outcome::Climbing);
                }
                if s.stage + 1 < s.clips.len() {
                    s.t -= c.length;
                    s.stage += 1;
                    return (pose, Outcome::Climbing);
                }
                self.pos = s.to;
                self.yaw = s.yaw1;
                match s.then {
                    Then::Hold(stance, hold) => {
                        self.hold = hold;
                        self.stance = stance;
                        self.yaw = yaw_into(hold.wall);
                        self.phase = Phase::Wait(0.0);
                        (pose, Outcome::Climbing)
                    }
                    Then::Drop(v) => (pose, Outcome::Drop(v)),
                    Then::Eject(v) => (pose, Outcome::Eject(v)),
                    Then::WallRunEnd(v) => {
                        // an overhead edge behind: retail's walling-end
                        // JumpToTarget (`HumanWalling` 011d29ae) glides onto
                        // it inside Ledge ([`HOP_BACK_TIME`])
                        let away = v.truncate().normalize_or_zero();
                        match ground.overhead_behind(self.pos, away) {
                            Some((hold, q)) => {
                                let stance = ground.hang_stance(q, hold.wall);
                                let to = entity_for(q, hold.wall, stance);
                                let mut hop = Seq::new(&[stance.wait()], self.pos, to, self.yaw, yaw_into(hold.wall), Then::Hold(stance, hold));
                                hop.timed = Some(vec![(HOP_BACK_TIME, to)]);
                                self.last = "hop to the edge behind";
                                self.phase = Phase::Seq(hop);
                                (pose, Outcome::Climbing)
                            }
                            None => (pose, Outcome::WallRunEnd(v)),
                        }
                    }
                    Then::Stand => {
                        // stand where the last pose's Reference stands,
                        // unless that is not clear floor at the planned
                        // height (then on the planned spot itself)
                        let frame = Mat4::from_rotation_translation(Quat::from_rotation_z(self.yaw), self.pos);
                        let (pos, yaw) = match crate::kill::reference(c, c.length) {
                            Some((rp, ry)) => crate::kill::reroot(frame, rp, ry, clips.neutral),
                            None => (self.pos, self.yaw),
                        };
                        let pos = pos.with_z(s.to.z);
                        let clear = |p: Vec3| ground.floor_below(p + Vec3::Z * 0.3).is_some_and(|f| (f - p.z).abs() < 0.15) && ground.headroom(p).is_none();
                        let pos = if clear(pos) || !clear(s.to) { pos } else { s.to };
                        (pose, Outcome::Stand(pos, yaw))
                    }
                }
            }
        }
    }

    /// A wall jump with the jump button and stick `dir` (retail
    /// `AssassinTaskLedge::UpdateLedge` 012a8298, [`human::ledge::wall_jump`]):
    /// left/right first jumps to a hold 0.5-2.6 m along the wall, across a
    /// shimmy gap (ours, standing in for retail's parallel jump); no stick
    /// or up (into the wall) leaps to a hold 0.9-2.6 m above; otherwise,
    /// and when no hold is in reach, the rebound pushes off the wall (stick
    /// down or none: straight away; left/right: 89 deg from away).
    fn plan_jump(&self, ground: &Ground, dir: Option<Dir>) -> Option<(Seq, &'static str)> {
        let n = self.hold.wall;
        let stick = match dir {
            None => Vec2::ZERO,
            Some(Dir::Down) => n,
            Some(Dir::Up) => -n,
            Some(Dir::Left) => -right_of(n),
            Some(Dir::Right) => right_of(n),
        };
        let wj = human::ledge::wall_jump(stick, n);
        if let Some(side @ (Dir::Left | Dir::Right)) = dir {
            if let Some(s) = self.side_jump(ground, side) {
                return Some(s);
            }
        }
        if wj.leap_first {
            if let Some(s) = self.leap_up(ground) {
                return Some(s);
            }
        }
        let away = wj.rebound?;
        // retail rebound: the preparation clip pushes off in place (0.2 s),
        // then a targeted jump along `away` (player.rs, Outcome::Eject).
        // Ours: none from a free hang.
        if self.stance == Stance::HangFree {
            return None;
        }
        // retail is InAir on the frame after the input (2026-12-06 `eject`
        // traces): the push-off happens in the flight, so no preparation
        // clip here; the empty sequence ends on the next tick
        let yaw = self.yaw;
        Some((Seq::new(&[], self.pos, self.pos, yaw, yaw, Then::Eject(away)), "back eject"))
    }

    /// The leap to a hold 0.9-2.6 m above.
    fn leap_up(&self, ground: &Ground) -> Option<(Seq, &'static str)> {
        let n = self.hold.wall;
        let hand = hands_of(self.pos, n, self.stance);
        let yaw = self.yaw;
        let (hold, point) = ground.jump_hold(&self.hold, hand, n, Dir::Up, 0.9, 2.6)?;
        let stance = ground.hang_stance(point, hold.wall);
        let to = entity_for(point, hold.wall, stance);
        // clip by rise: 120 / 180 / 240 cm (the root rises exactly that)
        let rise = (point.z - hand.z) * 100.0;
        let k = [120, 180, 240]
            .into_iter()
            .min_by(|a, b| (*a as f32 - rise).abs().total_cmp(&(*b as f32 - rise).abs()))
            .unwrap();
        let clips: Vec<&'static str> = if self.stance == Stance::Climb {
            ["_start", "", "_tr_hangwall"]
                .iter()
                .map(|s| leak(format!("xx_h_climbing_climb1m_jump_straight_{k}cm_jump_targeted{s}")))
                .collect()
        } else {
            ["_start", ""].iter().map(|s| leak(format!("xx_h_climbing_hangwall_jump_straight_{k}cm_jump_targeted{s}"))).collect()
        };
        Some((Seq::new(&clips, self.pos, to, yaw, yaw_into(hold.wall), Then::Hold(stance, hold)), "leap up"))
    }

    /// The jump to a hold 0.5-2.6 m along the wall to the `side`.
    fn side_jump(&self, ground: &Ground, side: Dir) -> Option<(Seq, &'static str)> {
        let n = self.hold.wall;
        let hand = hands_of(self.pos, n, self.stance);
        let yaw = self.yaw;
        let (hold, point) = ground.jump_hold(&self.hold, hand, n, side, 0.5, 2.6)?;
        let stance = ground.hang_stance(point, hold.wall);
        let to = entity_for(point, hold.wall, stance);
        // _2 carries the root 1.50 m sideways, _3 2.25 m
        let lat = (point - hand).truncate().dot(right_of(n)).abs();
        let k = if lat > 1.875 { 3 } else { 2 };
        let from = match self.stance {
            Stance::Climb => "climb1m",
            Stance::HangWall => "hangwall",
            Stance::HangFree => "hangfree",
        };
        let sname = if side == Dir::Left { "left" } else { "right" };
        let clips: Vec<&'static str> =
            ["a", "b", "c"].iter().map(|s| leak(format!("xx_h_climbing_{from}_tr_hangwall_{sname}_{k}_{s}"))).collect();
        Some((Seq::new(&clips, self.pos, to, yaw, yaw_into(hold.wall), Then::Hold(stance, hold)), "side jump"))
    }

    /// The move for stick direction `dir` from the current hold, if any.
    fn plan(&self, ground: &Ground, dir: Dir) -> Option<(Seq, &'static str)> {
        let n = self.hold.wall;
        let hand = hands_of(self.pos, n, self.stance);
        let yaw = self.yaw;
        let seq = |clips: &[&'static str], to: Vec3, yaw1: f32, then: Then| Seq::new(clips, self.pos, to, yaw, yaw1, then);
        let hold_at = |stance: Stance, hold: Hold, point: Vec3| {
            (entity_for(point, hold.wall, stance), yaw_into(hold.wall), Then::Hold(stance, hold))
        };
        let d = [Dir::Up, Dir::Down, Dir::Left, Dir::Right].iter().position(|x| *x == dir).unwrap();
        let (dname, hname) = [("u", "lhand"), ("d", "lhand"), ("l", "lhand"), ("r", "rhand")][d];
        let triple = |dist: f32| -> [&'static str; 3] {
            let k = if dist > 1.5 { 3 } else { 2 };
            [
                leak(format!("xx_h_climb_1m_tr_climb_{dname}_{hname}_{k}")),
                leak(format!("xx_h_climb_{dname}_{hname}_{k}")),
                leak(format!("xx_h_climb_{dname}_{hname}_{k}_tr_climb_1m")),
            ]
        };
        match (self.stance, dir) {
            (Stance::Climb, _) => {
                if let Some((hold, point)) = ground.next_hold(hand, n, dir) {
                    // up onto a ledge: hang from it
                    if dir == Dir::Up && hold.top {
                        let (to, y1, then) = hold_at(Stance::HangWall, hold, point);
                        return Some((seq(&["xx_l_climb_1m_u_hangwall"], to, y1, then), "climb to hang"));
                    }
                    // down onto a hold with nothing below it for the feet:
                    // hang from it against the wall
                    if dir == Dir::Down && ground.next_hold(point, hold.wall, Dir::Down).is_none() {
                        let (to, y1, then) = hold_at(Stance::HangWall, hold, point);
                        let clips = [
                            "xx_h_climbing_climb1m_tr_hangwall_down_2_a",
                            "xx_h_climbing_climb1m_tr_hangwall_down_2_b",
                            "xx_h_climbing_climb1m_tr_hangwall_down_2_c",
                        ];
                        return Some((seq(&clips, to, y1, then), "climb down to hang"));
                    }
                    let (to, y1, then) = hold_at(Stance::Climb, hold, point);
                    return Some((seq(&triple(to.distance(self.pos)), to, y1, then), "climb"));
                }
                match dir {
                    // the hands are on the top edge already: hang from it
                    Dir::Up if self.hold.top => {
                        let (to, y1, then) = hold_at(Stance::HangWall, self.hold, self.hold.nearest(hand));
                        Some((seq(&["xx_l_climb_1m_u_hangwall"], to, y1, then), "climb to hang"))
                    }
                    Dir::Down => match ground.floor_below(self.pos + Vec3::Z * 0.2) {
                        // close above the ground: step down
                        Some(f) if self.pos.z - f < 1.0 => {
                            let to = (self.pos + (n * 0.3).extend(0.0)).with_z(f);
                            Some((seq(&["xx_l_climb_1m_tr_h_wait_hipm_footl_a"], to, yaw, Then::Stand), "step down"))
                        }
                        _ => Some((seq(&[], self.pos, yaw, Then::Drop((n * 1.0).extend(0.0))), "let go")),
                    },
                    Dir::Left | Dir::Right => {
                        // at the bottom: step off sideways
                        let side = right_of(n) * if dir == Dir::Left { -1.0 } else { 1.0 };
                        let spot = self.pos + (side * 1.0 + n * 0.5).extend(0.0);
                        let f = ground.floor_below(spot + Vec3::Z * 0.3)?;
                        (self.pos.z - f < 1.0 && ground.sweep_wall(self.pos + Vec3::Z * 0.5, side * 1.0, crate::ground::BODY_RADIUS).is_none()).then(|| {
                            let clips: [&'static str; 2] = if dir == Dir::Left {
                                ["xx_l_climb_1m_to_groundentry_left", "xx_l_climb_1m_to_groundentry_left_tr_h_wait_footl"]
                            } else {
                                ["xx_l_climb_1m_to_groundentry_right", "xx_l_climb_1m_to_groundentry_right_tr_h_wait_footr"]
                            };
                            (seq(&clips, spot.with_z(f), yaw, Then::Stand), "step off")
                        })
                    }
                    _ => None,
                }
            }
            (hang, Dir::Up) => {
                // pull up over the top onto the ground behind the edge
                // (retail Pullup: to the waist, the knee, then on the feet;
                // the passover clips are retail's vault, not this)
                if let Some(spot) = ground.pullup_spot(&self.hold, hand) {
                    let clips: &[&'static str] = if hang == Stance::HangWall {
                        &["xx_h_hangwall_tr_hangknee_footl_a", "xx_h_hangwall_tr_hangknee_footl_b", "xx_h_hangknee_footl_tr_freestep_entry_footl"]
                    } else {
                        &["xx_h_hangfree_tr_hangwaist_a", "xx_h_hangfree_tr_hangwaist_b", "xx_h_hangwaist_tr_hangknee_footl", "xx_h_hangknee_footl_tr_freestep_entry_footl"]
                    };
                    return Some((seq(clips, spot, yaw, Then::Stand), "pull-up"));
                }
                if hang == Stance::HangWall {
                    let (hold, point) = ground.next_hold(hand, n, Dir::Up)?;
                    let (to, y1, then) = hold_at(Stance::Climb, hold, point);
                    let k = if to.distance(self.pos) > 1.5 { 3 } else { 2 };
                    let clips: Vec<&'static str> =
                        ["a", "b", "c"].iter().map(|s| leak(format!("xx_h_climbing_hangwall_tr_climb1m_up_l_hand_{k}_{s}"))).collect();
                    return Some((seq(&clips, to, y1, then), "hang to climb"));
                }
                None
            }
            (hang, Dir::Down) => {
                if hang == Stance::HangWall {
                    if let Some((hold, point)) = ground.next_hold(hand, n, Dir::Down) {
                        let (to, y1, then) = hold_at(Stance::Climb, hold, point);
                        return Some((seq(&["xx_h_hangwall_d_climb_1m"], to, y1, then), "hang down to climb"));
                    }
                }
                // nothing below: retail keeps hanging (a 0.3 s S in the
                // 2026-12-06 `climb` traces); letting go is the drop button
                // (`Climb::update` `release`). How long retail would need the
                // stick held, if at all, is unknown: ours never lets go on it.
                if !HANG_DOWN_LETS_GO {
                    return None;
                }
                // let go: retail `HumanLedge::ReleaseToInAir` (00d86ac2) plays
                // these drop actions and the fall goes on at the clip's end
                // velocity (no push off the wall)
                let (clip, to, v) = if hang == Stance::HangWall {
                    ("xx_h_hangwall_tr_fall_a", self.pos + (n * 0.3).extend(0.0) - Vec3::Z * 1.0, -Vec3::Z * HANGWALL_DROP_SPEED)
                } else {
                    ("xx_h_hangfree_tr_fall_a", self.pos, Vec3::ZERO)
                };
                Some((seq(&[clip], to, yaw, Then::Drop(v)), "drop"))
            }
            (hang, side) => {
                let sign = if side == Dir::Left { -1.0 } else { 1.0 };
                let wall = if hang == Stance::HangWall { "hangwall" } else { "hangfree" };
                let sname = if side == Dir::Left { "left" } else { "right" };
                match ground.shimmy(&self.hold, hand, sign) {
                    Some(Shimmy::Along(hold, point)) => {
                        let (to, y1, then) = hold_at(hang, hold, point);
                        let clips = [
                            leak(format!("xx_h_{wall}_strafe_{sname}_050cm_open")),
                            leak(format!("xx_h_{wall}_strafe_{sname}_050cm_close")),
                        ];
                        Some((seq(&clips, to, y1, then), "shimmy"))
                    }
                    Some(Shimmy::Corner(hold, point, outer)) => {
                        let (to, y1, then) = hold_at(hang, hold, point);
                        let kind = if outer { "out" } else { "in" };
                        let clip = leak(format!("xx_h_{wall}_corner_{sname}_090_{kind}"));
                        Some((seq(&[clip], to, y1, then), if outer { "outer corner" } else { "inner corner" }))
                    }
                    None => None,
                }
            }
        }
    }
}

/// Clip names live as long as the program (a few dozen distinct ones).
fn leak(s: String) -> &'static str {
    use std::sync::Mutex;
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut names = NAMES.lock().unwrap();
    if let Some(n) = names.iter().find(|n| **n == s) {
        return n;
    }
    let n: &'static str = Box::leak(s.into_boxed_str());
    names.push(n);
    n
}

impl Seq {
    fn new(clips: &[&'static str], from: Vec3, to: Vec3, yaw0: f32, yaw1: f32, then: Then) -> Seq {
        // an empty sequence ends at once (on the wait pose)
        let clips: Vec<&'static str> = if clips.is_empty() { vec!["xx_h_hangwall_wait"] } else { clips.to_vec() };
        let empty = clips == ["xx_h_hangwall_wait"];
        Seq {
            names: clips.iter().map(|s| s.to_string()).collect(),
            clips,
            stage: 0,
            t: if empty { f32::INFINITY } else { 0.0 },
            from,
            to,
            yaw0,
            yaw1,
            then,
            rate: 1.0,
            timed: None,
        }
    }
}

/// Where a shimmy goes.
#[derive(Clone, Copy, Debug)]
pub enum Shimmy {
    /// Along the edge (or one continuing it) to this point.
    Along(Hold, Vec3),
    /// Round a 90 degree corner onto another edge: outer (convex) or
    /// inner.
    Corner(Hold, Vec3, bool),
}

/// One shimmy step (an open + close strafe pair), metres.
pub const SHIMMY_STEP: f32 = 1.0;

/// Back eject push-off speed, m/s: `xx_h_rebound_footl_tr_fall` moves the
/// root 0.80 m back in 0.467 s.
pub const EJECT_SPEED: f32 = 0.8 / 0.467;

/// Retail walling test constants (`HumanJumpDetector::DoWallingRaycastTest`,
/// `CalculateWallingRaycastDirDepth`).
pub const WALLING_RAY_HEIGHT: f32 = 1.3;
pub const WALLING_RAY_DEPTH: f32 = 1.5;

/// Largest angle between the move direction and the wall's inward normal
/// a wall run accepts at `speed` m/s: 45 degrees when nearly still, else
/// from 0.5 rad at 1 m/s down to 1 - cos 50 = 0.357 rad at 6 m/s.
pub fn walling_tolerance(speed: f32) -> f32 {
    if speed <= 0.35 {
        return std::f32::consts::FRAC_PI_4;
    }
    let (a, b) = (0.5, 50f32.to_radians().cos());
    let f = if speed < 1.0 {
        a
    } else if speed > 6.0 {
        b
    } else {
        a + (b - a) * (speed - 1.0) / 5.0
    };
    1.0 - f
}

/// How far off square a wall can be for a wall run or a mount: the largest
/// angle between the stick and straight into the wall. Ours (the user's
/// playtest): retail's wall-run cone is much tighter, 20-29 deg at a run and
/// measured against the move rather than the stick ([`walling_tolerance`]).
/// Entries then go squarely into the wall found.
pub const CLIMB_CONE: f32 = std::f32::consts::FRAC_PI_3;
/// Heights the walls are looked for at, metres above the feet: the retail
/// walling ray, and low enough for a wall shorter than that.
const CLIMB_RAY_HEIGHTS: [f32; 2] = [WALLING_RAY_HEIGHT, 0.7];

/// Hold height above the feet a wall run reaches (the 251 cm and 430 cm
/// grabs; lower edges are climbed or jumped onto).
pub const WALL_RUN_REACH: (f32, f32) = (1.6, 4.4);

/// Wall Runner (retail `HumanWalling::UpdateHumanWallingMain` 0122f968, the
/// perk flag `HumanWallingData+0x21` from `DoEnterWallingVertical`; AC RE
/// Memory `acbmp_wallrunner_investigation`). Heights above the feet the run
/// started from (the entry clip has risen 1.0 m when the scans run):
/// - the low scan at the end of the entry (box 0.4 below to 1.1 above the
///   feet, edges at least 0.25 up): a hold here is grabbed without the perk's
///   step, [`WALL_RUNNER_LOW`];
/// - with nothing there, the perk's scan (1.5 m back, 3.5 m up, 2.1 m tall,
///   edges 0.25..5 above): a top edge in [`WALL_RUNNER_SCAN`] plays the long
///   step;
/// - after it the ledge tests run 2.0 m higher: [`WALL_RUNNER_REACH`] (tests
///   1 and 3 stop at the scan box, 2.95 m over the feet; test 2 at 3.1 m).
pub const WALL_RUNNER_LOW: (f32, f32) = (1.25, 2.1);
pub const WALL_RUNNER_SCAN: (f32, f32) = (4.5, 6.0);
pub const WALL_RUNNER_REACH: (f32, f32) = (3.5, 6.0);
/// The perk's step, action 0x89587CC9 (block `AC2MP_Abilities`): 0.4 s,
/// 2.0 m up, against the plain step's 0.133 s and 0.5 m.
const WALL_RUNNER_STEP_CLIP: &str = "IDxx_h_wallingfront_step1_300_footr";
const WALL_RUNNER_STEP_RISE: f32 = 2.0;

/// Hold queries on the map's guidance edges.
impl Ground {
    fn holds_near(&self, p: Vec3, r: f32) -> impl Iterator<Item = &Hold> + '_ {
        let (c0, c1) = (cell(p.truncate() - Vec2::splat(r)), cell(p.truncate() + Vec2::splat(r)));
        let mut ids: Vec<u32> =
            (c0.0..=c1.0).flat_map(|x| (c0.1..=c1.1).map(move |y| (x, y))).filter_map(|k| self.hold_grid.get(&k)).flatten().copied().collect();
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter().filter(|&i| self.hold_live(i)).map(|i| &self.holds[i as usize])
    }

    /// Holds with an edge point within `r` of `p` horizontally (debugging,
    /// tests).
    pub fn holds_around(&self, p: Vec3, r: f32) -> Vec<Hold> {
        self.holds_near(p, r).filter(|h| (h.nearest(p) - p).truncate().length() < r).copied().collect()
    }

    /// The outward normal of a wall the stick `push` (flat, unit) is going
    /// into, looking along the stick and the facing `fwd`, within
    /// [`CLIMB_CONE`] of square.
    pub fn climb_wall(&self, pos: Vec3, fwd: Vec2, push: Vec2) -> Option<Vec2> {
        let cone = CLIMB_CONE.cos();
        CLIMB_RAY_HEIGHTS.iter().find_map(|&h| {
            let origin = pos + Vec3::Z * h;
            [push, fwd]
                .iter()
                .filter_map(|d| self.sweep_wall(origin, *d * WALLING_RAY_DEPTH, 0.0))
                .map(|x| x.1)
                .find(|n| push.dot(-*n) >= cone)
        })
    }

    /// Room to swing on a pole above an entity at `pos` (`n` flat, along the
    /// swing): nothing within [`SWING_ROOM`] either way at the body's height.
    pub fn swing_room(&self, pos: Vec3, n: Vec2) -> bool {
        [n, -n].iter().all(|d| [0.5, 1.5].iter().all(|&h| self.sweep_wall(pos + Vec3::Z * h, *d * SWING_ROOM, 0.0).is_none()))
    }

    /// Why a guidance edge is no hold (`None`: it is one), testing the point
    /// `q` on it with `n` the wall's outward normal (ours, standing in for
    /// retail's `ValidateAnchorPoints`, which works from data we don't read).
    /// Guidance marks every edge where a wall meets another face, which is
    /// more than holds: `concave`: the wall's foot, wall rising above the edge
    /// and the floor carrying on outward, so there is nothing to hang from
    /// and the hands would sit in the corner; `buried`: another surface stands over 0.35 m proud of the
    /// edge, so a body there is inside it; `no collision`: nothing solid at
    /// the edge at all.
    pub fn hold_fault(&self, q: Vec3, n: Vec2) -> Option<&'static str> {
        let out = |d: f32, down: f32| q + (n * d).extend(-down);
        let floor_out = self.floor_below(out(0.25, -0.1)).is_some_and(|f| (f - q.z).abs() < 0.25);
        if floor_out && self.ray(out(0.3, -0.1), (-n * 0.5).extend(0.0)).is_some() {
            return Some("concave");
        }
        if self.ray(out(0.9, 0.1), (-n * 0.55).extend(0.0)).is_some() {
            return Some("buried");
        }
        if self.ray(out(0.3, 0.05), (-n * 0.6).extend(0.0)).is_none() && self.ray(out(-0.05, -0.3), Vec3::Z * -0.6).is_none() {
            return Some("no collision");
        }
        None
    }

    /// A pole to swing on for a jump from feet at `pos` running along `fwd`,
    /// `min..=max` m ahead and within 0.7 m of the line, with its grab point
    /// at least 0.25 m in from the ends.
    pub fn bar_hold(&self, pos: Vec3, fwd: Vec2, min: f32, max: f32) -> Option<(Hold, Vec3)> {
        let mid = pos + (fwd * (min + max) * 0.5).extend(0.0);
        self.holds_near(mid, (max - min) * 0.5 + 0.7)
            .filter(|h| h.bar && h.wall.dot(fwd) < -0.5)
            .filter_map(|h| {
                let m = (0.25 / h.length().max(1e-3)).min(0.5);
                let q = h.at(h.param(mid).clamp(m, 1.0 - m));
                let d = (q - pos).truncate();
                let ahead = d.dot(fwd);
                ((min..=max).contains(&ahead) && d.perp_dot(fwd).abs() < 0.7).then_some((ahead, *h, q))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| (x.1, x.2))
    }

    /// An edge to hang from behind feet at `pos` at the top of a wall run
    /// that found nothing to grab, `away` being the way off the wall: an
    /// overhang's front edge facing the same way as the wall (an awning, a
    /// balcony), 0.3-1.8 m back, within 0.7 m to the side and 1.8-3.0 m above
    /// the feet. Retail (2026-12-05 trace, the `railing` start 34.5,-54.38):
    /// the wall run at x 38.3 comes back 1.07 m and hangs from the awning
    /// edge at x 37.05, z 3.95 (hands 2.5 m over the feet at the top of the
    /// run), through `HumanWalling`'s walling-end JumpToTarget (011d29ae).
    /// The window is ours, from that one site.
    pub fn overhead_behind(&self, pos: Vec3, away: Vec2) -> Option<(Hold, Vec3)> {
        self.holds_near(pos, 2.2)
            .filter(|h| h.wall.dot(away) > 0.7)
            .filter_map(|h| {
                let q = h.nearest(pos);
                let d = (q - pos).truncate();
                let back = d.dot(away);
                ((0.3..=1.8).contains(&back) && d.perp_dot(away).abs() < 0.7 && (1.8..=3.0).contains(&(q.z - pos.z))).then_some((back, *h, q))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| (x.1, x.2))
    }

    /// The top edge a leap arriving at feet `pos`, facing `fwd`, runs up
    /// against: an edge with floor behind it, up to `reach` m ahead, from just
    /// under the feet to 2.2 m above them (the hand band's top).
    pub fn top_hold(&self, pos: Vec3, fwd: Vec2, reach: f32) -> Option<(Hold, Vec3)> {
        self.holds_near(pos, reach + 0.3)
            .filter(|h| h.top && !h.bar && h.wall.dot(fwd) < -0.5)
            .filter_map(|h| {
                let q = h.nearest(pos);
                let d = (q - pos).truncate();
                let dz = q.z - pos.z;
                let ahead = d.dot(fwd);
                (ahead > -0.1 && ahead <= reach && d.perp_dot(fwd).abs() < 0.7 && (-0.3..=2.2).contains(&dz)).then_some((d.length(), *h, q))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| (x.1, x.2))
    }

    /// Retail wall-run test from feet at `pos` facing `fwd` moving at
    /// `vel` (m/s): a horizontal ray 1.5 m ahead at 1.3 m must hit a wall
    /// that faces the move closely enough ([`walling_tolerance`]) with
    /// nothing in the way at knee height. Returns the hit and the wall's
    /// outward normal.
    pub fn wall_ahead(&self, pos: Vec3, fwd: Vec2, vel: Vec2) -> Option<(Vec3, Vec2)> {
        let origin = pos + Vec3::Z * WALLING_RAY_HEIGHT;
        let (f, n) = self.sweep_wall(origin, fwd * WALLING_RAY_DEPTH, 0.0)?;
        let hit = origin + (fwd * WALLING_RAY_DEPTH * f).extend(0.0);
        let speed = vel.length();
        let against = if speed > 0.35 { vel / speed } else { fwd };
        if against.dot(-n).clamp(-1.0, 1.0).acos() > walling_tolerance(speed) {
            return None;
        }
        // knee-high clearance up to half a metre off the wall
        let short = (hit.truncate() + n * 0.5) - origin.truncate();
        if short.dot(fwd) > 0.0 && self.sweep_wall(origin - Vec3::Z * 1.0, short, 0.0).is_some() {
            return None;
        }
        Some((hit, n))
    }

    /// Room to hang from the hold point `q` on a wall facing `n`: nothing
    /// 0.35-0.9 m out from the hold, 0.35 m and 1 m under the hands (the
    /// arms and the body). A wall face up to 0.35 m proud of its edge (a
    /// cornice, a plinth) counts as clear; a hold tucked behind another
    /// object (a beam under an eave) does not. The hold queries rank clear
    /// holds first and take a blocked one only when nothing else is in
    /// reach (ours; retail validates its climb anchors, `ValidateAnchorPoints`).
    pub fn hang_clear(&self, q: Vec3, n: Vec2) -> bool {
        [0.35, 1.0].iter().all(|&down| {
            let o = q + (n * 0.9).extend(-down);
            self.ray(o, (-n * 0.55).extend(0.0)).is_none()
        })
    }

    /// The hold a wall run up the wall at `hit` (outward normal `n`) from
    /// feet at height `feet` grabs: the lowest edge on that wall within
    /// half a metre sideways, [`WALL_RUN_REACH`] above the feet, from 0.4 m
    /// into the wall to 0.7 m out of it (an eave or beam over a recessed
    /// wall face), with room to hang ([`Self::hang_clear`]).
    ///
    /// `wall_runner`: the perk is equipped. With no hold in the low scan and a
    /// top edge in [`WALL_RUNNER_SCAN`], the run takes the long step and grabs
    /// the lowest hold in [`WALL_RUNNER_REACH`] instead; the `bool` says so.
    pub fn wall_run_hold(&self, hit: Vec3, n: Vec2, feet: f32, wall_runner: bool) -> Option<(Hold, Vec3, bool)> {
        let normal = || self.wall_run_hold_in(hit, n, feet, WALL_RUN_REACH, false);
        if !wall_runner || self.wall_run_hold_in(hit, n, feet, WALL_RUNNER_LOW, false).is_some() || self.wall_run_hold_in(hit, n, feet, WALL_RUNNER_SCAN, true).is_none() {
            return normal().map(|(h, q)| (h, q, false));
        }
        self.wall_run_hold_in(hit, n, feet, WALL_RUNNER_REACH, false).map(|(h, q)| (h, q, true)).or_else(|| normal().map(|(h, q)| (h, q, false)))
    }

    /// The lowest hold [`Self::wall_run_hold`] takes with its edge `reach`
    /// above `feet` (`top`: edges with floor on top only).
    fn wall_run_hold_in(&self, hit: Vec3, n: Vec2, feet: f32, reach: (f32, f32), top: bool) -> Option<(Hold, Vec3)> {
        let right = right_of(n);
        self.holds_near(hit, 1.0)
            .filter(|h| h.wall.dot(n) > 0.7 && (h.top || !top))
            .filter_map(|h| {
                let q = h.nearest(hit);
                let d = (q - hit).truncate();
                let dz = q.z - feet;
                (d.dot(right).abs() < 0.5 && (-0.4..0.7).contains(&d.dot(n)) && (reach.0..=reach.1).contains(&dz)).then(|| ((!self.hang_clear(q, h.wall), dz), *h, q))
            })
            .min_by(|a, b| a.0 .0.cmp(&b.0 .0).then(a.0 .1.total_cmp(&b.0 .1)))
            .map(|x| (x.1, x.2))
    }

    /// Retail vertical-stance climb entry from feet at `pos` facing `fwd`:
    /// a foot hold 0.95 m ahead within 0.6 m of the feet's height (searched
    /// at 0, +0.6 and -0.6 m) on a wall facing us, and a hand hold 1.2 m
    /// above it. Returns the hand hold and its point.
    pub fn climb_entry(&self, pos: Vec3, fwd: Vec2) -> Option<(Hold, Vec3)> {
        let side = Vec2::new(fwd.y, -fwd.x);
        let ahead = pos + (fwd * 0.95).extend(0.0);
        let facing = |h: &Hold| h.wall.dot(fwd) < -std::f32::consts::FRAC_1_SQRT_2;
        // inside the entry box: 0.75 m either side, 0..1.2 m ahead,
        // -0.9..2.1 m up
        let in_box = |q: Vec3| {
            let d = q - pos;
            d.truncate().dot(side).abs() <= 0.75 && (0.0..=1.2).contains(&d.truncate().dot(fwd)) && (-0.9..=2.1).contains(&d.z)
        };
        for dz in [0.0, 0.6, -0.6] {
            let probe = ahead + Vec3::Z * dz;
            let feet = self
                .holds_near(probe, 1.0)
                .filter(|h| facing(h))
                .map(|h| (h.nearest(probe), *h))
                .filter(|(q, _)| in_box(*q) && q.distance(probe) < 0.75)
                .min_by(|a, b| a.0.distance(probe).total_cmp(&b.0.distance(probe)));
            let Some((fq, fh)) = feet else { continue };
            let up = fq + Vec3::Z * 1.2;
            let hands = self
                .holds_near(up, 1.0)
                .filter(|h| h.wall.dot(fh.wall) > 0.8)
                .map(|h| (h.nearest(up), *h))
                .filter(|(q, _)| q.distance(up) < 0.3)
                .min_by(|a, b| a.0.distance(up).total_cmp(&b.0.distance(up)));
            if let Some((hq, hh)) = hands {
                return Some((hh, hq));
            }
        }
        // the floor at the wall's foot does for a foot hold (ours: guidance
        // marks that corner too, but as an edge it's no hold, see
        // `hold_fault`): hands 1.2 m over the feet on the wall in front
        let (f, n) = self.sweep_wall(pos + Vec3::Z * 0.3, fwd * 1.2, 0.0)?;
        let up = pos + (fwd * 1.2 * f).extend(1.2);
        self.holds_near(up, 1.0)
            .filter(|h| h.wall.dot(n) > 0.8)
            .map(|h| (h.nearest(up), *h))
            .filter(|(q, _)| q.distance(up) < 0.3)
            .min_by(|a, b| a.0.distance(up).total_cmp(&b.0.distance(up)))
            .map(|(q, h)| (h, q))
    }

    /// Hanging from `point` on a wall facing `n`: against the wall when
    /// there is wall below the hands for the feet, else free.
    pub fn hang_stance(&self, point: Vec3, n: Vec2) -> Stance {
        let o = point + (n * 0.6).extend(0.0) - Vec3::Z * 0.9;
        if self.sweep_wall(o, -n * 1.0, 0.0).is_some() {
            Stance::HangWall
        } else {
            Stance::HangFree
        }
    }

    /// A hold for a wall jump from `hand` on `from` (wall facing `n`)
    /// towards `dir`, `min..=max` m away that way (up: rise; sides: along
    /// the wall), on the same wall plane; the hands land at least 0.25 m
    /// in from the target edge's ends.
    pub fn jump_hold(&self, from: &Hold, hand: Vec3, n: Vec2, dir: Dir, min: f32, max: f32) -> Option<(Hold, Vec3)> {
        let right = right_of(n);
        let axis = match dir {
            Dir::Up => Vec3::Z,
            Dir::Down => -Vec3::Z,
            Dir::Left => (-right).extend(0.0),
            Dir::Right => right.extend(0.0),
        };
        let vertical = axis.z.abs() > 0.5;
        let probe = hand + axis * (min + max) * 0.5;
        self.holds_near(probe, max)
            .filter(|h| h.wall.dot(n) > 0.8 && !same(h, from))
            .filter_map(|h| {
                let m = (0.25 / h.length().max(1e-3)).min(0.5);
                let q = h.at(h.param(hand + axis * min).clamp(m, 1.0 - m));
                let d = q - hand;
                let along = d.dot(axis);
                let off = d - axis * along;
                let out = off.truncate().dot(n).abs();
                let cross = if vertical { off.truncate().dot(right).abs() } else { off.z.abs() };
                let ok = (min..=max).contains(&along) && out < 0.35 && cross < if vertical { 0.5 } else { 0.6 };
                ok.then(|| ((!self.hang_clear(q, h.wall), along), *h, q))
            })
            .min_by(|a, b| a.0 .0.cmp(&b.0 .0).then(a.0 .1.total_cmp(&b.0 .1)))
            .map(|x| (x.1, x.2))
    }

    /// Low profile at a drop: the top edge near the feet at `pos` that
    /// walking along `dir` steps off (its wall faces `dir`), and the hands
    /// point on it.
    pub fn ledge_hold(&self, pos: Vec3, dir: Vec2) -> Option<(Hold, Vec3)> {
        self.holds_near(pos, 1.5)
            .filter(|h| h.top && h.wall.dot(dir) > 0.7)
            .filter_map(|h| {
                let m = (0.25 / h.length().max(1e-3)).min(0.5);
                let q = h.at(h.param(pos).clamp(m, 1.0 - m));
                let d = q - pos;
                let ahead = d.truncate().dot(dir);
                let ok = (-0.3..=0.9).contains(&ahead) && d.truncate().perp_dot(dir).abs() < 0.6 && (-0.3..=0.2).contains(&d.z);
                ok.then_some((d.length(), *h, q))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| (x.1, x.2))
    }

    /// A hold to grab while falling at `pos` facing `fwd`: a wall edge
    /// facing us up to `reach` m ahead (retail probe
    /// [`crate::human::in_air::GRASP_PROBE`]) and within 0.7 m to the side,
    /// 1.3-2.2 m above the feet (hand height).
    pub fn catch_hold(&self, pos: Vec3, fwd: Vec2, reach: f32) -> Option<Hold> {
        self.holds_near(pos, reach + 0.3)
            .filter(|h| h.wall.dot(fwd) < -0.5)
            .filter_map(|h| {
                let q = h.nearest(pos);
                let d = (q - pos).truncate();
                let dz = q.z - pos.z;
                let ahead = d.dot(fwd);
                (ahead > -0.1 && ahead <= reach && d.perp_dot(fwd).abs() < 0.7 && (1.3..=2.2).contains(&dz)).then(|| ((!self.hang_clear(q, h.wall), d.length()), *h))
            })
            .min_by(|a, b| a.0 .0.cmp(&b.0 .0).then(a.0 .1.total_cmp(&b.0 .1)))
            .map(|x| x.1)
    }

    /// Hold for a targeted jump to a hang (retail `HumanInAir::CheckForTargetedLedgeGrab`
    /// 0131c1e4 grabs the edge the jump targeted): a wall edge facing us,
    /// `min..=max` m ahead of `pos` along `fwd` and within 0.7 m of the line,
    /// with its grab point. Nearest first; ties by the list order.
    pub fn hang_hold(&self, pos: Vec3, fwd: Vec2, min: f32, max: f32) -> Option<(Hold, Vec3)> {
        let mid = pos + (fwd * (min + max) * 0.5).extend(0.0);
        self.holds_near(mid, (max - min) * 0.5 + 0.7)
            .filter(|h| h.wall.dot(fwd) < -0.5)
            .filter_map(|h| {
                let q = h.nearest(mid);
                let d = (q - pos).truncate();
                let ahead = d.dot(fwd);
                ((min..=max).contains(&ahead) && d.perp_dot(fwd).abs() < 0.7).then(|| ((!self.hang_clear(q, h.wall), ahead), *h, q))
            })
            .min_by(|a, b| a.0 .0.cmp(&b.0 .0).then(a.0 .1.total_cmp(&b.0 .1)))
            .map(|x| (x.1, x.2))
    }

    /// The next hold from hands at `hand` on a wall facing `n`, moving
    /// `dir`: an edge on the same wall plane, 0.5-2 m away that way.
    pub fn next_hold(&self, hand: Vec3, n: Vec2, dir: Dir) -> Option<(Hold, Vec3)> {
        let right = right_of(n);
        let probe = match dir {
            Dir::Up => hand + Vec3::Z * 1.2,
            Dir::Down => hand - Vec3::Z * 1.2,
            Dir::Left => hand - (right * 1.2).extend(0.0),
            Dir::Right => hand + (right * 1.2).extend(0.0),
        };
        self.holds_near(probe, 2.0)
            .filter(|h| h.wall.dot(n) > 0.8)
            .filter_map(|h| {
                let q = h.nearest(probe);
                let d = q - hand;
                let (lat, up, out) = (d.truncate().dot(right), d.z, d.truncate().dot(n));
                let ok = out.abs() < 0.35
                    && match dir {
                        Dir::Up => (0.5..=2.0).contains(&up) && lat.abs() < 0.5,
                        Dir::Down => (-2.0..=-0.5).contains(&up) && lat.abs() < 0.5,
                        Dir::Left => (-2.0..=-0.5).contains(&lat) && up.abs() < 0.5,
                        Dir::Right => (0.5..=2.0).contains(&lat) && up.abs() < 0.5,
                    };
                ok.then(|| ((!self.hang_clear(q, h.wall), q.distance(probe)), *h, q))
            })
            .min_by(|a, b| a.0 .0.cmp(&b.0 .0).then(a.0 .1.total_cmp(&b.0 .1)))
            .map(|x| (x.1, x.2))
    }

    /// A shimmy step from hands at `hand` on `hold` towards the
    /// character's right (`sign` 1) or left (-1).
    pub fn shimmy(&self, hold: &Hold, hand: Vec3, sign: f32) -> Option<Shimmy> {
        shimmy_on(hold, hand, sign, &self.holds_near(hand, SHIMMY_STEP + 1.0).copied().collect::<Vec<_>>())
    }

    /// Where hands at `hand` on `hold` pull up to over its top (retail
    /// Ledge Pullup / HandPassOver): floor 0.15-1.2 m behind the edge
    /// (nearest the usual 0.7 m first) within 0.5 m of the edge's height,
    /// centred on a narrow top, with the body's room over it. The edge
    /// need not be flagged a top: any floor behind it at that height will
    /// do (guidance edges on walls whose top face is not walkable data).
    pub fn pullup_spot(&self, hold: &Hold, hand: Vec3) -> Option<Vec3> {
        let n = hold.wall;
        let edge = hold.nearest(hand);
        [0.7, 0.5, 0.9, 0.35, 0.25, 0.15, 1.2].into_iter().find_map(|d| {
            let spot = edge - (n * d).extend(0.0);
            let f = self.floor_below(spot.with_z(edge.z + 0.6)).filter(|f| (f - edge.z).abs() < 0.5)?;
            let (at, _) = self.settle_top(spot.with_z(f), -n);
            (self.headroom(at).is_none() && (at.z - f).abs() < 0.15).then_some(at)
        })
    }

    /// Debug: standing spots from which a hold can be climbed straight
    /// onto, nearest `near` first (spot, facing).
    pub fn mount_spots(&self, near: Vec3, count: usize) -> Vec<(Vec3, Vec2)> {
        let mut out: Vec<(f32, Vec3, Vec2)> = self
            .holds
            .iter()
            .filter_map(|h| {
                let q = (h.a + h.b) / 2.0;
                let stand = q + (h.wall * 0.95).extend(0.0);
                let z = self.floor_below(stand.with_z(q.z + 0.7))?;
                let feet = stand.with_z(z);
                self.climb_entry(feet, -h.wall).map(|_| (feet.distance(near), feet, -h.wall))
            })
            .collect();
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.into_iter().take(count).map(|x| (x.1, x.2)).collect()
    }
}

/// [`Ground::shimmy`] over a given set of nearby holds.
pub fn shimmy_on(hold: &Hold, hand: Vec3, sign: f32, near: &[Hold]) -> Option<Shimmy> {
    let n = hold.wall;
    let dir = right_of(n) * sign;
    let len = hold.length();
    if len < 1e-3 {
        return None;
    }
    let e = (hold.b - hold.a).truncate() / len;
    // edge parameter per metre the way we move
    let s = if e.dot(dir) >= 0.0 { 1.0 / len } else { -1.0 / len };
    let t = hold.param(hand);
    // keep the hands 0.25 m off the end
    let margin = 0.25 / len;
    let end_t = if s > 0.0 { 1.0 - margin } else { margin };
    let room = (end_t - t) / s;
    if room >= 0.3 {
        let step = room.min(SHIMMY_STEP);
        return Some(Shimmy::Along(*hold, hold.at(t + s * step)));
    }
    let end = if s > 0.0 { hold.b } else { hold.a };
    // an edge continuing this one along the same wall: the guidance data
    // splits long edges into pieces that may bend slightly, step a few cm
    // in or out of the wall, or leave a short gap, so the next piece is
    // looked for along the line ahead rather than at one point
    let ahead = end + (dir * 0.4).extend(0.0);
    let next = near
        .iter()
        .filter(|h| h.wall.dot(n) > 0.9 && !same(h, hold))
        .filter_map(|h| {
            let q = h.nearest(ahead);
            let d = q - end;
            let (along, out) = (d.truncate().dot(dir), d.truncate().dot(n));
            // it must carry on past the end, not just touch it
            let reach = (h.a - end).truncate().dot(dir).max((h.b - end).truncate().dot(dir));
            ((-0.3..=0.6).contains(&along) && out.abs() < 0.25 && d.z.abs() < 0.3 && reach > 0.5).then_some((q.distance(ahead), h, q))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((_, h, q)) = next {
        return Some(Shimmy::Along(*h, q));
    }
    // a corner: an edge starting near this end on a wall turned 90 degrees
    near.iter()
        .filter(|h| !same(h, hold) && h.wall.dot(n).abs() < 0.3 && h.length() > 0.6)
        .filter_map(|h| {
            let (near_end, far) = if h.a.distance(end) < h.b.distance(end) { (h.a, h.b) } else { (h.b, h.a) };
            let gap = near_end.distance(end);
            (gap < 0.4 && (near_end.z - end.z).abs() < 0.3).then(|| {
                let outer = h.wall.dot(dir) > 0.0;
                let into = (far - near_end).normalize_or_zero();
                (gap, Shimmy::Corner(*h, near_end + into * 0.35, outer))
            })
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|x| x.1)
        // a dead end: the rest of the way to the margin
        .or_else(|| (room >= 0.1).then(|| Shimmy::Along(*hold, hold.at(end_t))))
}

fn same(a: &Hold, b: &Hold) -> bool {
    a.a.distance(b.a) < 1e-4 && a.b.distance(b.b) < 1e-4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entity_faces_the_wall_with_its_hands_on_the_hold() {
        for stance in [Stance::Climb, Stance::HangWall, Stance::HangFree] {
            for n in [Vec2::X, -Vec2::X, Vec2::Y, Vec2::new(0.6, -0.8)] {
                let yaw = yaw_into(n);
                let facing = Vec2::new(-yaw.sin(), yaw.cos());
                assert!(facing.dot(-n) > 0.999, "{n:?}");
                let hold = Vec3::new(3.0, 4.0, 5.0);
                let e = entity_for(hold, n, stance);
                let (f, u) = stance.hands();
                let hands = e + (facing * f).extend(0.0) + Vec3::Z * u;
                assert!(hands.distance(hold) < 1e-5);
                assert!(hands_of(e, n, stance).distance(hold) < 1e-5);
            }
        }
    }

    #[test]
    fn the_right_hand_side_matches_the_facing() {
        // facing +Y (wall normal -Y) the right is +X
        assert!(right_of(-Vec2::Y).distance(Vec2::X) < 1e-6);
        // facing -X (normal +X) the right is +Y
        assert!(right_of(Vec2::X).distance(Vec2::Y) < 1e-6);
    }

    #[test]
    fn walling_tolerance_follows_the_retail_speed_curve() {
        assert!((walling_tolerance(0.0) - std::f32::consts::FRAC_PI_4).abs() < 1e-6);
        assert!((walling_tolerance(0.5) - 0.5).abs() < 1e-6);
        assert!((walling_tolerance(1.0) - 0.5).abs() < 1e-6);
        assert!((walling_tolerance(6.0) - (1.0 - 50f32.to_radians().cos())).abs() < 1e-6);
        assert!((walling_tolerance(10.0) - walling_tolerance(6.0)).abs() < 1e-6);
        assert!(walling_tolerance(3.0) < walling_tolerance(2.0));
    }

    #[test]
    fn turns_take_the_short_way_round() {
        assert!((turn(3.0, -3.0) - (std::f32::consts::TAU - 6.0)).abs() < 1e-5);
        assert!((turn(0.0, 1.0) - 1.0).abs() < 1e-6);
        assert!((turn(-3.0, 3.0) + (std::f32::consts::TAU - 6.0)).abs() < 1e-5);
    }

    // a wall along x facing -y (we face +y), its top edge 4 m up from x 0
    // to 5, and a wall facing +x from (5, 0) to (5, 5) (outer corner at x 5)
    fn south_wall() -> Hold {
        Hold { a: Vec3::new(0.0, 0.0, 4.0), b: Vec3::new(5.0, 0.0, 4.0), wall: -Vec2::Y, top: true, bar: false }
    }

    #[test]
    fn shimmy_moves_along_the_edge_and_stops_short_of_its_end() {
        let h = south_wall();
        match shimmy_on(&h, Vec3::new(2.0, 0.0, 4.0), 1.0, &[h]) {
            Some(Shimmy::Along(_, p)) => assert!(p.distance(Vec3::new(3.0, 0.0, 4.0)) < 1e-4, "{p:?}"),
            other => panic!("{other:?}"),
        }
        // near the end: a shorter step
        match shimmy_on(&h, Vec3::new(4.2, 0.0, 4.0), 1.0, &[h]) {
            Some(Shimmy::Along(_, p)) => assert!((p.x - 4.75).abs() < 1e-4, "{p:?}"),
            other => panic!("{other:?}"),
        }
        // at the end with nothing beyond
        assert!(shimmy_on(&h, Vec3::new(4.75, 0.0, 4.0), 1.0, &[h]).is_none());
        // left goes the other way
        match shimmy_on(&h, Vec3::new(2.0, 0.0, 4.0), -1.0, &[h]) {
            Some(Shimmy::Along(_, p)) => assert!((p.x - 1.0).abs() < 1e-4),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shimmy_turns_outer_and_inner_corners() {
        let h = south_wall();
        let east = Hold { a: Vec3::new(5.0, 0.0, 4.0), b: Vec3::new(5.0, 5.0, 4.0), wall: Vec2::X, top: true, bar: false };
        match shimmy_on(&h, Vec3::new(4.75, 0.0, 4.0), 1.0, &[h, east]) {
            Some(Shimmy::Corner(c, p, outer)) => {
                assert!(outer);
                assert_eq!(c.wall, Vec2::X);
                assert!(p.distance(Vec3::new(5.0, 0.35, 4.0)) < 1e-4, "{p:?}");
                // outer corner to the right turns left (+90)
                assert!((turn(yaw_into(h.wall), yaw_into(c.wall)) - std::f32::consts::FRAC_PI_2).abs() < 1e-4);
            }
            other => panic!("{other:?}"),
        }
        // a wall coming towards us at x 5 (facing -x): inner corner
        let inner = Hold { a: Vec3::new(5.0, 0.0, 4.0), b: Vec3::new(5.0, -5.0, 4.0), wall: -Vec2::X, top: true, bar: false };
        match shimmy_on(&h, Vec3::new(4.75, 0.0, 4.0), 1.0, &[h, inner]) {
            Some(Shimmy::Corner(c, _, outer)) => {
                assert!(!outer);
                // inner corner to the right turns right (-90)
                assert!((turn(yaw_into(h.wall), yaw_into(c.wall)) + std::f32::consts::FRAC_PI_2).abs() < 1e-4);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shimmy_continues_onto_a_collinear_edge() {
        let h = south_wall();
        let next = Hold { a: Vec3::new(5.1, 0.0, 4.0), b: Vec3::new(8.0, 0.0, 4.0), wall: -Vec2::Y, top: true, bar: false };
        match shimmy_on(&h, Vec3::new(4.75, 0.0, 4.0), 1.0, &[h, next]) {
            Some(Shimmy::Along(c, p)) => {
                assert!(same(&c, &next));
                assert!(p.x > 5.1);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shimmy_continues_onto_a_bent_or_stepped_piece() {
        let h = south_wall();
        // 10 cm out of the wall, bent 20 degrees, starting 0.3 m on
        let d = Vec2::from_angle(20f32.to_radians()).rotate(Vec2::X);
        let a = Vec3::new(5.3, -0.1, 4.05);
        let next = Hold { a, b: a + (d * 3.0).extend(0.0), wall: Vec2::new(d.y, -d.x), top: true, bar: false };
        match shimmy_on(&h, Vec3::new(4.75, 0.0, 4.0), 1.0, &[h, next]) {
            Some(Shimmy::Along(c, _)) => assert!(same(&c, &next)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shimmy_finishes_the_way_to_a_dead_end() {
        let h = south_wall();
        // 0.2 m short of the margin: one last short step, then nothing
        match shimmy_on(&h, Vec3::new(4.55, 0.0, 4.0), 1.0, &[h]) {
            Some(Shimmy::Along(_, p)) => assert!((p.x - 4.75).abs() < 1e-4, "{p:?}"),
            other => panic!("{other:?}"),
        }
    }
}
