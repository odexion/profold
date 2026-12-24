//! The words a scene is made with: the camera's moves, what is shown, and
//! what a script may ask of the structure. Each move is written down on the
//! timeline when the script comes to it; nothing is drawn while it runs.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::eval::{apart, finite, kind, number, vector, Args, Core, Host, Value};
use super::motion::{self as m, Blur, Change, Ease, Move, Path, Shake, Timed, Timeline, View, V};
use crate::protein::Structure;
use crate::render::Camera;
use crate::select::Selection;

type Told<T> = Result<T, String>;

/// What a scene is made of: the structure in the pose shown, the view that
/// takes all of it in, and the view it starts from.
#[derive(Clone)]
pub struct Set {
    pub structure: Arc<Structure>,
    pub home: Camera,
    pub now: Camera,
}

/// The longest scene, in seconds, and the most moves in it.
const LONGEST: f64 = 3600.0;
const MOST: usize = 50_000;

pub(super) const FUNCTIONS: &[&str] = &[
    // The camera.
    "orbit",
    "tilt",
    "roll",
    "turn",
    "move",
    "zoom",
    "dolly",
    "fov",
    "focus",
    "look",
    "face",
    "reset",
    "hold",
    "wait",
    // Moves ready made.
    "fly",
    "follow",
    "crash_zoom",
    "dolly_zoom",
    "shake",
    // What is shown.
    "show",
    "caption",
    "haze",
    "perspective",
    "clip",
    "frame",
    "frames",
    // The film.
    "motion_blur",
    "fps",
    // Asking.
    "center",
    "radius",
    "count",
    "chains",
    "residues",
    "points",
    "axis",
    "distance",
    "eye",
    "target",
    "now",
    "frame_count",
];

/// The console's commands that say how things look, which are the ones
/// `show` takes. The rest move the camera, open or write files, or change
/// what is loaded.
const LOOKS: &[&str] = &[
    "show",
    "as",
    "color",
    "colour",
    "palette",
    "style",
    "look",
    "sticks",
    "spheres",
    "hide",
    "select",
    "clear",
    "distance",
    "angle",
    "dihedral",
    "iso",
    "isosurface",
    "label",
    "labels",
    "carbons",
    "water",
    "hydrogens",
    "hydrogen",
];

/// Whether a console command is one a scene may run.
pub fn is_look(command: &str) -> bool {
    let verb = command.split_whitespace().next().unwrap_or("");
    LOOKS.iter().any(|l| l.eq_ignore_ascii_case(verb))
}

struct Block {
    together: bool,
    from: f64,
    now: f64,
    to: f64,
}

pub struct Stage {
    set: Set,
    /// The structure in the pose of `posed`, for asking of a trajectory.
    posed: usize,
    /// The atoms each selection takes, in that pose.
    found: HashMap<Rc<str>, Rc<Vec<u32>>>,
    blocks: Vec<Block>,
    pub timeline: Timeline,
    /// Something only a lens does was asked for.
    lens: bool,
    /// Perspective was turned on or off by name.
    chosen: bool,
    shakes: u64,
}

impl Stage {
    pub fn new(set: Set) -> Self {
        let frame = set.structure.frame;
        Stage {
            timeline: Timeline::new(View::of(&set.now, frame)),
            posed: frame,
            set,
            found: HashMap::new(),
            blocks: vec![Block {
                together: false,
                from: 0.0,
                now: 0.0,
                to: 0.0,
            }],
            lens: false,
            chosen: false,
            shakes: 0,
        }
    }

    pub fn finish(mut self) -> Timeline {
        // Changing how the scene is projected partway would show as a jump,
        // so one that needs a lens has it from the start.
        if self.lens && !self.chosen {
            self.timeline.perspective();
        }
        self.timeline.length = self.now();
        self.timeline
    }

    fn now(&self) -> f64 {
        let b = self.blocks.last().unwrap();
        if b.together {
            b.from
        } else {
            b.now
        }
    }

    fn pass(&mut self, seconds: f64) {
        let b = self.blocks.last_mut().unwrap();
        if b.together {
            b.to = b.to.max(b.from + seconds);
        } else {
            b.now += seconds;
        }
    }

    fn push(&mut self, seconds: f64, ease: Ease, what: Move) -> Told<()> {
        let from = self.now();
        if self.timeline.moves.len() >= MOST {
            return Err(format!("a scene has at most {MOST} moves"));
        }
        if from + seconds > LONGEST {
            return Err("a scene lasts an hour at most".into());
        }
        self.timeline.push(Timed {
            from,
            to: from + seconds,
            ease,
            what,
        });
        Ok(())
    }

    /// The view as it will be `seconds` from now, by the moves so far.
    fn view(&self, seconds: f64) -> View {
        self.timeline.view(self.now() + seconds)
    }

    /// The structure as it stands at this point of the scene.
    fn pose(&mut self) {
        let n = self.set.structure.frame_count();
        if n < 2 {
            return;
        }
        let frame = (self.view(0.0).frame.round().max(0.0) as usize).min(n - 1);
        if frame == self.posed {
            return;
        }
        let s = Arc::make_mut(&mut self.set.structure);
        let frames = s.frames.clone();
        if let Some(snap) = frames.get(frame).filter(|f| f.pos.len() == s.atoms.len()) {
            for (a, p) in s.atoms.iter_mut().zip(&snap.pos) {
                a.pos = *p;
            }
            for p in &mut s.props {
                if let Some(v) = p.frames.get(frame) {
                    p.values.clone_from(v);
                }
            }
        }
        self.posed = frame;
        self.found.clear();
    }

