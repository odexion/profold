//! What a scene comes to once its script has run: a timeline of moves, looks
//! and captions, asked for the picture at any moment. The viewport and the
//! film both ask it, so they show the same.
//!
//! The view at a time is worked out from the start each time: every move
//! begun by then does its share, in the order the script made them, on what
//! the ones before it left. A move that is over has done exactly all of it,
//! so a view it aims at is hit exactly, and two at once add up.

use std::sync::Arc;

use crate::render::{Camera, Haze};

pub type V = [f64; 3];
pub type M = [V; 3];

pub fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn scale(a: V, k: f64) -> V {
    a.map(|x| x * k)
}
pub fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn length(a: V) -> f64 {
    dot(a, a).sqrt()
}
pub fn unit(a: V) -> Option<V> {
    let l = length(a);
    (l > 1e-9).then(|| scale(a, 1.0 / l))
}
pub fn lerp(a: V, b: V, f: f64) -> V {
    if f >= 1.0 {
        return b;
    }
    add(a, scale(sub(b, a), f))
}
/// `m` times `v`: for a view's rows, a direction of the world's in the view.
pub fn times(m: &M, v: V) -> V {
    [dot(m[0], v), dot(m[1], v), dot(m[2], v)]
}
fn mul(a: &M, b: &M) -> M {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}
fn transpose(a: &M) -> M {
    std::array::from_fn(|i| std::array::from_fn(|j| a[j][i]))
}

/// Squared up again, so that many turns leave a rotation a rotation.
fn square(m: M) -> M {
    let x = unit(m[0]).unwrap_or([1.0, 0.0, 0.0]);
    let y = sub(m[1], scale(x, dot(m[1], x)));
    let y = unit(y).unwrap_or([0.0, 1.0, 0.0]);
    [x, y, cross(x, y)]
}

/// The turn by `angle` radians about unit `a`, counterclockwise seen from
/// its tip.
pub fn turn(a: V, angle: f64) -> M {
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    [
        [
            t * a[0] * a[0] + c,
            t * a[0] * a[1] - s * a[2],
            t * a[0] * a[2] + s * a[1],
        ],
        [
            t * a[0] * a[1] + s * a[2],
            t * a[1] * a[1] + c,
            t * a[1] * a[2] - s * a[0],
        ],
        [
            t * a[0] * a[2] - s * a[1],
            t * a[1] * a[2] + s * a[0],
            t * a[2] * a[2] + c,
        ],
    ]
}

/// A view turned about an axis of its own.
pub fn turned(m: &M, axis: V, angle: f64) -> M {
    square(mul(&turn(axis, angle), m))
}

/// Part way from one view to another by the shortest turn between them.
pub fn slerp(a: &M, b: &M, f: f64) -> M {
    if f >= 1.0 {
        return *b;
    }
    if f <= 0.0 {
        return *a;
    }
    let r = mul(b, &transpose(a));
    let axis = [r[2][1] - r[1][2], r[0][2] - r[2][0], r[1][0] - r[0][1]];
    // By both its sine and its cosine, so small turns and near half turns
    // come out as exactly as the rest.
    let sin = length(axis) * 0.5;
    let cos = (r[0][0] + r[1][1] + r[2][2] - 1.0) * 0.5;
    let angle = sin.atan2(cos);
    let axis = match unit(axis) {
        Some(a) if sin > 1e-7 => a,
        _ if cos > 0.0 => return *b,
        // Half a turn, either way round alike: the longest column of R + I.
        _ => {
            let k = (0..3)
                .max_by(|&i, &j| r[i][i].total_cmp(&r[j][j]))
                .unwrap_or(0);
            let mut col = [r[0][k], r[1][k], r[2][k]];
            col[k] += 1.0;
            unit(col).unwrap_or([0.0, 1.0, 0.0])
        }
    };
    square(mul(&turn(axis, angle * f), a))
}

/// How a move spends its time.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ease {
    Linear,
    /// From rest.
    In,
    /// To rest.
    Out,
    InOut,
}

impl Ease {
    pub const ALL: [(&'static str, Ease); 4] = [
        ("linear", Ease::Linear),
        ("in", Ease::In),
        ("out", Ease::Out),
        ("in-out", Ease::InOut),
    ];

    /// How much of the move is done after a share `t` of its time.
    pub fn at(self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Ease::Linear => t,
            Ease::In => t * t,
            Ease::Out => t * (2.0 - t),
            Ease::InOut => t * t * (3.0 - 2.0 * t),
        }
    }
}