    fn atoms(&mut self, core: &mut Core, text: &Rc<str>) -> Told<Rc<Vec<u32>>> {
        self.pose();
        if let Some(a) = self.found.get(text) {
            core.spend(1)?;
            return Ok(a.clone());
        }
        let selection = Selection::parse(text).map_err(|e| format!("“{text}”: {e}"))?;
        core.spend(self.set.structure.atoms.len() as u64 / 16)?;
        let taken = selection.atoms(&self.set.structure);
        core.check()?;
        let all: Vec<u32> = (0..taken.len() as u32)
            .filter(|&i| taken[i as usize])
            .collect();
        if self.found.len() > 200 {
            self.found.clear();
        }
        let all = Rc::new(all);
        self.found.insert(text.clone(), all.clone());
        Ok(all)
    }

    /// The atoms of a selection that must take some.
    fn some(&mut self, core: &mut Core, text: &Rc<str>) -> Told<Rc<Vec<u32>>> {
        let all = self.atoms(core, text)?;
        if all.is_empty() {
            return Err(format!("“{text}” matches no atoms"));
        }
        core.spend(all.len() as u64 / 16)?;
        Ok(all)
    }

    fn at(&self, atom: u32) -> V {
        self.set.structure.atoms[atom as usize].pos.map(f64::from)
    }

    /// The middle of what is named, the mean of its atoms' places as Focus
    /// takes it, and how far it reaches from there. A point reaches nowhere.
    fn place(&mut self, core: &mut Core, v: &Value) -> Told<(V, f64)> {
        if let Value::Str(text) = v {
            let all = self.some(core, text)?;
            let sum = all.iter().fold([0.0; 3], |s, &i| m::add(s, self.at(i)));
            let c = m::scale(sum, 1.0 / all.len() as f64);
            let far = all
                .iter()
                .map(|&i| m::length(m::sub(self.at(i), c)))
                .fold(0.0, f64::max);
            return Ok((c, far));
        }
        core.point(v).map(|p| (p, 0.0)).ok_or_else(|| {
            format!(
                "a selection such as \"chain A\" or a point goes here, not {}",
                kind(v)
            )
        })
    }
}

fn a_number(a: &mut Args, name: &'static str) -> Told<Option<f64>> {
    match a.take(name)? {
        None | Some(Value::None) => Ok(None),
        Some(v) => number(&v)
            .map(Some)
            .ok_or_else(|| format!("“{name}” is a number, not {}", kind(&v))),
    }
}

fn within(name: &str, v: f64, lo: f64, hi: f64) -> Told<f64> {
    if (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        Err(format!("“{name}” goes from {lo} to {hi}, not {v}"))
    }
}

/// `seconds`, and `ease` after it, which every move takes.
fn timing(a: &mut Args, seconds: f64, ease: Ease) -> Told<(f64, Ease)> {
    let s = a_number(a, "seconds")?.unwrap_or(seconds);
    if s < 0.0 {
        return Err("time only goes forward: “seconds” is zero or more".into());
    }
    within("seconds", s, 0.0, LONGEST)?;
    let ease = match a.named("ease") {
        None | Some(Value::None) => ease,
        Some(Value::Str(e)) => {
            let e = e.to_lowercase().replace([' ', '_'], "-");
            Ease::ALL
                .into_iter()
                .find(|(n, _)| *n == e || (e == "inout" && *n == "in-out"))
                .map(|(_, e)| e)
                .ok_or_else(|| {
                    format!("“ease” is \"linear\", \"in\", \"out\" or \"in-out\", not \"{e}\"")
                })?
        }
        Some(v) => return Err(format!("“ease” is a word such as \"in\", not {}", kind(&v))),
    };
    Ok((s, ease))
}

fn a_point(core: &Core, a: &mut Args, name: &'static str) -> Told<Option<V>> {
    match a.named(name) {
        None | Some(Value::None) => Ok(None),
        Some(v) => core
            .point(&v)
            .map(Some)
            .ok_or_else(|| format!("“{name}” is three numbers, not {}", kind(&v))),
    }
}

/// Degrees across the picture's shorter side as the lens they take.
fn lens(degrees: f64) -> Told<f64> {
    within("fov", degrees, 1.0, 150.0).map(|d| (d.to_radians() * 0.5).tan())
}

/// A smooth line through points, sampled so that equal steps are equally
/// long: Catmull-Rom, the centripetal kind, which never loops or overshoots.
fn curve(points: &[V], steps: usize) -> Vec<V> {
    let mut p: Vec<V> = Vec::with_capacity(points.len() + 2);
    for &q in points {
        if p.last().is_none_or(|l| m::length(m::sub(q, *l)) > 1e-6) {
            p.push(q);
        }
    }
    if p.len() < 2 {
        return p;
    }
    // An end of its own beyond each end, straight on.
    let (a, b) = (p[0], p[1]);
    let (y, z) = (p[p.len() - 2], p[p.len() - 1]);
    p.insert(0, m::sub(m::scale(a, 2.0), b));
    p.push(m::sub(m::scale(z, 2.0), y));
    let mut fine = vec![p[1]];
    let mut far = vec![0.0];
    const PER: usize = 24;
    for w in p.windows(4) {
        let mut t = [0.0; 4];
        for i in 1..4 {
            t[i] = t[i - 1] + m::length(m::sub(w[i], w[i - 1])).sqrt();
        }
        let mix = |a: V, b: V, ta: f64, tb: f64, t: f64| {
            m::add(
                m::scale(a, (tb - t) / (tb - ta)),
                m::scale(b, (t - ta) / (tb - ta)),
            )
        };
        for k in 1..=PER {
            let x = t[1] + (t[2] - t[1]) * k as f64 / PER as f64;
            let a1 = mix(w[0], w[1], t[0], t[1], x);
            let a2 = mix(w[1], w[2], t[1], t[2], x);
            let a3 = mix(w[2], w[3], t[2], t[3], x);
            let b1 = mix(a1, a2, t[0], t[2], x);
            let b2 = mix(a2, a3, t[1], t[3], x);
            let q = if k == PER {
                w[2]
            } else {
                mix(b1, b2, t[1], t[2], x)
            };
            far.push(far.last().unwrap() + m::length(m::sub(q, *fine.last().unwrap())));
            fine.push(q);
        }
    }
    let total = *far.last().unwrap();
    (0..=steps)
        .map(|i| {
            let s = total * i as f64 / steps as f64;
            let k = far.partition_point(|f| *f <= s).clamp(1, far.len() - 1);
            let long = (far[k] - far[k - 1]).max(1e-12);
            m::lerp(fine[k - 1], fine[k], (s - far[k - 1]) / long)
        })
        .collect()
}

/// A line with its bumps taken out: each point the mean of those round it,
/// weighted by a Hann window `wide` points across.
fn smooth(points: &[V], wide: usize) -> Vec<V> {
    let half = (wide / 2) as i64;
    let last = points.len() as i64 - 1;
    (0..points.len() as i64)
        .map(|i| {
            let (mut sum, mut all) = ([0.0; 3], 0.0);
            for k in -half..=half {
                let x = (k + half + 1) as f64 / (2 * half + 2) as f64;
                let w = 0.5 - 0.5 * (x * std::f64::consts::TAU).cos();
                sum = m::add(sum, m::scale(points[(i + k).clamp(0, last) as usize], w));
                all += w;
            }
            m::scale(sum, 1.0 / all)
        })
        .collect()
}

/// The directions a cloud of points is longest, next longest and shortest
/// in: its inertia's principal axes, by Jacobi's rotations.
fn axes(points: &[V]) -> [V; 3] {
    let n = points.len().max(1) as f64;
    let c = m::scale(points.iter().fold([0.0; 3], |s, p| m::add(s, *p)), 1.0 / n);
    let mut a = [[0.0f64; 3]; 3];
    for p in points {
        let d = m::sub(*p, c);
        for i in 0..3 {
            for j in 0..3 {
                a[i][j] += d[i] * d[j] / n;
            }
        }
    }
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..60 {
        let (mut p, mut q) = (0, 1);
        for (i, j) in [(0, 2), (1, 2)] {
            if a[i][j].abs() > a[p][q].abs() {
                (p, q) = (i, j);
            }
        }
        if a[p][q].abs() < 1e-14 * (a[0][0] + a[1][1] + a[2][2]).max(1e-300) {
            break;
        }
        let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
        let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
        let t = if theta == 0.0 { 1.0 } else { t };
        let c = 1.0 / (t * t + 1.0).sqrt();
        let s = t * c;
        for row in a.iter_mut() {
            let (x, y) = (row[p], row[q]);
            (row[p], row[q]) = (c * x - s * y, s * x + c * y);
        }
        for k in 0..3 {
            let (x, y) = (a[p][k], a[q][k]);
            (a[p][k], a[q][k]) = (c * x - s * y, s * x + c * y);
            // The rows of `v` are the axes.
            let (x, y) = (v[p][k], v[q][k]);
            (v[p][k], v[q][k]) = (c * x - s * y, s * x + c * y);
        }
    }
    let mut order = [0, 1, 2];
    order.sort_by(|&i, &j| a[j][j].total_cmp(&a[i][i]));
    order.map(|i| {
        // An axis has no front: the way its largest part is positive.
        let d = v[i];
        let big = d
            .iter()
            .fold(0.0f64, |b, x| if x.abs() > b.abs() { *x } else { b });
        if big < 0.0 {
            m::scale(d, -1.0)
        } else {
            d
        }
    })
}