/// A camera as scenes move it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    /// World to view, as `Camera::orientation`.
    pub orient: M,
    pub target: V,
    /// From the eye to the target, in ångström.
    pub away: f64,
    /// Half of what the lens takes in across the picture's shorter side, at
    /// a distance of one: the tangent of half its angle.
    pub lens: f64,
    pub pan: [f64; 2],
    pub perspective: bool,
    pub slab: Option<[f32; 2]>,
    pub near: f64,
    /// Where haze begins and ends, and its strength; none is no strength.
    pub haze: [f64; 3],
    /// The trajectory's frame, between two when in motion.
    pub frame: f64,
}

/// The margin round a framed structure, as everywhere pixels are counted.
const MARGIN: f64 = 1.1;
/// Nearer the eye than this nothing is drawn, unless a script says.
pub const NEAR: f64 = 2.5;

impl View {
    pub fn of(cam: &Camera, frame: usize) -> View {
        let eye = Camera::EYE as f64;
        View {
            orient: cam.orientation.map(|r| r.map(f64::from)),
            target: cam.center.map(f64::from),
            away: eye * cam.radius as f64,
            lens: MARGIN / (eye * cam.zoom as f64),
            pan: cam.pan.map(f64::from),
            perspective: cam.perspective,
            slab: cam.slab,
            near: NEAR,
            haze: cam.haze.map_or([0.0, 1.0, 0.0], |h| {
                [h.from as f64, h.to as f64, h.strength as f64]
            }),
            frame: frame as f64,
        }
    }

    pub fn camera(&self) -> Camera {
        let eye = Camera::EYE as f64;
        Camera {
            orientation: self.orient.map(|r| r.map(|x| x as f32)),
            zoom: (MARGIN / (eye * self.lens)) as f32,
            pan: self.pan.map(|x| x as f32),
            center: self.target.map(|x| x as f32),
            radius: (self.away / eye) as f32,
            perspective: self.perspective,
            slab: self.slab,
            near: if self.perspective {
                self.near as f32
            } else {
                0.0
            },
            haze: (self.haze[2] > 0.0).then(|| Haze {
                from: self.haze[0] as f32,
                to: self.haze[1] as f32,
                strength: self.haze[2] as f32,
            }),
        }
    }

    pub fn eye(&self) -> V {
        add(self.target, scale(self.orient[2], self.away))
    }

    /// How far from the target the picture's shorter side reaches.
    #[cfg(test)]
    pub fn reach(&self) -> f64 {
        self.away * self.lens
    }
}

/// The view that looks along `ahead` with `up` upwards, as near as it goes.
pub fn facing(ahead: V, up: V) -> Option<M> {
    let z = scale(unit(ahead)?, -1.0);
    let x = [up, [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]]
        .iter()
        .find_map(|u| unit(cross(unit(*u)?, z)).filter(|_| length(cross(*u, z)) > 1e-4))?;
    Some([x, cross(z, x), z])
}

/// Where a camera goes along a path, evenly spaced in distance.
#[derive(Debug)]
pub struct Path {
    pub stops: Vec<(V, M)>,
}

impl Path {
    /// The eye and the view after a share `f` of the way.
    fn at(&self, f: f64) -> (V, M) {
        let last = self.stops.len() - 1;
        let x = f.clamp(0.0, 1.0) * last as f64;
        let i = (x as usize).min(last.saturating_sub(1));
        let (a, b) = (&self.stops[i], &self.stops[(i + 1).min(last)]);
        let f = x - i as f64;
        (lerp(a.0, b.0, f), slerp(&a.1, &b.1, f))
    }
}

/// What a move does.
#[derive(Clone, Debug)]
pub enum Move {
    /// Round the target, about an axis of the view's, in radians; the
    /// structure turns the way `Camera::turned` turns it.
    Round(V, f64),
    /// The same about a direction in the structure.
    RoundWorld(V, f64),
    /// About an axis of the view's through the eye, which stays.
    Spot(V, f64),
    /// By the shortest turn to a view.
    Orient(M),
    Target(V),
    /// Eye and target together, along the view's axes.
    Shift(V),
    ShiftWorld(V),
    Away(f64),
    /// Times the distance.
    AwayBy(f64),
    Lens(f64),
    LensBy(f64),
    Pan([f64; 2]),
    Haze([f64; 3]),
    Path(Arc<Path>),
    /// From one trajectory frame to another.
    Frames(f64, f64),
    Near(f64),
    Perspective(bool),
}

#[derive(Clone, Debug)]
pub struct Timed {
    pub from: f64,
    pub to: f64,
    pub ease: Ease,
    pub what: Move,
}

/// From `a` to `b` by equal factors in equal times, as a zoom looks steady.
fn grow(a: f64, b: f64, f: f64) -> f64 {
    if f >= 1.0 {
        b
    } else {
        a * (b / a).powf(f)
    }
}