impl Host for Stage {
    fn functions(&self) -> &'static [&'static str] {
        FUNCTIONS
    }

    fn enter(&mut self, block: &'static str) {
        let from = self.now();
        self.blocks.push(Block {
            // A function called is one thing, its own done one after another.
            together: block == "together",
            from,
            now: from,
            to: from,
        });
    }

    fn leave(&mut self) {
        let b = self.blocks.pop().unwrap();
        self.pass(if b.together { b.to } else { b.now } - b.from);
    }

    fn call(
        &mut self,
        core: &mut Core,
        name: &'static str,
        mut a: Args,
        line: usize,
    ) -> Told<Value> {
        // A move costs what working the view out again does.
        core.spend(20)?;
        match name {
            "orbit" | "tilt" | "roll" => {
                let degrees = a_number(&mut a, "degrees")?.unwrap_or(360.0);
                let (s, ease) = timing(&mut a, 6.0, Ease::InOut)?;
                let axis = if name == "orbit" {
                    a.take("axis")?
                } else {
                    None
                };
                a.end()?;
                within("degrees", degrees, -36000.0, 36000.0)?;
                // The way the console's `turn` and the film dialog go.
                let angle = -degrees.to_radians();
                let what = match (name, axis) {
                    ("tilt", _) => Move::Round([1.0, 0.0, 0.0], angle),
                    ("roll", _) => Move::Round([0.0, 0.0, 1.0], angle),
                    (_, None | Some(Value::None)) => Move::Round([0.0, 1.0, 0.0], angle),
                    (_, Some(Value::Str(x))) => Move::Round(
                        match &*x.to_lowercase() {
                            "x" => [1.0, 0.0, 0.0],
                            "y" => [0.0, 1.0, 0.0],
                            "z" => [0.0, 0.0, 1.0],
                            _ => return Err("“axis” is \"x\", \"y\", \"z\" or a direction".into()),
                        },
                        angle,
                    ),
                    (_, Some(v)) => {
                        let d = core.point(&v).and_then(m::unit);
                        Move::RoundWorld(
                            d.ok_or("“axis” is \"x\", \"y\", \"z\" or a direction")?,
                            angle,
                        )
                    }
                };
                self.push(s, ease, what)?;
                self.pass(s);
            }
            "turn" => {
                let right = a_number(&mut a, "right")?.unwrap_or(0.0);
                let up = a_number(&mut a, "up")?.unwrap_or(0.0);
                let (s, ease) = timing(&mut a, 2.0, Ease::InOut)?;
                a.end()?;
                self.lens = true;
                for (axis, degrees) in [([0.0, 1.0, 0.0], right), ([1.0, 0.0, 0.0], -up)] {
                    within("degrees", degrees, -36000.0, 36000.0)?;
                    if degrees != 0.0 {
                        self.push(s, ease, Move::Spot(axis, degrees.to_radians()))?;
                    }
                }
                self.pass(s);
            }
            "move" => {
                let right = a_number(&mut a, "right")?.unwrap_or(0.0);
                let up = a_number(&mut a, "up")?.unwrap_or(0.0);
                let ahead = a_number(&mut a, "forward")?.unwrap_or(0.0);
                let (s, ease) = timing(&mut a, 2.0, Ease::InOut)?;
                let by = a_point(core, &mut a, "by")?;
                a.end()?;
                // Forwards shows only through a lens.
                self.lens |= ahead != 0.0;
                if [right, up, ahead] != [0.0; 3] {
                    self.push(s, ease, Move::Shift([right, up, -ahead]))?;
                }
                if let Some(d) = by {
                    self.push(s, ease, Move::ShiftWorld(d))?;
                }
                self.pass(s);
            }
            "zoom" | "dolly" => {
                let factor = a_number(&mut a, "factor")?;
                let (s, ease) = timing(&mut a, 2.0, Ease::InOut)?;
                let to = if name == "dolly" { a.named("to") } else { None };
                a.end()?;
                if let Some(to) = to {
                    let to = number(&to).ok_or("“to” is a distance in ångström")?;
                    if factor.is_some() {
                        return Err("dolly() takes a factor or “to”, not both".into());
                    }
                    within("to", to, 0.5, 1e5)?;
                    self.push(s, ease, Move::Away(to))?;
                } else {
                    let k = factor.ok_or_else(|| format!("{name}() needs “factor”"))?;
                    if k <= 0.0 {
                        return Err(format!(
                            "“factor” is over zero: 2 is twice as large, 0.5 half, not {k}"
                        ));
                    }
                    within("factor", k, 1e-3, 1e3)?;
                    self.push(
                        s,
                        ease,
                        if name == "zoom" {
                            Move::LensBy(1.0 / k)
                        } else {
                            Move::AwayBy(1.0 / k)
                        },
                    )?;
                }
                self.lens |= name == "dolly";
                self.pass(s);
            }
            "fov" | "dolly_zoom" => {
                let l = lens(
                    a_number(&mut a, "degrees")?
                        .ok_or_else(|| format!("{name}() needs “degrees”"))?,
                )?;
                let zoom = name == "dolly_zoom";
                let (s, ease) = timing(&mut a, if zoom { 4.0 } else { 0.0 }, Ease::InOut)?;
                a.end()?;
                self.lens = true;
                if zoom {
                    // As the lens widens by a factor the camera nears by it,
                    // all the way: what it looks at keeps its size.
                    let v = self.view(s);
                    let k = l / v.lens;
                    self.push(s, ease, Move::LensBy(k))?;
                    self.push(s, ease, Move::AwayBy(1.0 / k))?;
                } else {
                    self.push(s, ease, Move::Lens(l))?;
                }
                self.pass(s);
            }
            "focus" | "crash_zoom" => {
                let crash = name == "crash_zoom";
                let what = a.take("what")?;
                let (s, ease) = timing(
                    &mut a,
                    if crash { 0.6 } else { 1.0 },
                    if crash { Ease::In } else { Ease::InOut },
                )?;
                let margin = a.named("margin");
                let wide = a.named("fov");
                let jolt = if crash { a.named("shake") } else { None };
                a.end()?;
                let num = |v: Option<Value>, name: &str, or: f64| match v {
                    None | Some(Value::None) => Ok(or),
                    Some(v) => {
                        number(&v).ok_or_else(|| format!("“{name}” is a number, not {}", kind(&v)))
                    }
                };
                let margin = within("margin", num(margin, "margin", 2.0)?, 0.0, 1e4)?;
                let wide = wide
                    .map(|v| lens(number(&v).ok_or("“fov” is an angle in degrees")?))
                    .transpose()?;
                let whole = matches!(&what, None | Some(Value::None))
                    || matches!(&what, Some(Value::Str(t)) if t.trim().eq_ignore_ascii_case("all"));
                let (centre, reach) = if whole {
                    let h = &self.set.home;
                    (h.center.map(f64::from), h.radius as f64)
                } else {
                    let (c, r) = self.place(core, &what.unwrap())?;
                    (c, r + margin)
                };
                self.lens |= wide.is_some() || crash;
                let v = self.view(s);
                let l = wide.unwrap_or(if crash {
                    (25f64).to_radians().tan()
                } else {
                    v.lens
                });
                // Far enough that it fills the picture, and that its front
                // is not lost for being too near the eye.
                let away = (1.1 * reach / l).max(if whole { 0.5 } else { v.near + reach + 0.5 });
                self.push(s, ease, Move::Target(centre))?;
                self.push(s, ease, Move::Pan([0.0; 2]))?;
                if l != v.lens {
                    self.push(s, ease, Move::Lens(l))?;
                }
                self.push(s, ease, Move::Away(away))?;
                self.pass(s);
                if crash {
                    let much = within("shake", num(jolt, "shake", 1.5)?, 0.0, 100.0)?;
                    // It goes on under whatever comes next. In a block of
                    // moves at once, the time has not gone by yet.
                    let from = self.now()
                        + if self.blocks.last().unwrap().together {
                            s
                        } else {
                            0.0
                        };
                    self.jolt(from, 0.6, much, true);
                }
            }
            "look" => {
                let eye = a.need("eye")?;
                let at = a.need("at")?;
                let (s, ease) = timing(&mut a, 0.0, Ease::InOut)?;
                let up = a_point(core, &mut a, "up")?;
                let wide = a.named("fov");
                a.end()?;
                let (eye, at) = (self.place(core, &eye)?.0, self.place(core, &at)?.0);
                self.lens = true;
                let up = up.unwrap_or(self.view(0.0).orient[1]);
                let ahead = m::sub(at, eye);
                let orient = m::facing(ahead, up)
                    .ok_or("look() goes from one place to another, and these are the same")?;
                self.push(s, ease, Move::Orient(orient))?;
                self.push(s, ease, Move::Target(at))?;
                self.push(s, ease, Move::Away(m::length(ahead)))?;
                self.push(s, ease, Move::Pan([0.0; 2]))?;
                if let Some(v) = wide {
                    let l = lens(number(&v).ok_or("“fov” is an angle in degrees")?)?;
                    self.push(s, ease, Move::Lens(l))?;
                }
                self.pass(s);
            }
            "face" => {
                let what = a.need("what")?;
                let (s, ease) = timing(&mut a, 2.0, Ease::InOut)?;
                let up = a_point(core, &mut a, "up")?;
                a.end()?;
                // A direction, or something seen from its own side of the
                // whole.
                let toward = match &what {
                    Value::Str(_) => {
                        let home = self.set.home.center.map(f64::from);
                        m::sub(self.place(core, &what)?.0, home)
                    }
                    v => core.point(v).ok_or_else(|| {
                        format!("face() takes a direction or a selection, not {}", kind(v))
                    })?,
                };
                let d = m::unit(toward).ok_or("this is in the middle, and faces no way")?;
                let now = self.view(s).orient;
                let orient = match up {
                    Some(up) => m::facing(m::scale(d, -1.0), up),
                    // The least turn that brings it to the front.
                    None => {
                        let v = m::times(&now, d);
                        let axis = m::unit(m::cross(v, [0.0, 0.0, 1.0]));
                        let angle = m::length(m::cross(v, [0.0, 0.0, 1.0])).atan2(v[2]);
                        Some(m::turned(&now, axis.unwrap_or([0.0, 1.0, 0.0]), angle))
                    }
                }
                .ok_or("“up” is the way it faces")?;
                self.push(s, ease, Move::Orient(orient))?;
                self.pass(s);
            }
            "reset" => {
                let (s, ease) = timing(&mut a, 0.0, Ease::InOut)?;
                a.end()?;
                let home = View::of(&self.set.home, 0);
                self.push(s, ease, Move::Orient(home.orient))?;
                self.push(s, ease, Move::Target(home.target))?;
                self.push(s, ease, Move::Away(home.away))?;
                self.push(s, ease, Move::Lens(home.lens))?;
                self.push(s, ease, Move::Pan(home.pan))?;
                self.pass(s);
            }
            "hold" | "wait" => {
                let (s, _) = timing(&mut a, 1.0, Ease::Linear)?;
                a.end()?;
                if self.now() + s > LONGEST {
                    return Err("a scene lasts an hour at most".into());
                }
                self.pass(s);
            }
            "fly" => {
                let points = a.need("points")?;
                let (s, ease) = timing(&mut a, 6.0, Ease::Linear)?;
                let look = a.named("look");
                let up = a_point(core, &mut a, "up")?;
                a.end()?;
                let mut stops = Vec::new();
                for p in core.each(&points)? {
                    stops.push(self.place(core, &p)?.0);
                }
                let at = match look {
                    None | Some(Value::None) => None,
                    Some(v) => Some(self.place(core, &v)?.0),
                };
                let steps = steps(s);
                core.spend(steps as u64 * 8 + stops.len() as u64 * 24)?;
                let line = curve(&stops, steps);
                if line.len() < 2 {
                    return Err("fly() needs two places or more to fly between".into());
                }
                // Where it is going, a little ahead, so it leans into turns.
                let ahead = (steps / 20).max(1);
                let looks: Vec<V> = (0..line.len())
                    .map(|i| match at {
                        Some(p) => m::sub(p, line[i]),
                        None => {
                            let j = (i + ahead).min(line.len() - 1);
                            m::sub(line[j], line[j.saturating_sub(ahead)])
                        }
                    })
                    .collect();
                let up = up.unwrap_or(self.view(0.0).orient[1]);
                self.lens = true;
                self.path(&line, &looks, None, up, at.is_some(), s, ease)?;
            }
            "follow" => {
                let what = match a.need("what")? {
                    Value::Str(t) => t,
                    v => return Err(format!("follow() takes a selection, not {}", kind(&v))),
                };
                let (s, ease) = timing(&mut a, 10.0, Ease::Linear)?;
                let mut num = |name, or, lo, hi| match a.named(name) {
                    None | Some(Value::None) => Ok(or),
                    Some(v) => number(&v)
                        .ok_or_else(|| format!("“{name}” is a number, not {}", kind(&v)))
                        .and_then(|v| within(name, v, lo, hi)),
                };
                let above = num("above", 13.0, 3.0, 1e4)?;
                let behind = num("behind", 10.0, 0.0, 1e4)?;
                let wide = num("smooth", 17.0, 1.0, 500.0)? as usize;
                a.end()?;
                let atoms = self.some(core, &what)?;
                let st = &self.set.structure;
                // Along the backbone, a residue at a time.
                let mut taken = vec![false; st.residues.len()];
                for &i in atoms.iter() {
                    taken[st.atoms[i as usize].residue as usize] = true;
                }
                let trace: Vec<(u16, u32)> = st
                    .residues
                    .iter()
                    .zip(&taken)
                    .filter(|(_, t)| **t)
                    .filter_map(|(r, _)| Some((r.chain, r.ca.or(r.nucleic)?)))
                    .collect();
                if trace.iter().any(|t| t.0 != trace[0].0) {
                    return Err(format!(
                        "follow() goes along one chain, and “{what}” is in more; add “and chain …”"
                    ));
                }
                if trace.len() < 4 {
                    return Err(format!("there is no chain to follow in “{what}”"));
                }
                let bones: Vec<V> = trace.iter().map(|t| self.at(t.1)).collect();
                core.spend((bones.len() * wide) as u64)?;
                let mid = m::scale(
                    bones.iter().fold([0.0; 3], |s, p| m::add(s, *p)),
                    1.0 / bones.len() as f64,
                );
                let steps = steps(s);
                let way = curve(&smooth(&bones, wide), steps);
                if way.len() < 2 {
                    return Err(format!("there is no chain to follow in “{what}”"));
                }
                // Over its outer side, a little behind, looking on ahead.
                let far = way.len() - 1;
                let ahead = (steps / 12).max(1);
                let mut line = Vec::with_capacity(way.len());
                let mut looks = Vec::with_capacity(way.len());
                let mut out = [0.0, 1.0, 0.0];
                let mut ups = Vec::with_capacity(way.len());
                for (i, p) in way.iter().enumerate() {
                    let j = (i + ahead).min(far);
                    let on = m::unit(m::sub(way[j], way[j - ahead])).unwrap_or([0.0, 0.0, 1.0]);
                    let side = m::sub(*p, mid);
                    let side = m::sub(side, m::scale(on, m::dot(side, on)));
                    out = m::unit(side).unwrap_or(out);
                    let eye = m::add(*p, m::sub(m::scale(out, above), m::scale(on, behind)));
                    line.push(eye);
                    ups.push(out);
                    looks.push(m::sub(m::add(*p, m::scale(on, behind * 0.25)), eye));
                }
                self.lens = true;
                let line = smooth(&line, (steps / 12) | 1);
                let looks = smooth(&looks, (steps / 12) | 1);
                let ups = smooth(&ups, (steps / 12) | 1);
                self.path(&line, &looks, Some(&ups), out, true, s, ease)?;
            }
            "shake" => {
                let much = a_number(&mut a, "strength")?.unwrap_or(1.0);
                let (s, _) = timing(&mut a, 0.6, Ease::Linear)?;
                let hit = a.named("hit").is_some_and(|v| core.truth(&v));
                a.end()?;
                within("strength", much, 0.0, 100.0)?;
                self.jolt(self.now(), s, much, hit);
                self.pass(s);
            }
            "show" => {
                let mut commands = Vec::new();
                for v in a.rest() {
                    let Value::Str(text) = v else {
                        return Err(format!(
                            "show() takes console commands as text, such as \"color chain\", not {}",
                            kind(&v)
                        ));
                    };
                    for c in text.lines().map(str::trim).filter(|c| !c.is_empty()) {
                        // `show("cartoon")` says enough.
                        let known = is_look(c);
                        let repr = ["cartoon", "tube", "licorice", "surface", "ribbon"];
                        let alone = !c.contains(char::is_whitespace);
                        let short = alone
                            && (repr.iter().any(|r| r.eq_ignore_ascii_case(c))
                                || c.eq_ignore_ascii_case("sticks")
                                || c.eq_ignore_ascii_case("spheres"));
                        if !known && !short {
                            let verb = c.split_whitespace().next().unwrap_or("");
                            let near = LOOKS
                                .iter()
                                .chain(&repr)
                                .filter(|l| apart(l, &verb.to_lowercase()) <= 1 + verb.len() / 5)
                                .min_by_key(|l| apart(l, verb));
                            return Err(match near {
                                Some(l) if !l.eq_ignore_ascii_case(verb) => format!("show() has no “{verb}”; did you mean “{l}”?"),
                                _ => format!(
                                    "“{verb}” is not about how things look; show() takes {}",
                                    "cartoon, tube, sticks, licorice, spheres, surface, color, palette, style, sticks|spheres|hide <selection>, clear, label, distance, angle, dihedral, iso, carbons, water and hydrogens"
                                ),
                            });
                        }
                        core.spend(c.len() as u64)?;
                        commands.push(if short {
                            format!("show {c}")
                        } else {
                            c.to_string()
                        });
                    }
                }
                a.end()?;
                if commands.is_empty() {
                    return Err("show() needs something to show, such as \"cartoon\"".into());
                }
                if self.timeline.changes.len() >= 2000 {
                    return Err("a scene changes its look at most 2000 times".into());
                }
                let at = self.now();
                let k = self.timeline.changes.partition_point(|c| c.at <= at);
                self.timeline
                    .changes
                    .insert(k, Change { at, commands, line });
            }
            "caption" => {
                let text = match a.take("text")? {
                    None | Some(Value::None) => String::new(),
                    Some(v) => core.show(&v),
                };
                let s = a_number(&mut a, "seconds")?;
                a.end()?;
                // One line, whatever breaks are in it.
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let text: String = text.chars().take(400).collect();
                if self.timeline.captions.len() >= MOST {
                    return Err("a scene has too many captions".into());
                }
                core.spend(text.len() as u64)?;
                let at = self.now();
                let all = &mut self.timeline.captions;
                let k = all.partition_point(|c| c.0 <= at);
                all.insert(k, (at, text));
                if let Some(s) = s {
                    within("seconds", s, 0.0, LONGEST)?;
                    // Gone after that long, unless another has come.
                    let k = all.partition_point(|c| c.0 <= at + s);
                    if k == all.partition_point(|c| c.0 <= at) {
                        all.insert(k, (at + s, String::new()));
                    }
                }
            }
            "haze" => {
                let from = a.take("start")?;
                let to = a_number(&mut a, "end")?;
                let much = a_number(&mut a, "strength")?;
                let (s, ease) = timing(&mut a, 0.0, Ease::InOut)?;
                a.end()?;
                let v = self.view(s);
                let off = matches!(from, Some(Value::None | Value::Bool(false)));
                let strength = if off {
                    0.0
                } else {
                    within("strength", much.unwrap_or(0.85), 0.0, 1.0)?
                };
                let from = match from {
                    None | Some(Value::None | Value::Bool(_)) => (v.away * 0.95).max(1.0),
                    Some(f) => number(&f).ok_or("“start” is a distance in ångström")?,
                };
                let to = to.unwrap_or(from + self.set.home.radius as f64 * 1.8);
                if from < 0.0 || to <= from {
                    return Err(format!(
                        "haze goes from “start” to “end”, further off: not {from} to {to}"
                    ));
                }
                self.lens |= strength > 0.0;
                self.push(s, ease, Move::Haze([from, to, strength]))?;
                self.pass(s);
            }
            "perspective" => {
                let on = a.take("on")?.is_none_or(|v| core.truth(&v));
                a.end()?;
                self.chosen = true;
                self.push(0.0, Ease::Linear, Move::Perspective(on))?;
            }
            "clip" => {
                let d = a_number(&mut a, "distance")?.unwrap_or(m::NEAR);
                a.end()?;
                self.push(
                    0.0,
                    Ease::Linear,
                    Move::Near(within("distance", d, 0.1, 1e4)?),
                )?;
            }
            "frame" | "frames" => {
                let n = self.set.structure.frame_count();
                if n < 2 {
                    return Err("there is one frame: no trajectory is open".into());
                }
                let whole = |v: f64| within("frame", v, 1.0, n as f64).map(|v| v - 1.0);
                if name == "frame" {
                    let f = whole(a_number(&mut a, "number")?.ok_or("frame() needs “number”")?)?;
                    a.end()?;
                    self.push(0.0, Ease::Linear, Move::Frames(f, f))?;
                } else {
                    let first = whole(a_number(&mut a, "first")?.unwrap_or(1.0))?;
                    let last = whole(a_number(&mut a, "last")?.unwrap_or(n as f64))?;
                    let usual = ((last - first).abs() / 24.0).clamp(0.5, 600.0);
                    let (s, ease) = timing(&mut a, usual, Ease::Linear)?;
                    a.end()?;
                    self.push(s, ease, Move::Frames(first, last))?;
                    self.pass(s);
                }
            }
            "motion_blur" => {
                let shutter = a_number(&mut a, "shutter")?.unwrap_or(0.5);
                let samples = a_number(&mut a, "samples")?.unwrap_or(8.0);
                a.end()?;
                within("shutter", shutter, 0.0, 1.0)?;
                within("samples", samples, 1.0, 64.0)?;
                let blur = (shutter > 0.0 && samples >= 2.0).then_some(Blur {
                    shutter,
                    samples: samples as u32,
                });
                let at = self.now();
                let all = &mut self.timeline.blurs;
                if all.len() >= MOST {
                    return Err("a scene changes its motion blur too often".into());
                }
                let k = all.partition_point(|c| c.0 <= at);
                all.insert(k, (at, blur));
            }
            "fps" => {
                let n = a_number(&mut a, "rate")?.ok_or("fps() needs “rate”")?;
                a.end()?;
                self.timeline.fps = Some(within("rate", n, 1.0, 120.0)?.round() as u32);
            }
            "center" | "radius" => {
                let what = a.take("selection")?.unwrap_or(Value::Str("all".into()));
                a.end()?;
                let (c, r) = self.place(core, &what)?;
                return if name == "center" {
                    vector(c)
                } else {
                    finite(r)
                };
            }
            "distance" => {
                let (p, q) = (a.need("a")?, a.need("b")?);
                a.end()?;
                let (p, q) = (self.place(core, &p)?.0, self.place(core, &q)?.0);
                return finite(m::length(m::sub(p, q)));
            }
            "count" | "chains" | "residues" | "points" => {
                let text = match a.take("selection")? {
                    None => "all".into(),
                    Some(Value::Str(t)) => t,
                    Some(v) => return Err(format!("{name}() takes a selection, not {}", kind(&v))),
                };
                let of = if name == "count" { a.take("of")? } else { None };
                a.end()?;
                let of = match (name, of) {
                    ("count", None) => "atoms".into(),
                    ("count", Some(Value::Str(t))) => t,
                    ("count", Some(v)) => {
                        return Err(format!(
                            "“of” is a word such as \"residues\", not {}",
                            kind(&v)
                        ))
                    }
                    (n, _) => n.into(),
                };
                let atoms = self.atoms(core, &text)?;
                core.spend(atoms.len() as u64 / 8)?;
                if &*of == "atoms" {
                    return Ok(Value::Int(atoms.len() as i64));
                }
                if &*of == "points" {
                    let all = atoms.iter().map(|&i| Value::Vec(self.at(i))).collect();
                    return core.list(all);
                }
                let s = &self.set.structure;
                let mut seen: Vec<u32> = Vec::new();
                let mut is = vec![false; s.residues.len()];
                for &i in atoms.iter() {
                    let r = s.atoms[i as usize].residue;
                    if !std::mem::replace(&mut is[r as usize], true) {
                        seen.push(r);
                    }
                }
                if &*of == "residues" {
                    if name == "count" {
                        return Ok(Value::Int(seen.len() as i64));
                    }
                    // Each as a selection, to go through one by one.
                    let mut all = Vec::with_capacity(seen.len());
                    for r in seen {
                        let r = &s.residues[r as usize];
                        let chain = &s.chains[r.chain as usize].id;
                        let mut t = format!("resi {} and resn {}", r.seq, r.name);
                        if !chain.trim().is_empty() {
                            t = format!("chain {chain} and {t}");
                        }
                        all.push(core.text(t)?);
                    }
                    return core.list(all);
                }
                if &*of != "chains" {
                    return Err(format!(
                        "“of” is \"atoms\", \"residues\" or \"chains\", not \"{of}\""
                    ));
                }
                let mut ids: Vec<Rc<str>> = Vec::new();
                for r in seen {
                    let id = &s.chains[s.residues[r as usize].chain as usize].id;
                    if !ids.iter().any(|i| **i == **id) {
                        core.spend(ids.len() as u64 / 8)?;
                        ids.push(id.as_str().into());
                    }
                }
                if name == "count" {
                    return Ok(Value::Int(ids.len() as i64));
                }
                return core.list(ids.into_iter().map(Value::Str).collect());
            }
            "axis" => {
                let text = match a.take("selection")? {
                    None => "all".into(),
                    Some(Value::Str(t)) => t,
                    Some(v) => return Err(format!("axis() takes a selection, not {}", kind(&v))),
                };
                let which = a_number(&mut a, "which")?.unwrap_or(1.0);
                a.end()?;
                if ![1.0, 2.0, 3.0].contains(&which) {
                    return Err("“which” is 1 for the longest way across, 2 for the next or 3 for the shortest".into());
                }
                let atoms = self.some(core, &text)?;
                let points: Vec<V> = atoms.iter().map(|&i| self.at(i)).collect();
                return vector(axes(&points)[which as usize - 1]);
            }
            "eye" | "target" => {
                a.end()?;
                let v = self.view(0.0);
                return vector(if name == "eye" { v.eye() } else { v.target });
            }
            "now" => {
                a.end()?;
                return Ok(Value::Num(self.now()));
            }
            // frame_count
            _ => {
                a.end()?;
                return Ok(Value::Int(self.set.structure.frame_count() as i64));
            }
        }
        Ok(Value::None)
    }
}

/// How finely a path is laid out: well over a film's frames.
fn steps(seconds: f64) -> usize {
    ((seconds * 120.0) as usize).clamp(240, 60_000)
}

impl Stage {
    fn jolt(&mut self, from: f64, seconds: f64, strength: f64, hit: bool) {
        // Every shake is another, and the same one each time it is played.
        self.shakes += 1;
        if strength > 0.0 && seconds > 0.0 && self.timeline.shakes.len() < 5000 {
            self.timeline.shakes.push(Shake {
                from,
                to: from + seconds,
                strength,
                hit,
                seed: self.shakes,
            });
        }
    }

    /// Send the camera along `line`, looking `looks` from each of its places.
    #[allow(clippy::too_many_arguments)]
    fn path(
        &mut self,
        line: &[V],
        looks: &[V],
        ups: Option<&[V]>,
        up: V,
        aimed: bool,
        seconds: f64,
        ease: Ease,
    ) -> Told<()> {
        let mut up = up;
        let mut last = None;
        let mut stops = Vec::with_capacity(line.len());
        for (i, (eye, look)) in line.iter().zip(looks).enumerate() {
            if let Some(u) = ups {
                up = u[i];
            }
            let m = m::facing(*look, up)
                .or(last)
                .ok_or("the camera's path goes nowhere")?;
            // What was up stays up, carried along the path, so that it does
            // not flip over where the path turns through the vertical.
            if ups.is_none() {
                up = m[1];
            }
            last = Some(m);
            stops.push((*eye, m));
        }
        if aimed {
            let away = m::length(*looks.last().unwrap()).max(0.5);
            self.push(seconds, ease, Move::Away(away))?;
        }
        self.push(seconds, ease, Move::Path(Arc::new(Path { stops })))?;
        self.pass(seconds);
        Ok(())
    }
}