impl Move {
    fn done(&self, v: &mut View, f: f64) {
        match self {
            Move::Round(axis, angle) => v.orient = square(mul(&turn(*axis, angle * f), &v.orient)),
            Move::RoundWorld(axis, angle) => {
                v.orient = square(mul(&v.orient, &turn(*axis, angle * f)))
            }
            Move::Spot(axis, angle) => {
                let eye = v.eye();
                v.orient = square(mul(&turn(*axis, angle * f), &v.orient));
                v.target = sub(eye, scale(v.orient[2], v.away));
            }
            Move::Orient(m) => v.orient = slerp(&v.orient, m, f),
            Move::Target(p) => v.target = lerp(v.target, *p, f),
            Move::Shift(d) => {
                let m = v.orient;
                for (row, d) in m.iter().zip(d) {
                    v.target = add(v.target, scale(*row, d * f));
                }
            }
            Move::ShiftWorld(d) => v.target = add(v.target, scale(*d, f)),
            Move::Away(d) => v.away = grow(v.away, *d, f),
            Move::AwayBy(k) => v.away *= grow(1.0, *k, f),
            Move::Lens(l) => v.lens = grow(v.lens, *l, f),
            Move::LensBy(k) => v.lens *= grow(1.0, *k, f),
            Move::Pan(p) => {
                for k in 0..2 {
                    v.pan[k] = if f >= 1.0 {
                        p[k]
                    } else {
                        v.pan[k] + (p[k] - v.pan[k]) * f
                    };
                }
            }
            Move::Haze(h) => {
                // Haze that comes or goes keeps its place and gathers there.
                let mut from = v.haze;
                let mut to = *h;
                if from[2] == 0.0 {
                    (from[0], from[1]) = (to[0], to[1]);
                }
                if to[2] == 0.0 {
                    (to[0], to[1]) = (from[0], from[1]);
                }
                v.haze = lerp(from, to, f);
            }
            Move::Path(p) => {
                let (eye, orient) = p.at(f);
                v.orient = orient;
                v.target = sub(eye, scale(orient[2], v.away));
                v.pan = [0.0; 2];
            }
            Move::Frames(a, b) => v.frame = a + (b - a) * f,
            Move::Near(d) => v.near = *d,
            Move::Perspective(on) => v.perspective = *on,
        }
    }
}

/// A camera shaken, for as long as it lasts: it leaves nothing behind.
#[derive(Clone, Debug)]
pub struct Shake {
    pub from: f64,
    pub to: f64,
    /// Hundredths of the picture's shorter side.
    pub strength: f64,
    /// Whether it starts with a jolt that dies away, or comes and goes.
    pub hit: bool,
    pub seed: u64,
}

impl Shake {
    /// How far off the picture is, as shares of its shorter side, and how
    /// far it leans, in radians.
    fn at(&self, t: f64) -> [f64; 3] {
        let (t, long) = (t - self.from, self.to - self.from);
        if t < 0.0 || t >= long {
            return [0.0; 3];
        }
        let left = 1.0 - t / long;
        let much = if self.hit {
            left * left
        } else {
            // In and out over a tenth of it at either end.
            (t / long * 10.0).min(left * 10.0).min(1.0)
        } * self.strength
            * 0.01;
        // Three waves that never line up, each begun at a place of its own.
        let wave = |axis: u64| -> f64 {
            [(5.3, 0.6), (8.9, 0.3), (14.7, 0.1)]
                .iter()
                .enumerate()
                .map(|(i, (hz, size))| {
                    let phase = scatter(self.seed, axis * 3 + i as u64) * std::f64::consts::TAU;
                    size * (std::f64::consts::TAU * hz * t + phase).sin()
                })
                .sum()
        };
        [wave(0) * much, wave(1) * much, wave(2) * much * 0.4]
    }
}

/// A number from 0 to 1 that is the same every time.
fn scatter(seed: u64, i: u64) -> f64 {
    let mut z =
        (seed ^ 0x5851_f42d_4c95_7f2d).wrapping_add((i + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

/// How a film smears what moves: how much of each frame's time the shutter
/// is open, and how many exposures are averaged over it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Blur {
    pub shutter: f64,
    pub samples: u32,
}

/// Console commands run at a time, with the line of the script they are on.
#[derive(Clone, PartialEq, Debug)]
pub struct Change {
    pub at: f64,
    pub commands: Vec<String>,
    pub line: usize,
}

#[derive(Clone, Debug)]
pub struct Timeline {
    pub start: View,
    pub moves: Vec<Timed>,
    /// Views that no later move reaches back past: how many moves are in
    /// them, from when they hold, and the view.
    settled: Vec<(usize, f64, View)>,
    /// When the last of the moves so far is over.
    busy: f64,
    pub shakes: Vec<Shake>,
    /// In order of time.
    pub changes: Vec<Change>,
    pub captions: Vec<(f64, String)>,
    pub blurs: Vec<(f64, Option<Blur>)>,
    pub fps: Option<u32>,
    pub length: f64,
}

/// What is on at a time.
#[derive(Clone, Debug)]
pub struct Moment {
    pub camera: Camera,
    pub frame: usize,
    /// Where between frames it is, exactly.
    pub along: f64,
    /// How many of the changes have been made.
    pub look: usize,
}

impl Timeline {
    pub fn new(start: View) -> Self {
        Timeline {
            start,
            moves: Vec::new(),
            settled: Vec::new(),
            busy: 0.0,
            shakes: Vec::new(),
            changes: Vec::new(),
            captions: Vec::new(),
            blurs: Vec::new(),
            fps: None,
            length: 0.0,
        }
    }

    /// Seen through a lens from the start.
    pub fn perspective(&mut self) {
        self.start.perspective = true;
        for s in &mut self.settled {
            s.2.perspective = true;
        }
    }

    #[cfg(test)]
    pub fn forget_settled(&mut self) {
        self.settled.clear();
    }

    pub fn push(&mut self, m: Timed) {
        // Whatever is over for good by now need not be gone through again.
        let from = self.settled.last().map_or(0, |s| s.0);
        if m.from >= self.busy && self.moves.len() >= from + 8 {
            let v = self.view(m.from);
            self.settled.push((self.moves.len(), m.from, v));
        }
        self.busy = self.busy.max(m.to);
        self.moves.push(m);
    }

    /// The view at `t`, before any shaking.
    pub fn view(&self, t: f64) -> View {
        let k = self.settled.partition_point(|s| s.1 <= t);
        let (first, mut v) = match k.checked_sub(1).map(|k| &self.settled[k]) {
            Some((n, _, v)) => (*n, *v),
            None => (0, self.start),
        };
        for m in &self.moves[first..] {
            if m.from > t {
                continue;
            }
            let f = if t >= m.to {
                1.0
            } else {
                m.ease.at((t - m.from) / (m.to - m.from))
            };
            m.what.done(&mut v, f);
        }
        v
    }

    /// The camera, the trajectory's frame and the look at `t`, for a view
    /// `size` pixels wide and high.
    pub fn at(&self, t: f64, size: (usize, usize), frames: usize) -> Moment {
        let v = self.view(t);
        let mut camera = v.camera();
        let mut off = [0.0; 3];
        for s in &self.shakes {
            off = add(off, s.at(t));
        }
        if off != [0.0; 3] {
            let side = size.0.min(size.1) as f64;
            camera.pan[0] += (off[0] * side) as f32;
            camera.pan[1] += (off[1] * side) as f32;
            camera.roll(off[2] as f32);
        }
        Moment {
            camera,
            frame: (v.frame.round().max(0.0) as usize).min(frames.saturating_sub(1)),
            along: v.frame.clamp(0.0, frames.saturating_sub(1) as f64),
            look: self.look(t),
        }
    }

    /// How many of the changes have been made by `t`.
    pub fn look(&self, t: f64) -> usize {
        self.changes.partition_point(|c| c.at <= t)
    }

    /// When moves start and end and changes are made, in order.
    pub fn edges(&self) -> Vec<f64> {
        let mut all: Vec<f64> = self.moves.iter().flat_map(|m| [m.from, m.to]).collect();
        all.extend(self.changes.iter().map(|c| c.at));
        all.extend(self.captions.iter().map(|c| c.0));
        all.sort_by(f64::total_cmp);
        all.dedup();
        all
    }

    /// When the view next jumps or the look changes, after `t`.
    pub fn next_cut(&self, t: f64) -> Option<f64> {
        let cuts = self.moves.iter().filter(|m| m.from == m.to).map(|m| m.from);
        cuts.chain(self.changes.iter().map(|c| c.at))
            .filter(|c| *c > t)
            .min_by(f64::total_cmp)
    }

    /// Whether it ends as it began, to be played round and round.
    pub fn loops(&self) -> bool {
        let (a, b) = (self.view(0.0), self.view(self.length));
        let near = |a: f64, b: f64| (a - b).abs() <= 1e-6 * a.abs().max(1.0);
        self.look(0.0) == self.look(self.length)
            && (0..3).all(|i| length(sub(a.orient[i], b.orient[i])) < 1e-6)
            && length(sub(a.target, b.target)) < 1e-5
            && near(a.away, b.away)
            && near(a.lens, b.lens)
            && a.frame == b.frame
    }

    pub fn caption(&self, t: f64) -> &str {
        let k = self.captions.partition_point(|c| c.0 <= t);
        k.checked_sub(1).map_or("", |k| &self.captions[k].1)
    }

    pub fn blur(&self, t: f64) -> Option<Blur> {
        let k = self.blurs.partition_point(|c| c.0 <= t);
        k.checked_sub(1).and_then(|k| self.blurs[k].1)
    }
}
