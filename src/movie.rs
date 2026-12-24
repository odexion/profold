//! Animations written out as films: a trajectory played through, the camera
//! turning or rocking, a path flown by hand and recorded, or all of these at
//! once, at any size and quality, on any background, with a frame counter,
//! simulated time, a scale bar and a caption laid over it.
//!
//! The work is split in three. `plan` turns the options into shots, each a
//! camera and a place along the trajectory. `Job` draws a shot: it poses the
//! structure there, blending between frames where asked, draws it larger
//! than wanted and scales it down to smooth the edges, puts it on its
//! background and writes the overlays. A `Sink` takes the drawn frames into
//! a file: H.264 in MP4 and GIF are made here, numbered PNGs too, and WebM
//! and ProRes, which keep transparency in a film, are handed to ffmpeg when
//! it is installed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context as _, Result};
use serde_json::{json, Value};

use crate::measure::Measurement;
use crate::protein::{Cell, Structure};
use crate::render::{self, Camera, Scene, Style};
use crate::script::Timeline;

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

/// How the camera moves while the film runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Motion {
    Still,
    /// Round through `degrees`, a full turn by default.
    Turn,
    /// Back and forth, `degrees` either side of where it started.
    Rock,
    /// Along the path recorded in the viewport.
    Recorded,
    /// As a scene's script says, for as long as it says.
    Scene,
}

/// The screen axis the camera turns or rocks about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Axis {
    /// The screen's upright: the molecule turns as on a turntable.
    Vertical,
    /// Across the screen: it tumbles towards the viewer.
    Horizontal,
    /// The line of sight: it rolls in the plane of the screen.
    View,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Background {
    /// The page as the app draws it, light or dark.
    Theme,
    Color([f32; 3]),
    /// Nothing at all, where the format keeps transparency.
    Transparent,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    /// H.264, through ffmpeg.
    Mp4,
    Gif,
    /// Numbered PNGs in a folder, lossless and with transparency.
    Png,
    /// VP9 with transparency, through ffmpeg.
    WebM,
    /// ProRes 4444 with transparency, through ffmpeg.
    Mov,
}

impl Format {
    pub const ALL: [Format; 5] = [
        Format::Mp4,
        Format::Gif,
        Format::Png,
        Format::WebM,
        Format::Mov,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Format::Mp4 => "MP4",
            Format::Gif => "GIF",
            Format::Png => "PNG frames",
            Format::WebM => "WebM",
            Format::Mov => "ProRes",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Mp4 => "mp4",
            Format::Gif => "gif",
            Format::Png => "",
            Format::WebM => "webm",
            Format::Mov => "mov",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Format> {
        Some(match ext.to_ascii_lowercase().as_str() {
            "mp4" | "m4v" => Format::Mp4,
            "gif" => Format::Gif,
            "png" | "" => Format::Png,
            "webm" => Format::WebM,
            "mov" => Format::Mov,
            _ => return None,
        })
    }

    /// Whether a transparent background survives in it. A GIF's pixels are
    /// either there or not, so soft edges go hard.
    pub fn keeps_alpha(self) -> bool {
        !matches!(self, Format::Mp4)
    }

    /// Made with ffmpeg rather than here.
    pub fn needs_ffmpeg(self) -> bool {
        matches!(self, Format::Mp4 | Format::WebM | Format::Mov)
    }

    /// Whether a quality setting means anything to it.
    pub fn lossy(self) -> bool {
        matches!(self, Format::Mp4 | Format::WebM)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    /// The viewport's own size.
    Window,
    Hd720,
    Hd1080,
    Uhd,
    /// 1080 a side.
    Square,
    Custom,
}

impl Size {
    pub const ALL: [Size; 6] = [
        Size::Window,
        Size::Hd720,
        Size::Hd1080,
        Size::Uhd,
        Size::Square,
        Size::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Size::Window => "Window",
            Size::Hd720 => "720p",
            Size::Hd1080 => "1080p",
            Size::Uhd => "4K",
            Size::Square => "Square",
            Size::Custom => "Custom",
        }
    }
}

/// A corner of the picture, for the legend.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [
        Corner::BottomRight,
        Corner::BottomLeft,
        Corner::TopRight,
        Corner::TopLeft,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Corner::TopLeft => "Top left",
            Corner::TopRight => "Top right",
            Corner::BottomLeft => "Bottom left",
            Corner::BottomRight => "Bottom right",
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    fn right(self) -> bool {
        matches!(self, Corner::TopRight | Corner::BottomRight)
    }

    fn bottom(self) -> bool {
        matches!(self, Corner::BottomLeft | Corner::BottomRight)
    }
}

/// Where along the picture's edges the caption sits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    TopLeft,
    Top,
    TopRight,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Place {
    pub fn bottom(self) -> bool {
        matches!(self, Place::BottomLeft | Place::Bottom | Place::BottomRight)
    }

    /// Across the picture: 0 for the left, 1 the middle, 2 the right.
    pub fn across(self) -> u8 {
        match self {
            Place::TopLeft | Place::BottomLeft => 0,
            Place::Top | Place::Bottom => 1,
            Place::TopRight | Place::BottomRight => 2,
        }
    }

    /// The place on the top or bottom edge, `across` it as `across` says.
    pub fn at(bottom: bool, across: u8) -> Place {
        match (bottom, across) {
            (false, 0) => Place::TopLeft,
            (false, 1) => Place::Top,
            (false, _) => Place::TopRight,
            (true, 0) => Place::BottomLeft,
            (true, 1) => Place::Bottom,
            (true, _) => Place::BottomRight,
        }
    }

    /// The corner it shares, if it is not centred.
    fn corner(self) -> Option<Corner> {
        match self {
            Place::TopLeft => Some(Corner::TopLeft),
            Place::TopRight => Some(Corner::TopRight),
            Place::BottomLeft => Some(Corner::BottomLeft),
            Place::BottomRight => Some(Corner::BottomRight),
            Place::Top | Place::Bottom => None,
        }
    }
}

/// How large a piece of writing is, against the size it is drawn at by
/// default.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextSize {
    Small,
    Medium,
    Large,
    Larger,
}

impl TextSize {
    pub const ALL: [TextSize; 4] = [
        TextSize::Small,
        TextSize::Medium,
        TextSize::Large,
        TextSize::Larger,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TextSize::Small => "Small",
            TextSize::Medium => "Medium",
            TextSize::Large => "Large",
            TextSize::Larger => "Larger",
        }
    }

    pub fn factor(self) -> f32 {
        match self {
            TextSize::Small => 0.75,
            TextSize::Medium => 1.0,
            TextSize::Large => 1.35,
            TextSize::Larger => 1.8,
        }
    }
}

/// What the colours mean, as the panel's key shows it, for writing into a
/// film.
#[derive(Clone, Debug, PartialEq)]
pub enum Legend {
    /// A continuous scale, with what each end means.
    Ramp {
        title: String,
        colors: Vec<[f32; 3]>,
        low: String,
        high: String,
    },
    /// A colour each, and how many more were left out.
    Swatches {
        title: String,
        items: Vec<([f32; 3], String)>,
        more: usize,
    },
}

impl Legend {
    /// The same key under another title.
    pub fn titled(&self, t: &str) -> Legend {
        let mut l = self.clone();
        match &mut l {
            Legend::Ramp { title, .. } | Legend::Swatches { title, .. } => *title = t.to_string(),
        }
        l
    }

    pub fn title(&self) -> &str {
        match self {
            Legend::Ramp { title, .. } | Legend::Swatches { title, .. } => title,
        }
    }
}

/// The unit a simulation's timestep is given in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TimeUnit {
    Fs,
    Ps,
    /// Reduced (Lennard-Jones) time.
    Tau,
}

/// Everything a film is made with. Kept between launches.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// Play the trajectory's frames through, rather than holding the one
    /// shown.
    pub trajectory: bool,
    pub motion: Motion,
    /// The file of the script filmed; `None` for the one in the app.
    pub scene: Option<PathBuf>,
    /// Through how far a turn goes, or how far either side a rock swings.
    pub degrees: f32,
    pub axis: Axis,
    /// The camera ends where it began, so the film loops without a jump.
    pub seamless: bool,
    /// The trajectory's frames used, from 1 as the transport counts them:
    /// first, last (0 for the end) and every how many.
    pub first: usize,
    pub last: usize,
    pub every: usize,
    pub fps: u32,
    /// How long the film runs, in seconds; 0 for as long as the frames
    /// take at `fps`.
    pub seconds: f32,
    /// Frames made between each pair of the trajectory's, by blending the
    /// two, so a sparse dump plays smoothly.
    pub smooth: u32,
    /// Forward then back again.
    pub pingpong: bool,
    pub size: Size,
    pub width: u32,
    pub height: u32,
    /// Each frame is drawn this many times larger, then scaled down.
    pub supersample: u32,
    /// Each frame is ray traced, with shadows and ambient occlusion, and
    /// smoothed by the tracer's own oversampling rather than `supersample`.
    pub traced: bool,
    /// 1–100, for formats that lose detail to stay small.
    pub quality: u32,
    pub background: Background,
    pub format: Format,
    pub counter: bool,
    pub time: bool,
    /// The simulation's timestep, for reading steps as time.
    pub dt: f32,
    pub unit: TimeUnit,
    pub scale_bar: bool,
    /// The colour key, in a corner of its own.
    pub legend: bool,
    pub corner: Corner,
    /// The legend's own title; empty for the one the colouring gives it.
    pub legend_title: String,
    pub legend_size: TextSize,
    /// A patch of the background behind the legend, so it reads over the
    /// structure.
    pub legend_box: bool,
    pub caption: String,
    pub caption_place: Place,
    pub caption_size: TextSize,
    /// The colour of all the writing; `None` for whichever of dark or light
    /// stands out from the background.
    pub ink: Option<[f32; 3]>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            trajectory: true,
            motion: Motion::Still,
            scene: None,
            degrees: 360.0,
            axis: Axis::Vertical,
            seamless: true,
            first: 1,
            last: 0,
            every: 1,
            fps: 30,
            seconds: 0.0,
            smooth: 0,
            pingpong: false,
            size: Size::Hd1080,
            width: 1920,
            height: 1080,
            supersample: 2,
            traced: false,
            quality: 75,
            background: Background::Theme,
            format: Format::Mp4,
            counter: false,
            time: false,
            dt: 1.0,
            unit: TimeUnit::Fs,
            scale_bar: false,
            legend: false,
            corner: Corner::BottomRight,
            legend_title: String::new(),
            legend_size: TextSize::Medium,
            legend_box: false,
            caption: String::new(),
            caption_place: Place::TopLeft,
            caption_size: TextSize::Medium,
            ink: None,
        }
    }
}

fn name<T: Copy + PartialEq>(table: &[(T, &'static str)], v: T) -> &'static str {
    table
        .iter()
        .find(|(t, _)| *t == v)
        .map(|(_, n)| *n)
        .unwrap_or("")
}

fn named<T: Copy>(table: &[(T, &'static str)], s: &str) -> Option<T> {
    table
        .iter()
        .find(|(_, n)| n.eq_ignore_ascii_case(s))
        .map(|(t, _)| *t)
}

const MOTIONS: [(Motion, &str); 5] = [
    (Motion::Still, "still"),
    (Motion::Turn, "turn"),
    (Motion::Rock, "rock"),
    (Motion::Recorded, "recorded"),
    (Motion::Scene, "scene"),
];
const AXES: [(Axis, &str); 3] = [
    (Axis::Vertical, "y"),
    (Axis::Horizontal, "x"),
    (Axis::View, "z"),
];
const FORMATS: [(Format, &str); 5] = [
    (Format::Mp4, "mp4"),
    (Format::Gif, "gif"),
    (Format::Png, "png"),
    (Format::WebM, "webm"),
    (Format::Mov, "mov"),
];
const SIZES: [(Size, &str); 6] = [
    (Size::Window, "window"),
    (Size::Hd720, "720p"),
    (Size::Hd1080, "1080p"),
    (Size::Uhd, "4k"),
    (Size::Square, "square"),
    (Size::Custom, "custom"),
];
const CORNERS: [(Corner, &str); 4] = [
    (Corner::TopLeft, "top-left"),
    (Corner::TopRight, "top-right"),
    (Corner::BottomLeft, "bottom-left"),
    (Corner::BottomRight, "bottom-right"),
];
const PLACES: [(Place, &str); 6] = [
    (Place::TopLeft, "top-left"),
    (Place::Top, "top"),
    (Place::TopRight, "top-right"),
    (Place::BottomLeft, "bottom-left"),
    (Place::Bottom, "bottom"),
    (Place::BottomRight, "bottom-right"),
];
const TEXT_SIZES: [(TextSize, &str); 4] = [
    (TextSize::Small, "small"),
    (TextSize::Medium, "medium"),
    (TextSize::Large, "large"),
    (TextSize::Larger, "larger"),
];
const UNITS: [(TimeUnit, &str); 3] = [
    (TimeUnit::Fs, "fs"),
    (TimeUnit::Ps, "ps"),
    (TimeUnit::Tau, "tau"),
];

impl Options {
    pub fn to_json(&self) -> String {
        let background = match self.background {
            Background::Theme => json!("theme"),
            Background::Transparent => json!("transparent"),
            Background::Color(c) => json!(hex(c)),
        };
        serde_json::to_string_pretty(&json!({
            "trajectory": self.trajectory,
            "motion": name(&MOTIONS, self.motion),
            "degrees": self.degrees,
            "axis": name(&AXES, self.axis),
            "seamless": self.seamless,
            "every": self.every,
            "fps": self.fps,
            "seconds": self.seconds,
            "smooth": self.smooth,
            "pingpong": self.pingpong,
            "size": name(&SIZES, self.size),
            "width": self.width,
            "height": self.height,
            "supersample": self.supersample,
            "traced": self.traced,
            "quality": self.quality,
            "background": background,
            "format": name(&FORMATS, self.format),
            "counter": self.counter,
            "time": self.time,
            "dt": self.dt,
            "unit": name(&UNITS, self.unit),
            "scale_bar": self.scale_bar,
            "legend": self.legend,
            "corner": name(&CORNERS, self.corner),
            "legend_title": self.legend_title,
            "legend_size": name(&TEXT_SIZES, self.legend_size),
            "legend_box": self.legend_box,
            "caption": self.caption,
            "caption_place": name(&PLACES, self.caption_place),
            "caption_size": name(&TEXT_SIZES, self.caption_size),
            "ink": self.ink.map_or_else(|| "auto".to_string(), hex),
        }))
        .unwrap_or_default()
    }

    /// What was kept, over the defaults. The frame range is not kept: it
    /// belongs to the trajectory it was set for.
    pub fn from_json(v: &Value) -> Options {
        let mut o = Options::default();
        let b = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
        let f = |k: &str, d: f32| {
            v.get(k)
                .and_then(Value::as_f64)
                .map(|x| x as f32)
                .unwrap_or(d)
        };
        let u = |k: &str, d: u32| {
            v.get(k)
                .and_then(Value::as_u64)
                .map(|x| x as u32)
                .unwrap_or(d)
        };
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
        o.trajectory = b("trajectory", o.trajectory);
        // A recording is gone at the next launch, and so is a scene.
        o.motion = named(&MOTIONS, s("motion"))
            .filter(|m| !matches!(m, Motion::Recorded | Motion::Scene))
            .unwrap_or(o.motion);
        o.degrees = f("degrees", o.degrees);
        o.axis = named(&AXES, s("axis")).unwrap_or(o.axis);
        o.seamless = b("seamless", o.seamless);
        o.every = u("every", o.every as u32).max(1) as usize;
        o.fps = u("fps", o.fps);
        o.seconds = f("seconds", o.seconds);
        o.smooth = u("smooth", o.smooth);
        o.pingpong = b("pingpong", o.pingpong);
        o.size = named(&SIZES, s("size")).unwrap_or(o.size);
        o.width = u("width", o.width);
        o.height = u("height", o.height);
        o.supersample = u("supersample", o.supersample);
        o.traced = b("traced", o.traced);
        o.quality = u("quality", o.quality);
        o.background = match s("background") {
            "theme" => Background::Theme,
            "transparent" => Background::Transparent,
            other => crate::settings::parse_hex(other)
                .map(Background::Color)
                .unwrap_or(o.background),
        };
        o.format = named(&FORMATS, s("format")).unwrap_or(o.format);
        o.counter = b("counter", o.counter);
        o.time = b("time", o.time);
        o.dt = f("dt", o.dt);
        o.unit = named(&UNITS, s("unit")).unwrap_or(o.unit);
        o.scale_bar = b("scale_bar", o.scale_bar);
        o.legend = b("legend", o.legend);
        o.corner = named(&CORNERS, s("corner")).unwrap_or(o.corner);
        o.legend_title = s("legend_title").to_string();
        o.legend_size = named(&TEXT_SIZES, s("legend_size")).unwrap_or(o.legend_size);
        o.legend_box = b("legend_box", o.legend_box);
        o.caption = s("caption").to_string();
        o.caption_place = named(&PLACES, s("caption_place")).unwrap_or(o.caption_place);
        o.caption_size = named(&TEXT_SIZES, s("caption_size")).unwrap_or(o.caption_size);
        o.ink = crate::settings::parse_hex(s("ink"));
        o.clamped()
    }

    /// The same with every number brought into a range that makes sense.
    pub fn clamped(mut self) -> Options {
        self.degrees = self.degrees.clamp(1.0, 3600.0);
        self.every = self.every.max(1);
        self.first = self.first.max(1);
        self.fps = self.fps.clamp(1, 120);
        self.seconds = self.seconds.clamp(0.0, 3600.0);
        self.smooth = self.smooth.min(30);
        self.width = self.width.clamp(16, 7680);
        self.height = self.height.clamp(16, 7680);
        self.supersample = match self.supersample {
            0 | 1 => 1,
            2 | 3 => 2,
            _ => 4,
        };
        self.quality = self.quality.clamp(1, 100);
        if !self.dt.is_finite() || self.dt <= 0.0 {
            self.dt = 1.0;
        }
        // A film with no transparency in it is drawn on the page.
        if !self.format.keeps_alpha() && self.background == Background::Transparent {
            self.background = Background::Theme;
        }
        self
    }

    /// The film's size in pixels, for a viewport `view` across. Both even,
    /// as H.264 needs.
    pub fn output_size(&self, view: (usize, usize)) -> (usize, usize) {
        let (w, h) = match self.size {
            Size::Window => (view.0.max(16), view.1.max(16)),
            Size::Hd720 => (1280, 720),
            Size::Hd1080 => (1920, 1080),
            Size::Uhd => (3840, 2160),
            Size::Square => (1080, 1080),
            Size::Custom => (self.width as usize, self.height as usize),
        };
        (w & !1, h & !1)
    }

    /// The trajectory's frames used, as indices from 0.
    pub fn keys(&self, count: usize, now: usize) -> Vec<usize> {
        if !self.trajectory || count < 2 {
            return vec![now.min(count.saturating_sub(1))];
        }
        let first = (self.first.max(1) - 1).min(count - 1);
        let last = if self.last == 0 {
            count - 1
        } else {
            (self.last - 1).min(count - 1)
        };
        let (first, last) = if last < first {
            (last, first)
        } else {
            (first, last)
        };
        (first..=last).step_by(self.every.max(1)).collect()
    }
}

fn hex(c: [f32; 3]) -> String {
    let b = c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("#{:02x}{:02x}{:02x}", b[0], b[1], b[2])
}

// ---------------------------------------------------------------------------
// Recording
// ---------------------------------------------------------------------------

/// One moment of a recording: when, the camera then, and the trajectory's
/// frame shown.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub t: f32,
    pub camera: Camera,
    pub frame: usize,
}

/// How often the viewport is sampled while recording.
pub const RECORD_HZ: f32 = 30.0;

// ---------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------

/// One frame of the film: the camera, and where along the trajectory,
/// `t` of the way from frame `from` to frame `to`.
#[derive(Clone, Copy, Debug)]
pub struct Shot {
    pub camera: Camera,
    pub from: usize,
    pub to: usize,
    pub t: f32,
    /// When it is in the scene played, if one is.
    pub at: Option<f64>,
}

impl Shot {
    /// The trajectory frame nearest the shot.
    pub fn nearest(&self) -> usize {
        if self.t < 0.5 {
            self.from
        } else {
            self.to
        }
    }
}

/// Seconds a film that only moves the camera runs, when not told.
const CAMERA_SECONDS: f32 = 6.0;

/// Turn `base` through `angle` radians about `axis`.
pub fn turned(base: &Camera, axis: Axis, angle: f32) -> Camera {
    let mut cam = *base;
    match axis {
        Axis::Vertical => cam.rotate(angle, 0.0),
        Axis::Horizontal => cam.rotate(0.0, angle),
        Axis::View => {
            let (s, c) = angle.sin_cos();
            let roll = [[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]];
            cam.orientation = render::orthonormal(render::mul(roll, cam.orientation));
        }
    }
    cam
}

/// Somewhere between two cameras.
fn between(a: &Camera, b: &Camera, t: f32) -> Camera {
    let mix = |x: f32, y: f32| x + (y - x) * t;
    let mut o = a.orientation;
    for (r, row) in o.iter_mut().enumerate() {
        for (k, v) in row.iter_mut().enumerate() {
            *v = mix(a.orientation[r][k], b.orientation[r][k]);
        }
    }
    Camera {
        orientation: render::orthonormal(o),
        zoom: mix(a.zoom, b.zoom),
        pan: [mix(a.pan[0], b.pan[0]), mix(a.pan[1], b.pan[1])],
        center: std::array::from_fn(|k| mix(a.center[k], b.center[k])),
        radius: mix(a.radius, b.radius),
        perspective: if t < 0.5 {
            a.perspective
        } else {
            b.perspective
        },
        slab: if t < 0.5 { a.slab } else { b.slab },
        near: if t < 0.5 { a.near } else { b.near },
        haze: if t < 0.5 { a.haze } else { b.haze },
    }
}

/// The film's shots, from the options, the camera as it is, the trajectory
/// frame shown and how many there are, and a recording if there is one.
pub fn plan(
    o: &Options,
    base: &Camera,
    now: usize,
    count: usize,
    recording: Option<&[Sample]>,
) -> Vec<Shot> {
    let fps = o.fps.max(1) as f32;
    if let (Motion::Recorded, Some(rec)) = (o.motion, recording.filter(|r| !r.is_empty())) {
        return plan_recorded(o, rec, fps);
    }
    let keys = o.keys(count, now);
    let moving = keys.len() > 1;
    let natural = if moving {
        (keys.len() - 1) * (o.smooth as usize + 1) + 1
    } else {
        (CAMERA_SECONDS * fps) as usize
    };
    // Ping-pong goes there and back, the ends once each.
    let total = if o.seconds > 0.0 {
        (o.seconds * fps).round().max(1.0) as usize
    } else if o.pingpong {
        (2 * natural).saturating_sub(2).max(1)
    } else {
        natural
    };
    let span = |i: usize| -> f32 {
        if total < 2 {
            0.0
        } else if o.pingpong {
            let x = i as f32 / total as f32;
            1.0 - (1.0 - 2.0 * x).abs()
        } else {
            i as f32 / (total - 1) as f32
        }
    };
    (0..total)
        .map(|i| {
            // Along the trajectory.
            let u = span(i) * (keys.len() - 1) as f32;
            let a = (u.floor() as usize).min(keys.len() - 1);
            let b = (a + 1).min(keys.len() - 1);
            let frac = u - a as f32;
            let (from, to, t) = if o.smooth > 0 {
                (keys[a], keys[b], frac)
            } else {
                let k = keys[if frac < 0.5 { a } else { b }];
                (k, k, 0.0)
            };
            // And the camera, which keeps going round however the frames go.
            let c = if total < 2 {
                0.0
            } else if o.seamless || o.motion == Motion::Rock {
                i as f32 / total as f32
            } else {
                i as f32 / (total - 1) as f32
            };
            let camera = match o.motion {
                Motion::Turn => turned(base, o.axis, o.degrees.to_radians() * c),
                Motion::Rock => turned(
                    base,
                    o.axis,
                    o.degrees.to_radians() * (std::f32::consts::TAU * c).sin(),
                ),
                Motion::Still | Motion::Recorded | Motion::Scene => *base,
            };
            Shot {
                camera,
                from,
                to,
                t,
                at: None,
            }
        })
        .collect()
}

fn plan_recorded(o: &Options, rec: &[Sample], fps: f32) -> Vec<Shot> {
    let start = rec[0].t;
    let length = (rec[rec.len() - 1].t - start).max(0.0);
    let total = ((length * fps).round() as usize + 1).max(1);
    let mut j = 0;
    (0..total)
        .map(|i| {
            let t = start + i as f32 / fps;
            while j + 1 < rec.len() - 1 && rec[j + 1].t <= t {
                j += 1;
            }
            let (a, b) = (&rec[j], &rec[(j + 1).min(rec.len() - 1)]);
            let gap = b.t - a.t;
            let f = if gap > 1e-6 {
                ((t - a.t) / gap).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let camera = between(&a.camera, &b.camera, f);
            let (from, to, t) = if o.smooth > 0 && a.frame != b.frame {
                (a.frame, b.frame, f)
            } else {
                let k = if f < 0.5 { a.frame } else { b.frame };
                (k, k, 0.0)
            };
            Shot {
                camera,
                from,
                to,
                t,
                at: None,
            }
        })
        .collect()
}

/// A scene at `t`: where its camera is and what frame is on, as the
/// viewport has it.
fn moment(o: &Options, scene: &Timeline, t: f64, view: (usize, usize), count: usize) -> Shot {
    let m = scene.at(t, view, count);
    let (from, to, part) = if o.smooth > 0 {
        let from = (m.along.floor() as usize).min(count.saturating_sub(1));
        let to = (from + 1).min(count.saturating_sub(1));
        (from, to, m.along.fract() as f32)
    } else {
        (m.frame, m.frame, 0.0)
    };
    Shot {
        camera: m.camera,
        from,
        to,
        t: part,
        at: Some(t),
    }
}

/// The shots of a scene, for a viewport `view` across and a trajectory of
/// `count` frames. The last is the scene's end, unless that is where it
/// began and the film is to loop: then it is left to the first.
pub fn plan_scene(o: &Options, scene: &Timeline, view: (usize, usize), count: usize) -> Vec<Shot> {
    let fps = o.fps.max(1) as f64;
    let steps = (scene.length * fps).round() as usize;
    let total = if o.seamless && steps > 1 && scene.loops() {
        steps
    } else {
        steps + 1
    };
    let edges = scene.edges();
    (0..total)
        .map(|i| {
            // On the moment a move ends or a cut falls when that is where
            // the frame is, whatever the last digit of the sum says.
            let t = (i as f64 / fps).min(scene.length);
            let k = edges.partition_point(|e| *e < t - 1e-6);
            let t = edges.get(k).filter(|e| **e < t + 1e-6).map_or(t, |e| *e);
            moment(o, scene, t, view, count)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Posing
// ---------------------------------------------------------------------------

/// How far `b` is from `a`, the short way round the cell where there is
/// one: an atom that left one side and came back in at the other has moved
/// a little, not across the box.
fn displacement(a: [f32; 3], b: [f32; 3], cell: Option<&crate::pbc::Frame>) -> [f32; 3] {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    cell.map_or(d, |c| c.shortest(d))
}

/// Put `s` where a shot is along its trajectory: at a frame, or blended
/// between two.
pub fn pose(s: &mut Structure, shot: &Shot) {
    if s.frame_count() < 2 {
        return;
    }
    if shot.from == shot.to || shot.t <= 1e-4 {
        s.set_frame(shot.from);
        return;
    }
    if shot.t >= 1.0 - 1e-4 {
        s.set_frame(shot.to);
        return;
    }
    let frames = s.frames.clone();
    let (Some(a), Some(b)) = (frames.get(shot.from), frames.get(shot.to)) else {
        return;
    };
    s.set_frame(shot.from);
    if a.pos.len() != s.atoms.len() || b.pos.len() != s.atoms.len() {
        return;
    }
    let t = shot.t;
    let cell = a.cell.and_then(crate::pbc::Frame::new);
    for (atom, (pa, pb)) in s.atoms.iter_mut().zip(a.pos.iter().zip(&b.pos)) {
        let d = displacement(*pa, *pb, cell.as_ref());
        atom.pos = [pa[0] + d[0] * t, pa[1] + d[1] * t, pa[2] + d[2] * t];
    }
    if let (Some(ca), Some(cb)) = (a.cell, b.cell) {
        let mix = |x: f32, y: f32| x + (y - x) * t;
        s.cell = Some(Cell {
            origin: std::array::from_fn(|k| mix(ca.origin[k], cb.origin[k])),
            vectors: std::array::from_fn(|i| {
                std::array::from_fn(|k| mix(ca.vectors[i][k], cb.vectors[i][k]))
            }),
        });
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

/// How the app draws a structure posed.
pub type Build = Arc<dyn Fn(&Structure) -> Scene + Send + Sync>;

/// How things are shown for part of a film.
#[derive(Clone)]
pub struct Look {
    /// With all its representations, layers and colours.
    pub build: Build,
    pub style: Style,
    /// The colour key, drawn when the options ask for it.
    pub legend: Option<Legend>,
    /// Text pinned to atoms, by atom index, following them frame by frame.
    pub labels: Vec<(u32, String)>,
    /// What is measured, and the structure laid over if it is of that one.
    /// Drawn in films of a scene, whose script may have asked for it.
    pub measures: Vec<(Measurement, Option<Arc<Structure>>)>,
}

/// A scene being filmed: its timeline, and how things are shown once each
/// of its changes is made. Before the first they are as in the job itself.
pub struct Acted {
    pub timeline: Arc<Timeline>,
    /// What is measured before the first change.
    pub measures: Vec<(Measurement, Option<Arc<Structure>>)>,
    pub looks: Vec<Look>,
}

/// What a frame of the film is drawn from, besides its shot.
pub struct Job {
    /// The structure as loaded, posed afresh for each shot.
    pub structure: Structure,
    /// How the app draws a structure posed, with all its representations,
    /// layers and colours.
    pub build: Build,
    pub style: Style,
    /// The page the app draws on, for `Background::Theme`.
    pub page: [f32; 3],
    /// The viewport's size, which the camera's pan is measured against.
    pub view: (usize, usize),
    pub shots: Vec<Shot>,
    pub options: Options,
    /// The colour key, drawn when the options ask for it.
    pub legend: Option<Legend>,
    /// Text pinned to atoms, by atom index, following them frame by frame.
    pub labels: Vec<(u32, String)>,
    pub scene: Option<Acted>,
}

/// How things are shown in one shot.
struct Seen<'a> {
    build: &'a Build,
    style: Style,
    legend: Option<&'a Legend>,
    labels: &'a [(u32, String)],
}

impl Job {
    /// Which look a shot is in, counted from the job's own.
    fn look_at(&self, shot: &Shot) -> usize {
        match (&self.scene, shot.at) {
            (Some(s), Some(t)) => s.timeline.look(t).min(s.looks.len()),
            _ => 0,
        }
    }

    fn look(&self, n: usize) -> Seen<'_> {
        let made = self
            .scene
            .as_ref()
            .and_then(|s| s.looks.get(n.checked_sub(1)?));
        match made {
            Some(l) => Seen {
                build: &l.build,
                style: l.style,
                legend: l.legend.as_ref(),
                labels: &l.labels,
            },
            None => Seen {
                build: &self.build,
                style: self.style,
                legend: self.legend.as_ref(),
                labels: &self.labels,
            },
        }
    }

    /// The colour behind everything, whatever is transparent on the page.
    fn page_shown(&self) -> [f32; 3] {
        match self.options.background {
            Background::Color(c) => c,
            Background::Theme | Background::Transparent => self.page,
        }
    }

    /// The moments a shot is exposed at: one, or several over the time the
    /// shutter is open in a scene that asks for motion blur. A cut closes
    /// the shutter, so that no frame has two views in it.
    fn exposures(&self, shot: &Shot) -> Vec<Shot> {
        let (Some(scene), Some(t)) = (&self.scene, shot.at) else {
            return vec![*shot];
        };
        let Some(blur) = scene.timeline.blur(t) else {
            return vec![*shot];
        };
        let open = blur.shutter / self.options.fps.max(1) as f64;
        let open = open.min(scene.timeline.next_cut(t).map_or(open, |c| c - t));
        let count = self.structure.frame_count();
        let all: Vec<Shot> = (0..blur.samples)
            .map(|k| {
                let t = t + open * k as f64 / blur.samples as f64;
                moment(&self.options, &scene.timeline, t, self.view, count)
            })
            .collect();
        // Nothing moves: one is as good as all of them.
        let still =
            |s: &Shot| (s.camera, s.from, s.to, s.t) == (shot.camera, shot.from, shot.to, shot.t);
        if all.iter().all(still) {
            return vec![*shot];
        }
        all
    }
}

/// The mean of exposures of one size, each pixel weighted by how much of it
/// is there.
fn average(all: &[Vec<u8>]) -> Vec<u8> {
    use rayon::prelude::*;
    let n = all.len() as u32;
    let mut out = vec![0u8; all[0].len()];
    out.par_chunks_mut(4096).enumerate().for_each(|(k, part)| {
        for (j, o) in part.chunks_exact_mut(4).enumerate() {
            let at = k * 4096 + j * 4;
            let mut sum = [0u32; 4];
            for e in all {
                let p = &e[at..at + 4];
                let a = p[3] as u32;
                for c in 0..3 {
                    sum[c] += p[c] as u32 * a;
                }
                sum[3] += a;
            }
            if sum[3] > 0 {
                for c in 0..3 {
                    o[c] = ((sum[c] + sum[3] / 2) / sum[3]) as u8;
                }
            }
            o[3] = ((sum[3] + n / 2) / n) as u8;
        }
    });
    out
}

/// A drawn frame, as straight (not premultiplied) RGBA.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// Neither side of a frame is drawn larger than this, however much it is
/// supersampled: graphics cards stop at 8192 or 16384.
const MAX_SIDE: usize = 8192;

/// What a job keeps from one frame to the next, so a scene is built only
/// when the structure has moved.
pub struct Drawer<'a> {
    job: &'a Job,
    posed: Structure,
    last: Option<(usize, usize, usize, u32)>,
    scene: Option<Scene>,
    font: Option<ab_glyph::FontRef<'static>>,
}

static FONT: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");

impl<'a> Drawer<'a> {
    pub fn new(job: &'a Job) -> Self {
        Drawer {
            job,
            posed: job.structure.clone(),
            last: None,
            scene: None,
            font: ab_glyph::FontRef::try_from_slice(FONT).ok(),
        }
    }

    /// Shot `i`, `width` by `height`, drawn `ss` times over.
    pub fn draw(&mut self, i: usize, width: usize, height: usize, ss: usize) -> Picture {
        let shot = self.job.shots[i];
        let exposures = self.job.exposures(&shot);
        let mut ss = if self.job.options.traced {
            1
        } else {
            ss.max(1)
        };
        while ss > 1 && (width * ss > MAX_SIDE || height * ss > MAX_SIDE) {
            ss /= 2;
        }
        let mut all: Vec<Vec<u8>> = exposures
            .iter()
            .map(|e| self.expose(e, width, height, ss))
            .collect();
        let mut pic = Picture {
            width,
            height,
            rgba: if all.len() == 1 {
                all.remove(0)
            } else {
                average(&all)
            },
        };
        // Written over once, sharp, for the middle of the exposure.
        let shot = exposures[exposures.len() / 2];
        if exposures.len() > 1 {
            pose(&mut self.posed, &shot);
            self.last = None;
        }
        let cam = self.framed(&shot, width * ss, height * ss);
        let mut small = cam;
        small.pan = [cam.pan[0] / ss as f32, cam.pan[1] / ss as f32];
        self.measure(&mut pic, &shot, &small);
        self.pin_labels(&mut pic, &shot, &small);
        self.overlay(&mut pic, &shot, &cam, ss);
        pic
    }

    /// A shot's camera for a picture `rw` by `rh`. The pan is in the
    /// viewport's pixels; the picture is framed on its shorter side, as the
    /// viewport is.
    fn framed(&self, shot: &Shot, rw: usize, rh: usize) -> Camera {
        let mut cam = shot.camera;
        let k = rw.min(rh) as f32 / self.job.view.0.min(self.job.view.1).max(1) as f32;
        cam.pan = [cam.pan[0] * k, cam.pan[1] * k];
        cam
    }

    /// What a shot sees, as RGBA `width` by `height`, with nothing written
    /// over it.
    fn expose(&mut self, shot: &Shot, width: usize, height: usize, ss: usize) -> Vec<u8> {
        let job = self.job;
        let o = &job.options;
        let n = job.look_at(shot);
        let look = job.look(n);
        let key = (n, shot.from, shot.to, (shot.t * 10_000.0) as u32);
        if self.last != Some(key) || self.scene.is_none() {
            pose(&mut self.posed, shot);
            self.scene = Some((look.build)(&self.posed).stamp());
            self.last = Some(key);
        }
        let scene = self.scene.as_ref().expect("built above");
        let (rw, rh) = (width * ss, height * ss);
        let cam = self.framed(shot, rw, rh);

        if o.traced {
            let traced =
                crate::trace::trace(scene, &cam, width, height, look.style, &Default::default())
                    .expect("not cancelled");
            return match o.background {
                Background::Transparent => traced.transparent(),
                Background::Theme | Background::Color(_) => {
                    let page = match o.background {
                        Background::Color(c) => c,
                        _ => job.page,
                    };
                    let mut rgba = traced.develop(page).bgra;
                    for p in rgba.chunks_exact_mut(4) {
                        p.swap(0, 2);
                    }
                    rgba
                }
            };
        }

        let big = match o.background {
            Background::Transparent => render::render_transparent(scene, &cam, rw, rh, look.style),
            Background::Theme | Background::Color(_) => {
                let page = match o.background {
                    Background::Color(c) => c,
                    _ => job.page,
                };
                let mut rgba = render::render(scene, &cam, rw, rh, page, look.style).bgra;
                for p in rgba.chunks_exact_mut(4) {
                    p.swap(0, 2);
                    p[3] = 255;
                }
                rgba
            }
        };
        shrink(&big, rw, rh, ss)
    }

    /// The scene's measurements, dashed from atom to atom with their
    /// figures.
    fn measure(&self, pic: &mut Picture, shot: &Shot, cam: &Camera) {
        let (Some(scene), Some(font)) = (&self.job.scene, &self.font) else {
            return;
        };
        let measures = match self.job.look_at(shot) {
            0 => &scene.measures,
            n => &scene.looks[n - 1].measures,
        };
        // The figures as large as the labels, and the rest by them as it is
        // in the viewport, where they are twelve points high.
        let size = label_size(pic);
        let u = size / 12.0;
        let ends: Vec<_> = measures
            .iter()
            .flat_map(|(m, other)| m.segments(other.as_deref().unwrap_or(&self.posed)))
            .filter_map(|(a, b)| {
                Some((
                    on_picture(cam, pic.width, pic.height, a)?,
                    on_picture(cam, pic.width, pic.height, b)?,
                ))
            })
            .collect();
        for (wide, a, color) in [(3.5, 0.8, [0.102; 3]), (1.75, 1.0, [1.0, 0.824, 0.247])] {
            for &(from, to) in &ends {
                dashes(pic, from, to, wide * u, [5.0 * u, 4.0 * u], a, color);
            }
        }
        for (m, other) in measures {
            let s = other.as_deref().unwrap_or(&self.posed);
            let Some(((x, y), v)) = m
                .anchor(s)
                .and_then(|p| on_picture(cam, pic.width, pic.height, p))
                .zip(m.value(s))
            else {
                continue;
            };
            // Dark on light or light on dark, the other way round from the
            // page.
            let (ink, page) = (self.ink(), self.job.page_shown());
            let said = m.kind.format(v);
            let (x, pad) = (x + 6.0 * u, 5.0 * u);
            let w = text_width(font, &said, size) + pad * 2.0;
            rect(pic, x, y - 9.0 * u, w, 17.0 * u, ink);
            text(pic, font, &said, x + pad, y + size * 0.33, size, page);
        }
    }

    /// The labels pinned to atoms, where the atoms are in this shot.
    fn pin_labels(&self, pic: &mut Picture, shot: &Shot, cam: &Camera) {
        let Some(font) = &self.font else { return };
        let pinned: Vec<([f32; 3], &str)> = self
            .job
            .look(self.job.look_at(shot))
            .labels
            .iter()
            .filter_map(|(a, t)| Some((self.posed.atoms.get(*a as usize)?.pos, t.as_str())))
            .collect();
        let size = label_size(pic);
        draw_labels(pic, font, cam, &pinned, size, self.ink(), self.job.page);
    }

    /// The text, the scale bar and the legend, over the frame. Each keeps
    /// to a corner, and what shares a corner is stacked inwards from it.
    fn overlay(&self, pic: &mut Picture, shot: &Shot, cam: &Camera, ss: usize) {
        let o = &self.job.options;
        let Some(font) = &self.font else { return };
        let (w, h) = (pic.width as f32, pic.height as f32);
        let short = w.min(h);
        let margin = (short * 0.035).max(6.0);
        let small = (short * 0.032).max(10.0);
        let gap = small * 0.9;
        let ink = self.ink();
        // How far in from its edge each corner is filled.
        let mut used = [0.0f32; 4];

        let mut info = Vec::new();
        let count = self.job.structure.frame_count();
        if o.counter && count > 1 {
            info.push(format!("frame {} / {}", shot.nearest() + 1, count));
        }
        if o.time {
            if let Some(step) = self.step(shot) {
                info.push(format!("step {}", thousands(step.round() as i64)));
                info.push(time_label(step * o.dt as f64, o.unit));
            }
        }
        if !info.is_empty() {
            text(
                pic,
                font,
                &info.join("   ·   "),
                margin,
                h - margin,
                small,
                ink,
            );
            used[Corner::BottomLeft.index()] += small + gap;
        }

        if o.scale_bar {
            // Pixels to the ångström at the depth of the centre, in the
            // picture as finally drawn.
            let per = cam_scale(cam, pic.width * ss, pic.height * ss) / ss as f32;
            if per > 0.0 {
                let (len, label) = nice_length(w * 0.18 / per);
                let bar = len * per;
                let thick = (short * 0.007).max(2.0);
                let (x1, y) = (w - margin, h - margin);
                rect(pic, x1 - bar, y - thick, bar, thick, ink);
                let tw = text_width(font, &label, small);
                text(
                    pic,
                    font,
                    &label,
                    x1 - bar / 2.0 - tw / 2.0,
                    y - thick - small * 0.45,
                    small,
                    ink,
                );
                used[Corner::BottomRight.index()] += thick + small * 1.3 + gap;
            }
        }

        // The film's own caption, and the one the scene has up.
        let said = match (&self.job.scene, shot.at) {
            (Some(s), Some(t)) => s.timeline.caption(t).trim(),
            _ => "",
        };
        for (caption, p, fits) in [
            (o.caption.trim(), o.caption_place, false),
            (said, Place::Bottom, true),
        ] {
            if caption.is_empty() {
                continue;
            }
            let mut size = caption_size(short) * o.caption_size.factor();
            if fits {
                size = fitted(font, caption, size, w - margin * 2.0);
            }
            let tw = text_width(font, caption, size);
            let x = match p {
                Place::TopLeft | Place::BottomLeft => margin,
                Place::Top | Place::Bottom => (w - tw) / 2.0,
                Place::TopRight | Place::BottomRight => w - margin - tw,
            };
            // A centred caption clears whatever is in either corner of its
            // edge, and both are then filled to below it.
            let sides = match p.corner() {
                Some(c) => vec![c],
                None if p.bottom() => vec![Corner::BottomLeft, Corner::BottomRight],
                None => vec![Corner::TopLeft, Corner::TopRight],
            };
            let before = sides.iter().map(|c| used[c.index()]).fold(0.0, f32::max);
            let y = if p.bottom() {
                h - margin - before
            } else {
                margin + before + size * 0.8
            };
            if fits {
                // It lies over the structure, so on a strip of the page, as
                // labels do.
                let pad = size * 0.3;
                for py in (y - size * 0.8 - pad) as i64..(y + size * 0.2 + pad) as i64 {
                    for px in (x - pad) as i64..(x + tw + pad) as i64 {
                        blend(pic, px, py, 0.85, self.job.page_shown());
                    }
                }
            }
            text(pic, font, caption, x, y, size, ink);
            for c in sides {
                used[c.index()] = before + size + gap;
            }
        }

        let legend = self.job.look(self.job.look_at(shot)).legend;
        if let (true, Some(legend)) = (o.legend, legend) {
            let titled;
            let legend = match o.legend_title.trim() {
                "" => legend,
                t => {
                    titled = legend.titled(t);
                    &titled
                }
            };
            let f = o.legend_size.factor();
            let (small, short) = (small * f, short * f);
            let c = o.corner;
            let (lw, lh) = legend_size(font, legend, small, short);
            // The backdrop's border, inside the margin.
            let pad = if o.legend_box { small * 0.7 } else { 0.0 };
            let x = if c.right() {
                w - margin - pad - lw
            } else {
                margin + pad
            };
            let y = if c.bottom() {
                h - margin - pad - used[c.index()] - lh
            } else {
                margin + pad + used[c.index()]
            };
            if o.legend_box {
                let page = match o.background {
                    Background::Color(c) => c,
                    _ => self.job.page,
                };
                veil(
                    pic,
                    x - pad,
                    y - pad,
                    lw + pad * 2.0,
                    lh + pad * 1.4,
                    pad * 0.8,
                    page,
                    0.85,
                );
            }
            draw_legend(pic, font, legend, x, y, small, short, ink);
        }
    }

    /// The simulation step a shot is at, blended as its positions are.
    fn step(&self, shot: &Shot) -> Option<f64> {
        let frames = &self.job.structure.frames;
        let a = frames.get(shot.from)?.step? as f64;
        let b = frames
            .get(shot.to)
            .and_then(|f| f.step)
            .map(|s| s as f64)
            .unwrap_or(a);
        Some(a + (b - a) * shot.t as f64)
    }

    /// What colour writing is in: the one asked for, or the one that
    /// stands out from the background.
    fn ink(&self) -> [f32; 3] {
        if let Some(c) = self.job.options.ink {
            return c;
        }
        auto_ink(self.job.options.background, self.job.page)
    }
}

/// How large a caption is in a picture whose shorter side is `short`.
fn caption_size(short: f32) -> f32 {
    (short * 0.05).max(12.0)
}

/// As large as `size`, or as goes across `width`.
fn fitted(font: &ab_glyph::FontRef<'static>, text: &str, size: f32, width: f32) -> f32 {
    size * (width / text_width(font, text, size).max(1.0)).min(1.0)
}

/// The size to set a scene's caption in for it to be as large over a view
/// `width` across, `short` on its shorter side, as in the film: in ems, as
/// type is measured elsewhere, and not from the top of a line to its foot.
pub fn caption_ems(text: &str, width: f32, short: f32) -> f32 {
    use ab_glyph::Font;
    let Some(font) = font() else {
        return caption_size(short);
    };
    let size = fitted(&font, text, caption_size(short), width - short * 0.07);
    size * font.units_per_em().unwrap_or(1000.0) / font.height_unscaled().max(1.0)
}

/// Whichever of dark or light writing stands out from `background`, drawn
/// on `page` when it is the theme's or transparent.
pub fn auto_ink(background: Background, page: [f32; 3]) -> [f32; 3] {
    let ground = match background {
        Background::Color(c) => c,
        Background::Theme | Background::Transparent => page,
    };
    let luma = 0.2126 * ground[0] + 0.7152 * ground[1] + 0.0722 * ground[2];
    if luma > 0.5 {
        [0.10, 0.10, 0.12]
    } else {
        [0.94, 0.94, 0.95]
    }
}

/// Pixels to the ångström at the centre's depth, as the renderers frame a
/// picture `width` by `height`.
fn cam_scale(cam: &Camera, width: usize, height: usize) -> f32 {
    (width.min(height) as f32) / (2.2 * cam.radius.max(1e-6)) * cam.zoom
}

/// A round length for a scale bar no longer than `most` ångström, and how
/// it reads.
fn nice_length(most: f32) -> (f32, String) {
    let mut best = 1.0;
    let mut p = 0.01f32;
    while p < 1e7 {
        for m in [1.0, 2.0, 5.0] {
            if m * p <= most {
                best = m * p;
            }
        }
        p *= 10.0;
    }
    let label = if best >= 10.0 {
        format!("{} nm", trim(best / 10.0))
    } else {
        format!("{} Å", trim(best))
    };
    (best, label)
}

fn trim(x: f32) -> String {
    let s = format!("{x:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// Simulated time, in the largest unit that keeps it above one.
fn time_label(t: f64, unit: TimeUnit) -> String {
    let fs = match unit {
        TimeUnit::Tau => return format!("t = {} τ", trim(t as f32)),
        TimeUnit::Fs => t,
        TimeUnit::Ps => t * 1e3,
    };
    let (v, u) = if fs.abs() >= 1e9 {
        (fs / 1e9, "µs")
    } else if fs.abs() >= 1e6 {
        (fs / 1e6, "ns")
    } else if fs.abs() >= 1e3 {
        (fs / 1e3, "ps")
    } else {
        (fs, "fs")
    };
    format!("t = {v:.2} {u}")
}

/// The legend's sizes, from the size of its writing: the title's, the
/// labels', a ramp's length and thickness, and a row of swatches' height.
fn legend_metrics(small: f32, short: f32) -> (f32, f32, f32, f32, f32) {
    (
        small * 0.95,
        small * 0.9,
        (short * 0.26).max(80.0),
        (small * 0.55).max(4.0),
        small * 1.45,
    )
}

fn legend_size(
    font: &ab_glyph::FontRef<'static>,
    legend: &Legend,
    small: f32,
    short: f32,
) -> (f32, f32) {
    let (title, label, length, thick, row) = legend_metrics(small, short);
    match legend {
        Legend::Ramp {
            title: t,
            low,
            high,
            ..
        } => {
            let ends = text_width(font, low, label) + text_width(font, high, label) + label;
            (
                length.max(ends).max(text_width(font, t, title)),
                title * 1.5 + thick + label * 1.5,
            )
        }
        Legend::Swatches {
            title: t,
            items,
            more,
        } => {
            let dot = label * 1.3;
            let widest = items
                .iter()
                .map(|(_, n)| text_width(font, n, label))
                .fold(0.0, f32::max);
            let rows = items.len() + usize::from(*more > 0);
            (
                text_width(font, t, title).max(dot + widest),
                title * 1.5 + rows as f32 * row,
            )
        }
    }
}

/// The legend with its top left corner at `x`, `y`.
#[allow(clippy::too_many_arguments)]
fn draw_legend(
    pic: &mut Picture,
    font: &ab_glyph::FontRef<'static>,
    legend: &Legend,
    x: f32,
    y: f32,
    small: f32,
    short: f32,
    ink: [f32; 3],
) {
    let (title_size, label, _, thick, row) = legend_metrics(small, short);
    let faint = ink.map(|v| v * 0.75 + 0.125);
    match legend {
        Legend::Ramp {
            title,
            colors,
            low,
            high,
        } => {
            text(pic, font, title, x, y + title_size * 0.85, title_size, ink);
            let (w, _) = legend_size(font, legend, small, short);
            let top = y + title_size * 1.5;
            let n = colors.len().max(1);
            // Each colour its share of the bar, blended into the next.
            for px in 0..w.ceil() as usize {
                let t = (px as f32 + 0.5) / w * (n - 1) as f32;
                let (i, f) = (t.floor() as usize, t.fract());
                let a = colors[i.min(n - 1)];
                let b = colors[(i + 1).min(n - 1)];
                let c = [
                    a[0] + (b[0] - a[0]) * f,
                    a[1] + (b[1] - a[1]) * f,
                    a[2] + (b[2] - a[2]) * f,
                ];
                rect(pic, x + px as f32, top, 1.0, thick, c);
            }
            let base = top + thick + label * 1.15;
            text(pic, font, low, x, base, label, faint);
            text(
                pic,
                font,
                high,
                x + w - text_width(font, high, label),
                base,
                label,
                faint,
            );
        }
        Legend::Swatches { title, items, more } => {
            text(pic, font, title, x, y + title_size * 0.85, title_size, ink);
            let mut top = y + title_size * 1.5;
            let r = label * 0.36;
            for (color, name) in items {
                let mid = top + row * 0.45;
                disc(pic, x + r, mid, r, *color);
                text(
                    pic,
                    font,
                    name,
                    x + label * 1.3,
                    mid + label * 0.35,
                    label,
                    ink,
                );
                top += row;
            }
            if *more > 0 {
                text(
                    pic,
                    font,
                    &format!("and {more} more"),
                    x + label * 1.3,
                    top + row * 0.45 + label * 0.35,
                    label,
                    faint,
                );
            }
        }
    }
}

/// A filled circle, its edge smoothed.
fn disc(pic: &mut Picture, cx: f32, cy: f32, r: f32, color: [f32; 3]) {
    let (x0, x1) = ((cx - r - 1.0).floor() as i64, (cx + r + 1.0).ceil() as i64);
    let (y0, y1) = ((cy - r - 1.0).floor() as i64, (cy + r + 1.0).ceil() as i64);
    for py in y0..y1 {
        for px in x0..x1 {
            let d = ((px as f32 + 0.5 - cx).powi(2) + (py as f32 + 0.5 - cy).powi(2)).sqrt();
            blend(pic, px, py, (r - d + 0.5).clamp(0.0, 1.0), color);
        }
    }
}

/// A rectangle of `color` with corners rounded by `r`, laid over the
/// picture at opacity `a`.
#[allow(clippy::too_many_arguments)]
fn veil(pic: &mut Picture, x: f32, y: f32, w: f32, h: f32, r: f32, color: [f32; 3], a: f32) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    for py in y.floor() as i64..(y + h).ceil() as i64 {
        for px in x.floor() as i64..(x + w).ceil() as i64 {
            // Distance outside the rounded rectangle, from the pixel's centre.
            let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
            let dx = (x + r - cx).max(cx - (x + w - r)).max(0.0);
            let dy = (y + r - cy).max(cy - (y + h - r)).max(0.0);
            let out = (dx * dx + dy * dy).sqrt() - r;
            blend(pic, px, py, a * (0.5 - out).clamp(0.0, 1.0), color);
        }
    }
}

/// Scale an RGBA picture down by `k`, each pixel the average of the block
/// it covers. Colour is averaged weighted by how opaque it is, so a soft
/// edge on nothing does not darken.
fn shrink(big: &[u8], bw: usize, bh: usize, k: usize) -> Vec<u8> {
    if k == 1 {
        return big.to_vec();
    }
    let (w, h) = (bw / k, bh / k);
    let mut out = vec![0u8; w * h * 4];
    use rayon::prelude::*;
    out.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let mut acc = [0u32; 4];
            for dy in 0..k {
                let line = ((y * k + dy) * bw + x * k) * 4;
                for dx in 0..k {
                    let p = &big[line + dx * 4..line + dx * 4 + 4];
                    let a = p[3] as u32;
                    acc[0] += p[0] as u32 * a;
                    acc[1] += p[1] as u32 * a;
                    acc[2] += p[2] as u32 * a;
                    acc[3] += a;
                }
            }
            let o = &mut row[x * 4..x * 4 + 4];
            if acc[3] > 0 {
                for c in 0..3 {
                    o[c] = ((acc[c] + acc[3] / 2) / acc[3]).min(255) as u8;
                }
            }
            o[3] = ((acc[3] + (k * k) as u32 / 2) / (k * k) as u32) as u8;
        }
    });
    out
}

/// Lay `color` over a pixel with coverage `a`.
fn blend(pic: &mut Picture, x: i64, y: i64, a: f32, color: [f32; 3]) {
    if x < 0 || y < 0 || x >= pic.width as i64 || y >= pic.height as i64 || a <= 0.0 {
        return;
    }
    let o = (y as usize * pic.width + x as usize) * 4;
    let p = &mut pic.rgba[o..o + 4];
    let a = a.min(1.0);
    let da = p[3] as f32 / 255.0;
    let oa = a + da * (1.0 - a);
    for c in 0..3 {
        let d = p[c] as f32 / 255.0;
        let v = if oa > 0.0 {
            (color[c] * a + d * da * (1.0 - a)) / oa
        } else {
            0.0
        };
        p[c] = (v * 255.0 + 0.5) as u8;
    }
    p[3] = (oa * 255.0 + 0.5) as u8;
}

/// How large the text pinned to atoms is.
fn label_size(pic: &Picture) -> f32 {
    (pic.width.min(pic.height) as f32 * 0.022).max(10.0)
}

/// Where a point of the structure falls in a picture, unless it is behind
/// the camera or too near it to be drawn.
fn on_picture(cam: &Camera, width: usize, height: usize, p: [f32; 3]) -> Option<(f32, f32)> {
    let (w, h) = (width as f32, height as f32);
    let q = [0, 1, 2].map(|i| p[i] - cam.center[i]);
    let v = cam.basis().map(|r| r[0] * q[0] + r[1] * q[1] + r[2] * q[2]);
    if !cam.clears(v, 0.0) {
        return None;
    }
    let (v, _) = cam.warp(v);
    let scale = w.min(h) / (2.2 * cam.radius) * cam.zoom;
    Some((
        w * 0.5 + cam.pan[0] + v[0] * scale,
        h * 0.5 + cam.pan[1] - v[1] * scale,
    ))
}

/// A line in dashes, `dash` long and as far apart as its second says, its
/// edges softened over a pixel.
fn dashes(
    pic: &mut Picture,
    from: (f32, f32),
    to: (f32, f32),
    wide: f32,
    dash: [f32; 2],
    a: f32,
    color: [f32; 3],
) {
    let d = (to.0 - from.0, to.1 - from.1);
    let long = d.0.hypot(d.1);
    let half = wide * 0.5;
    let reach = half + 1.0;
    let span = |a: f32, b: f32, most: usize| {
        let lo = (a.min(b) - reach).floor().max(0.0) as i64;
        (lo, (a.max(b) + reach).ceil().min(most as f32) as i64)
    };
    if long < 1e-3 {
        return;
    }
    let (x0, x1) = span(from.0, to.0, pic.width);
    let (y0, y1) = span(from.1, to.1, pic.height);
    for y in y0..y1 {
        for x in x0..x1 {
            let q = (x as f32 + 0.5 - from.0, y as f32 + 0.5 - from.1);
            let along = (q.0 * d.0 + q.1 * d.1) / long;
            let off = (q.0 * d.1 - q.1 * d.0).abs() / long;
            if along < 0.0 || along > long || along % (dash[0] + dash[1]) > dash[0] {
                continue;
            }
            blend(pic, x, y, a * (half + 0.5 - off).clamp(0.0, 1.0), color);
        }
    }
}

fn rect(pic: &mut Picture, x: f32, y: f32, w: f32, h: f32, color: [f32; 3]) {
    let (x0, x1, y0, y1) = (
        x.floor() as i64,
        (x + w).ceil() as i64,
        y.floor() as i64,
        (y + h).ceil() as i64,
    );
    for py in y0..y1 {
        let cy = ((py as f32 + 1.0).min(y + h) - (py as f32).max(y)).clamp(0.0, 1.0);
        for px in x0..x1 {
            let cx = ((px as f32 + 1.0).min(x + w) - (px as f32).max(x)).clamp(0.0, 1.0);
            blend(pic, px, py, cx * cy, color);
        }
    }
}

fn text_width(font: &ab_glyph::FontRef<'static>, s: &str, size: f32) -> f32 {
    use ab_glyph::{Font, ScaleFont};
    let f = font.as_scaled(size);
    let mut w = 0.0;
    let mut prev = None;
    for ch in s.chars() {
        let g = f.glyph_id(ch);
        if let Some(p) = prev {
            w += f.kern(p, g);
        }
        w += f.h_advance(g);
        prev = Some(g);
    }
    w
}

/// Write `s` with its baseline at `y`, from `x`.
fn text(
    pic: &mut Picture,
    font: &ab_glyph::FontRef<'static>,
    s: &str,
    x: f32,
    y: f32,
    size: f32,
    color: [f32; 3],
) {
    use ab_glyph::{point, Font, ScaleFont};
    let f = font.as_scaled(size);
    let mut caret = x;
    let mut prev = None;
    for ch in s.chars() {
        let id = f.glyph_id(ch);
        if let Some(p) = prev {
            caret += f.kern(p, id);
        }
        let glyph = id.with_scale_and_position(size, point(caret, y));
        caret += f.h_advance(id);
        prev = Some(id);
        if let Some(outlined) = font.outline_glyph(glyph) {
            let b = outlined.px_bounds();
            outlined.draw(|gx, gy, c| {
                blend(
                    pic,
                    b.min.x as i64 + gx as i64,
                    b.min.y as i64 + gy as i64,
                    c,
                    color,
                );
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// Text pinned to points of the structure, as `cam` sees them in `pic`: a
/// little to the right of each point, on a patch of the page so it reads
/// over whatever is behind.
pub fn draw_labels(
    pic: &mut Picture,
    font: &ab_glyph::FontRef<'static>,
    cam: &Camera,
    labels: &[([f32; 3], &str)],
    size: f32,
    ink: [f32; 3],
    page: [f32; 3],
) {
    let (w, h) = (pic.width as f32, pic.height as f32);
    let m = cam.basis();
    let scale = w.min(h) / (2.2 * cam.radius) * cam.zoom;
    for (p, label) in labels {
        let q = [
            p[0] - cam.center[0],
            p[1] - cam.center[1],
            p[2] - cam.center[2],
        ];
        let d = |r: [f32; 3]| r[0] * q[0] + r[1] * q[1] + r[2] * q[2];
        let v = [d(m[0]), d(m[1]), d(m[2])];
        // Behind a camera among the atoms, or too near it to be drawn.
        if !cam.clears(v, 0.0) {
            continue;
        }
        let (v, _) = cam.warp(v);
        let x = w * 0.5 + cam.pan[0] + v[0] * scale + size * 0.4;
        let y = h * 0.5 + cam.pan[1] - v[1] * scale;
        let tw = text_width(font, label, size);
        let pad = size * 0.25;
        for py in (y - size * 0.6 - pad) as i64..(y + size * 0.45 + pad) as i64 {
            for px in (x - pad) as i64..(x + tw + pad) as i64 {
                blend(pic, px, py, 0.85, page);
            }
        }
        text(pic, font, label, x, y + size * 0.35, size, ink);
    }
}

/// The font the film's text is set in, for anything else drawing text.
pub fn font() -> Option<ab_glyph::FontRef<'static>> {
    ab_glyph::FontRef::try_from_slice(FONT).ok()
}

/// Takes drawn frames into a file.
trait Sink {
    fn push(&mut self, pic: &Picture) -> Result<()>;
    fn finish(self: Box<Self>) -> Result<()>;
}

/// Where ffmpeg is, if it is anywhere: on the path, or where package
/// managers put it, since an app opened from the Finder or the Start menu
/// is not given the shell's path.
pub fn ffmpeg() -> Option<PathBuf> {
    static FOUND: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    FOUND
        .get_or_init(|| {
            which::which("ffmpeg").ok().or_else(|| {
                [
                    "/opt/homebrew/bin/ffmpeg",
                    "/usr/local/bin/ffmpeg",
                    "/usr/bin/ffmpeg",
                    "/snap/bin/ffmpeg",
                ]
                .into_iter()
                .map(PathBuf::from)
                .find(|p| p.is_file())
            })
        })
        .clone()
}

/// The H.264 encoder ffmpeg has, best first.
fn h264_encoder() -> Option<&'static str> {
    static FOUND: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| {
        let out = std::process::Command::new(ffmpeg()?)
            .args(["-hide_banner", "-encoders"])
            .output()
            .ok()?;
        let list = String::from_utf8_lossy(&out.stdout).to_string();
        [
            "libx264",
            "h264_videotoolbox",
            "h264_mf",
            "h264_nvenc",
            "h264_qsv",
            "h264_vaapi",
        ]
        .into_iter()
        .find(|e| list.split_whitespace().any(|w| w == *e))
    })
}

fn sink(o: &Options, path: &Path, width: usize, height: usize) -> Result<Box<dyn Sink>> {
    Ok(match o.format {
        Format::Gif => Box::new(Gif::new(path, o.fps)?),
        Format::Png => Box::new(Pngs::new(path)?),
        Format::Mp4 | Format::WebM | Format::Mov => Box::new(Ffmpeg::new(o, path, width, height)?),
    })
}

struct Gif {
    encoder: image::codecs::gif::GifEncoder<std::io::BufWriter<std::fs::File>>,
    fps: u32,
    next: u32,
}

/// How long a GIF shows frame `i`, in the hundredths of a second it counts
/// in: a rate that does not divide them evenly has some frames a hundredth
/// longer than others, so the film keeps its time. Most viewers draw
/// anything quicker than two of them far slower instead, so 50 frames a
/// second is the most there is.
fn gif_delay(i: u32, fps: u32) -> u32 {
    let fps = u64::from(fps.clamp(1, 50));
    let at = |i: u64| (i * 100 + fps / 2) / fps;
    (at(u64::from(i) + 1) - at(u64::from(i))) as u32
}

impl Gif {
    fn new(path: &Path, fps: u32) -> Result<Self> {
        let file = std::io::BufWriter::new(
            std::fs::File::create(path)
                .with_context(|| format!("could not write {}", path.display()))?,
        );
        let mut encoder = image::codecs::gif::GifEncoder::new_with_speed(file, 10);
        encoder.set_repeat(image::codecs::gif::Repeat::Infinite)?;
        Ok(Gif {
            encoder,
            fps,
            next: 0,
        })
    }
}

impl Sink for Gif {
    fn push(&mut self, pic: &Picture) -> Result<()> {
        // A GIF pixel is there or not.
        let mut rgba = pic.rgba.clone();
        for p in rgba.chunks_exact_mut(4) {
            p[3] = if p[3] >= 128 { 255 } else { 0 };
        }
        let buffer = image::RgbaImage::from_raw(pic.width as u32, pic.height as u32, rgba)
            .expect("sized to fit");
        self.encoder.encode_frame(image::Frame::from_parts(
            buffer,
            0,
            0,
            image::Delay::from_numer_denom_ms(10 * gif_delay(self.next, self.fps), 1),
        ))?;
        self.next += 1;
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<()> {
        // The trailer is written as the encoder goes.
        drop(self.encoder);
        Ok(())
    }
}

struct Pngs {
    dir: PathBuf,
    stem: String,
    next: usize,
}

impl Pngs {
    /// Frames go in a folder made at `dir`, each named after it.
    fn new(dir: &Path) -> Result<Self> {
        let dir = dir.to_path_buf();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("could not make {}", dir.display()))?;
        let stem = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "frame".into());
        Ok(Pngs { dir, stem, next: 1 })
    }
}

impl Sink for Pngs {
    fn push(&mut self, pic: &Picture) -> Result<()> {
        let path = self.dir.join(format!("{}_{:05}.png", self.stem, self.next));
        image::save_buffer(
            &path,
            &pic.rgba,
            pic.width as u32,
            pic.height as u32,
            image::ColorType::Rgba8,
        )?;
        self.next += 1;
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<()> {
        Ok(())
    }
}

struct Ffmpeg {
    child: Option<std::process::Child>,
    stdin: Option<std::process::ChildStdin>,
}

impl Ffmpeg {
    fn new(o: &Options, path: &Path, width: usize, height: usize) -> Result<Self> {
        let exe = ffmpeg()
            .ok_or_else(|| anyhow!("{} needs ffmpeg, which was not found", o.format.label()))?;
        let mut cmd = std::process::Command::new(exe);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
        ])
        .args([
            "-s",
            &format!("{width}x{height}"),
            "-r",
            &o.fps.to_string(),
            "-i",
            "-",
        ]);
        match o.format {
            Format::Mp4 => {
                // x264 where ffmpeg has it, as most builds do; else the
                // system's own encoder.
                let q = o.quality as f32;
                match h264_encoder() {
                    Some("libx264") => {
                        let crf = (36.0 - q * 0.2).round().clamp(12.0, 40.0) as u32;
                        cmd.args([
                            "-c:v",
                            "libx264",
                            "-preset",
                            "slow",
                            "-crf",
                            &crf.to_string(),
                        ]);
                    }
                    Some("h264_videotoolbox") => {
                        cmd.args([
                            "-c:v",
                            "h264_videotoolbox",
                            "-q:v",
                            &((q * 0.9 + 10.0) as u32).to_string(),
                        ]);
                    }
                    Some(other) => {
                        let bps = (0.02 + 0.22 * (q / 100.0).powi(2))
                            * (width * height) as f32
                            * o.fps as f32;
                        cmd.args(["-c:v", other, "-b:v", &format!("{}", bps as u64)]);
                    }
                    None => {
                        bail!("this ffmpeg has no H.264 encoder; choose WebM, GIF or PNG frames")
                    }
                }
                cmd.args(["-pix_fmt", "yuv420p", "-movflags", "+faststart"]);
            }
            Format::WebM => {
                let crf = (52.0 - o.quality as f32 * 0.37).round().clamp(4.0, 63.0) as u32;
                cmd.args([
                    "-c:v",
                    "libvpx-vp9",
                    "-pix_fmt",
                    "yuva420p",
                    "-b:v",
                    "0",
                    "-crf",
                    &crf.to_string(),
                ])
                .args(["-row-mt", "1", "-auto-alt-ref", "0"]);
            }
            _ => {
                cmd.args([
                    "-c:v",
                    "prores_ks",
                    "-profile:v",
                    "4444",
                    "-pix_fmt",
                    "yuva444p10le",
                    "-vendor",
                    "apl0",
                ]);
            }
        }
        cmd.arg(path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().context("could not start ffmpeg")?;
        let stdin = child.stdin.take();
        Ok(Ffmpeg {
            child: Some(child),
            stdin,
        })
    }
}

impl Sink for Ffmpeg {
    fn push(&mut self, pic: &Picture) -> Result<()> {
        use std::io::Write;
        let Some(stdin) = self.stdin.as_mut() else {
            bail!("ffmpeg has stopped")
        };
        if stdin.write_all(&pic.rgba).is_err() {
            bail!("ffmpeg stopped taking frames");
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<()> {
        drop(self.stdin.take());
        let out = self.child.take().expect("taken once").wait_with_output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!(
                "ffmpeg failed: {}",
                err.lines().last().unwrap_or("no reason given")
            );
        }
        Ok(())
    }
}

impl Drop for Ffmpeg {
    fn drop(&mut self) {
        // Cancelled partway: stop it rather than leave it waiting.
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// How far an export has got, for the progress bar, and the flag that
/// stops it.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub cancel: AtomicBool,
}

/// A folder of our own that a film is made in before it goes where it was
/// asked for, so what is already there stays until the film is whole. It
/// goes again when dropped, unless a finished film could not leave it.
struct Staging {
    dir: PathBuf,
    keep: bool,
}

impl Staging {
    /// One in `folder`, so the film moves out of it by renaming.
    fn new(folder: &Path) -> Result<Self> {
        for n in 0.. {
            let dir = folder.join(format!(".profold-film-{}-{n}", std::process::id()));
            // Fails where there is one already, so it is only ever ours.
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Staging { dir, keep: false }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(e)
                        .with_context(|| format!("could not write in {}", folder.display()))
                }
            }
        }
        unreachable!("some name is free")
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// The number in a frame's name, `stem_00012.png`, as `Pngs` gives them.
fn frame_number(name: &std::ffi::OsStr, stem: &str) -> Option<usize> {
    let digits = name
        .to_str()?
        .strip_prefix(stem)?
        .strip_prefix('_')?
        .strip_suffix(".png")?;
    let n = digits.parse().ok()?;
    (format!("{n:05}") == digits).then_some(n)
}

/// Move the frames in `made` into the folder `target`, over any of the same
/// name, which go to `aside`, as do the later frames of a longer film made
/// there before. If one will not go, all is put back.
fn move_frames(made: &Path, target: &Path, aside: &Path) -> std::io::Result<()> {
    use std::fs::rename;
    std::fs::create_dir(aside)?;
    let mut names = std::fs::read_dir(made)?
        .map(|e| Ok(e?.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    names.sort();
    let place = |name: &std::ffi::OsStr| -> std::io::Result<()> {
        let (new, dest, old) = (made.join(name), target.join(name), aside.join(name));
        if dest.is_dir() {
            return Err(std::io::Error::other(format!(
                "{} is a folder",
                dest.display()
            )));
        }
        match rename(&dest, &old) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        rename(&new, &dest).inspect_err(|_| {
            let _ = rename(&old, &dest);
        })
    };
    for (i, name) in names.iter().enumerate() {
        if let Err(e) = place(name) {
            for name in names[..i].iter().rev() {
                let dest = target.join(name);
                if rename(&dest, made.join(name)).is_ok() {
                    let _ = rename(aside.join(name), &dest);
                }
            }
            return Err(e);
        }
    }
    // Played as a sequence, an earlier film's last frames would follow this
    // one's. One that will not go does no worse than it did before.
    let stem = made.file_name().unwrap_or_default().to_string_lossy();
    for entry in std::fs::read_dir(target)?.flatten() {
        let name = entry.file_name();
        let extra = frame_number(&name, &stem).is_some_and(|n| n > names.len());
        if extra && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = rename(entry.path(), aside.join(&name));
        }
    }
    Ok(())
}

/// The file or folder a film asked for at `path` is made as: with its
/// format's extension, in place of another film's, or after a name that
/// only has a dot in it, as `run.v2` does.
pub fn film_path(path: &Path, format: Format) -> PathBuf {
    let ends_as_film = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| Format::from_extension(e).is_some());
    let bare = match (ends_as_film, path.extension()) {
        (true, _) | (_, None) => path.with_extension(""),
        _ => path.to_path_buf(),
    };
    if format == Format::Png {
        return bare;
    }
    let mut name = bare.into_os_string();
    name.push(".");
    name.push(format.extension());
    name.into()
}

/// Draw every shot and write the film to `path`. When cancelled or failed
/// it stops early and leaves what was at `path` as it was.
pub fn export(job: &Job, path: &Path, progress: &Progress) -> Result<PathBuf> {
    let o = &job.options;
    if o.format.needs_ffmpeg() && ffmpeg().is_none() {
        bail!(
            "{} needs ffmpeg; install it, or choose MP4, GIF or PNG frames",
            o.format.label()
        );
    }
    let asked = path;
    let path = film_path(asked, o.format);
    if o.format != Format::Png && path != asked && path.exists() {
        // Whoever chose the name was asked about another.
        bail!(
            "{} is there already; give its whole name to replace it",
            path.display()
        );
    }
    let name = path
        .file_name()
        .ok_or_else(|| anyhow!("{} is not a name for a film", path.display()))?;
    // A link stays one: what it points to is replaced.
    let target = if path.is_symlink() {
        std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone())
    } else {
        path.clone()
    };
    let folder = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let mut staging = if o.format == Format::Png {
        if target.is_dir() {
            Staging::new(&target)?
        } else if target.exists() {
            bail!("could not make {}: a file has that name", target.display());
        } else {
            std::fs::create_dir_all(folder)
                .with_context(|| format!("could not make {}", folder.display()))?;
            Staging::new(folder)?
        }
    } else {
        if target.exists() {
            // Told now rather than once the film is made.
            std::fs::OpenOptions::new()
                .write(true)
                .open(&target)
                .with_context(|| format!("could not write {}", target.display()))?;
        }
        Staging::new(folder)?
    };
    let made = staging.dir.join(name);
    let (width, height) = o.output_size(job.view);
    progress.total.store(job.shots.len(), Ordering::Relaxed);
    let mut out = sink(o, &made, width, height)?;
    let mut drawer = Drawer::new(job);
    for i in 0..job.shots.len() {
        if progress.cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let pic = drawer.draw(i, width, height, o.supersample as usize);
        out.push(&pic)?;
        progress.done.store(i + 1, Ordering::Relaxed);
    }
    out.finish()?;
    let moved = if o.format == Format::Png && target.is_dir() {
        move_frames(&made, &target, &staging.dir.join("replaced"))
    } else {
        std::fs::rename(&made, &target)
    };
    if let Err(e) = moved {
        staging.keep = true;
        return Err(e).with_context(|| {
            format!(
                "the film could not be put at {}; it is in {}",
                target.display(),
                staging.dir.display()
            )
        });
    }
    Ok(path)
}

/// The size the film is drawn at to be shown `across` pixels wide at most.
pub fn preview_size(job: &Job, across: usize) -> (usize, usize) {
    let (w, h) = job.options.output_size(job.view);
    let k = (across as f32 / w.max(1) as f32).min(1.0);
    (
        ((w as f32 * k) as usize).max(2),
        ((h as f32 * k) as usize).max(2),
    )
}

/// The film itself, every frame in order and drawn as it will be made, but
/// no more than `across` pixels wide, for seeing it before it is made. Each
/// goes to `each` as it is drawn, until `each` says stop or `cancel` is set;
/// over and over when `again`.
pub fn play(
    job: &Job,
    across: usize,
    again: bool,
    cancel: &AtomicBool,
    mut each: impl FnMut(usize, Picture) -> bool,
) {
    let (pw, ph) = preview_size(job, across);
    let mut drawer = Drawer::new(job);
    loop {
        for i in 0..job.shots.len() {
            if cancel.load(Ordering::Relaxed) || !each(i, drawer.draw(i, pw, ph, 1)) {
                return;
            }
        }
        if !again || job.shots.is_empty() {
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// The console's way of saying it
// ---------------------------------------------------------------------------

/// Options from `key=value` words, over `base`. The format comes from the
/// file's extension. Quoted values may have spaces in them.
pub fn parse_args(base: Options, path: &Path, words: &[String]) -> Result<Options> {
    let mut o = base;
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_string())
        .unwrap_or_default();
    o.format = Format::from_extension(&ext).ok_or_else(|| {
        anyhow!("a film is .mp4, .gif, .webm, .mov, or a folder of PNGs, not .{ext}")
    })?;
    let on = |v: &str| -> Result<bool> {
        match v {
            "on" | "yes" | "true" | "1" | "" => Ok(true),
            "off" | "no" | "false" | "0" => Ok(false),
            _ => bail!("\"{v}\" is neither on nor off"),
        }
    };
    let num = |k: &str, v: &str| -> Result<f32> {
        v.parse::<f32>()
            .map_err(|_| anyhow!("{k} takes a number, not \"{v}\""))
    };
    for word in words {
        let (k, v) = word.split_once('=').unwrap_or((word.as_str(), ""));
        let v = v.trim_matches('"');
        match k.to_ascii_lowercase().as_str() {
            "frames" => {
                // first:last:every, any part left out.
                let parts: Vec<&str> = v.split(':').collect();
                let at = |i: usize| {
                    parts
                        .get(i)
                        .filter(|s| !s.is_empty())
                        .map(|s| s.parse::<usize>())
                };
                o.trajectory = true;
                if let Some(x) = at(0) {
                    o.first = x.context("frames is first:last:every")?;
                }
                if let Some(x) = at(1) {
                    o.last = x.context("frames is first:last:every")?;
                }
                if let Some(x) = at(2) {
                    o.every = x.context("frames is first:last:every")?;
                }
            }
            "trajectory" => o.trajectory = on(v)?,
            "turn" | "rock" => {
                o.motion = if k == "turn" {
                    Motion::Turn
                } else {
                    Motion::Rock
                };
                if !v.is_empty() {
                    o.degrees = num(k, v)?;
                }
            }
            "still" => o.motion = Motion::Still,
            "recorded" => o.motion = Motion::Recorded,
            "scene" => {
                o.motion = Motion::Scene;
                o.scene = (!v.is_empty()).then(|| PathBuf::from(v));
            }
            "axis" => {
                o.axis = named(&AXES, v)
                    .or(match v {
                        "vertical" => Some(Axis::Vertical),
                        "horizontal" => Some(Axis::Horizontal),
                        "view" | "roll" => Some(Axis::View),
                        _ => None,
                    })
                    .ok_or_else(|| anyhow!("axis is x, y or z"))?
            }
            "loop" | "seamless" => o.seamless = on(v)?,
            "fps" => o.fps = num(k, v)? as u32,
            "seconds" | "length" => o.seconds = num(k, v)?,
            "smooth" => o.smooth = num(k, v)? as u32,
            "pingpong" => o.pingpong = on(v)?,
            "size" => {
                if let Some(s) = named(&SIZES, v) {
                    o.size = s;
                } else if let Some((w, h)) = v.split_once(['x', '×']) {
                    o.size = Size::Custom;
                    o.width = num(k, w)? as u32;
                    o.height = num(k, h)? as u32;
                } else {
                    bail!("size is window, 720p, 1080p, 4k, square, or WIDTHxHEIGHT");
                }
            }
            "aa" | "supersample" => o.supersample = num(k, v)? as u32,
            "trace" | "traced" | "raytrace" => o.traced = on(v)?,
            "quality" => o.quality = num(k, v)? as u32,
            "bg" | "background" => {
                o.background =
                    match v {
                        "theme" | "page" => Background::Theme,
                        "transparent" | "none" => Background::Transparent,
                        other => Background::Color(crate::settings::parse_hex(other).ok_or_else(
                            || anyhow!("bg is theme, transparent or a #rrggbb colour"),
                        )?),
                    }
            }
            "counter" => o.counter = on(v)?,
            "time" => o.time = on(v)?,
            "dt" => {
                o.time = true;
                let (n, unit) = match v.find(|c: char| c.is_ascii_alphabetic() || c == 'τ') {
                    Some(i) => (&v[..i], &v[i..]),
                    None => (v, ""),
                };
                o.dt = num(k, n)?;
                if !unit.is_empty() {
                    o.unit = named(&UNITS, unit)
                        .or((unit == "τ").then_some(TimeUnit::Tau))
                        .ok_or_else(|| anyhow!("dt's unit is fs, ps or tau"))?;
                }
            }
            "scalebar" | "scale" => o.scale_bar = on(v)?,
            "legend" => {
                o.legend = true;
                if let Some(c) = named(&CORNERS, v) {
                    o.corner = c;
                } else {
                    o.legend = on(v).map_err(|_| {
                        anyhow!(
                            "legend is on, off, top-left, top-right, bottom-left or bottom-right"
                        )
                    })?;
                }
            }
            "caption" | "title" => o.caption = v.to_string(),
            "caption-at" => {
                o.caption_place = named(&PLACES, v).ok_or_else(|| {
                    anyhow!(
                    "caption-at is top-left, top, top-right, bottom-left, bottom or bottom-right"
                )
                })?
            }
            "caption-size" | "legend-size" => {
                let size = named(&TEXT_SIZES, v)
                    .ok_or_else(|| anyhow!("{k} is small, medium, large or larger"))?;
                if k.starts_with("caption") {
                    o.caption_size = size;
                } else {
                    o.legend_size = size;
                }
            }
            "legend-title" => {
                o.legend = true;
                o.legend_title = v.to_string();
            }
            "legend-box" => o.legend_box = on(v)?,
            "ink" | "text-color" | "text-colour" => {
                o.ink = match v {
                    "auto" | "" => None,
                    other => Some(
                        crate::settings::parse_hex(other)
                            .ok_or_else(|| anyhow!("{k} is auto or a #rrggbb colour"))?,
                    ),
                }
            }
            _ => bail!("{k} is not something a film takes"),
        }
    }
    Ok(o.clamped())
}

/// Split a line into words, keeping what is in quotes together.
pub fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protein::Snapshot;

    fn camera() -> Camera {
        Camera {
            orientation: Camera::home(),
            zoom: 1.0,
            pan: [0.0; 2],
            center: [0.0; 3],
            radius: 10.0,
            perspective: false,
            slab: None,
            near: 0.0,
            haze: None,
        }
    }

    #[test]
    fn a_trajectory_is_one_shot_a_frame() {
        let o = Options {
            first: 3,
            last: 9,
            every: 2,
            ..Options::default()
        };
        let shots = plan(&o, &camera(), 0, 20, None);
        let frames: Vec<usize> = shots.iter().map(|s| s.from).collect();
        assert_eq!(frames, vec![2, 4, 6, 8]);
    }

    #[test]
    fn smoothing_blends_between_the_frames_used() {
        let o = Options {
            every: 2,
            last: 5,
            smooth: 1,
            ..Options::default()
        };
        let shots = plan(&o, &camera(), 0, 10, None);
        // Frames 0, 2, 4 with one blend between each pair.
        assert_eq!(shots.len(), 5);
        assert_eq!((shots[1].from, shots[1].to), (0, 2));
        assert!((shots[1].t - 0.5).abs() < 1e-4);
        assert_eq!(shots[4].nearest(), 4);
    }

    #[test]
    fn ping_pong_comes_back_without_doubling_the_ends() {
        let o = Options {
            last: 4,
            pingpong: true,
            ..Options::default()
        };
        let frames: Vec<usize> = plan(&o, &camera(), 0, 4, None)
            .iter()
            .map(|s| s.nearest())
            .collect();
        assert_eq!(frames, vec![0, 1, 2, 3, 2, 1]);
    }

    #[test]
    fn a_seamless_turn_stops_short_of_where_it_began() {
        let o = Options {
            trajectory: false,
            motion: Motion::Turn,
            seconds: 1.0,
            fps: 4,
            ..Options::default()
        };
        let base = camera();
        let shots = plan(&o, &base, 0, 1, None);
        assert_eq!(shots.len(), 4);
        // The next shot after the last would be the first again.
        let next = turned(&base, Axis::Vertical, std::f32::consts::TAU);
        for r in 0..3 {
            for k in 0..3 {
                assert!((next.orientation[r][k] - base.orientation[r][k]).abs() < 1e-4);
            }
        }
        assert!((shots[1].camera.orientation[0][0] - base.orientation[0][0]).abs() > 1e-3);
    }

    #[test]
    fn a_recording_plays_back_at_the_films_rate() {
        let mut far = camera();
        far.zoom = 3.0;
        let rec = [
            Sample {
                t: 0.0,
                camera: camera(),
                frame: 0,
            },
            Sample {
                t: 1.0,
                camera: far,
                frame: 4,
            },
        ];
        let o = Options {
            motion: Motion::Recorded,
            fps: 10,
            smooth: 1,
            ..Options::default()
        };
        let shots = plan(&o, &camera(), 0, 5, Some(&rec));
        assert_eq!(shots.len(), 11);
        assert!((shots[5].camera.zoom - 2.0).abs() < 1e-3);
        assert_eq!((shots[5].from, shots[5].to), (0, 4));
    }

    #[test]
    fn blending_takes_the_short_way_across_the_cell() {
        let cell = Cell::from_bounds([0.0; 3], [10.0; 3]);
        let frames = vec![
            Snapshot {
                step: Some(0),
                pos: vec![[9.5, 5.0, 5.0]],
                cell: Some(cell),
            },
            Snapshot {
                step: Some(100),
                pos: vec![[0.5, 5.0, 5.0]],
                cell: Some(cell),
            },
        ];
        let mut s = Structure::beads("box", 1, frames);
        s.set_frame(0);
        pose(
            &mut s,
            &Shot {
                camera: camera(),
                from: 0,
                to: 1,
                t: 0.5,
                at: None,
            },
        );
        // Through the wall at 10, not back across the box through 5.
        assert!(
            (s.atoms[0].pos[0] - 10.0).abs() < 1e-4,
            "{:?}",
            s.atoms[0].pos
        );
    }

    #[test]
    fn shrinking_averages_by_coverage() {
        // One opaque red pixel and three empty ones.
        let big = [[255, 0, 0, 255], [0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0]].concat();
        let small = shrink(&big, 2, 2, 2);
        assert_eq!(&small[..3], &[255, 0, 0]);
        assert_eq!(small[3], 64);
    }

    #[test]
    fn scale_bars_are_round_lengths() {
        assert_eq!(nice_length(37.0).1, "2 nm");
        assert_eq!(nice_length(6.0).1, "5 Å");
        assert_eq!(nice_length(0.3).1, "0.2 Å");
    }

    #[test]
    fn times_read_in_the_largest_unit() {
        assert_eq!(time_label(2_500_000.0, TimeUnit::Fs), "t = 2.50 ns");
        assert_eq!(time_label(1.5, TimeUnit::Ps), "t = 1.50 ps");
        assert_eq!(time_label(12.5, TimeUnit::Tau), "t = 12.5 τ");
    }

    #[test]
    fn the_console_says_it_in_words() {
        let w = words(
            r#"frames=1:500:2 fps=24 turn=360 bg=transparent size=1280x720 caption="Melting LJ crystal" dt=0.005tau legend=bottom-left"#,
        );
        let o = parse_args(Options::default(), Path::new("out.webm"), &w).unwrap();
        assert_eq!((o.first, o.last, o.every), (1, 500, 2));
        assert_eq!(o.fps, 24);
        assert_eq!(o.motion, Motion::Turn);
        assert_eq!(o.background, Background::Transparent);
        assert_eq!((o.size, o.width, o.height), (Size::Custom, 1280, 720));
        assert_eq!(o.caption, "Melting LJ crystal");
        assert_eq!(o.unit, TimeUnit::Tau);
        assert_eq!(o.format, Format::WebM);
        assert!(o.legend);
        assert_eq!(o.corner, Corner::BottomLeft);
        assert!(parse_args(Options::default(), Path::new("out.avi"), &[]).is_err());
    }

    #[test]
    fn options_survive_a_round_trip() {
        let o = Options {
            motion: Motion::Rock,
            degrees: 30.0,
            background: Background::Color([1.0, 0.0, 0.0]),
            caption: "hi".into(),
            format: Format::Gif,
            ..Options::default()
        };
        let back = Options::from_json(&serde_json::from_str(&o.to_json()).unwrap());
        assert_eq!(back, o);
        let dressed = Options {
            caption: "hi".into(),
            caption_place: Place::Bottom,
            caption_size: TextSize::Larger,
            legend: true,
            legend_title: "Potential (kT/e)".into(),
            legend_size: TextSize::Small,
            legend_box: true,
            ink: Some([1.0, 0.0, 0.0]),
            ..Options::default()
        };
        let back = Options::from_json(&serde_json::from_str(&dressed.to_json()).unwrap());
        assert_eq!(back, dressed);
    }

    #[test]
    fn the_console_dresses_the_caption_and_legend() {
        let said = words(
            r#"caption="Melt" caption-at=bottom caption-size=large legend-title="Kinds" legend-size=small legend-box ink=#ff0000"#,
        );
        let o = parse_args(Options::default(), Path::new("a.gif"), &said).unwrap();
        assert_eq!(o.caption_place, Place::Bottom);
        assert_eq!(o.caption_size, TextSize::Large);
        assert!(o.legend && o.legend_box);
        assert_eq!(o.legend_title, "Kinds");
        assert_eq!(o.legend_size, TextSize::Small);
        assert_eq!(o.ink, Some([1.0, 0.0, 0.0]));
        let o = parse_args(o, Path::new("a.gif"), &words("ink=auto")).unwrap();
        assert_eq!(o.ink, None);
        assert!(parse_args(
            Options::default(),
            Path::new("a.gif"),
            &words("caption-at=middle")
        )
        .is_err());
    }

    /// The overlays alone, on nothing, 400 by 300.
    fn overlays_only(options: Options, legend: Option<Legend>) -> Picture {
        let melt = crate::samples::SAMPLES
            .iter()
            .find(|s| s.file.ends_with("lammpstrj.gz"))
            .unwrap();
        let s = crate::formats::load_bytes(melt.file, melt.bytes.to_vec()).unwrap();
        let options = Options {
            background: Background::Transparent,
            format: Format::Png,
            ..options
        };
        let shots = plan(&options, &Camera::frame(&s), 0, s.frame_count(), None);
        let job = Job {
            structure: s,
            build: Arc::new(|_: &Structure| Scene::default()),
            style: Style::Flat,
            page: [0.97, 0.97, 0.96],
            view: (400, 300),
            shots,
            options,
            legend,
            labels: Vec::new(),
            scene: None,
        };
        Drawer::new(&job).draw(0, 400, 300, 1)
    }

    /// The rows of `pic` with anything drawn in columns `x0..x1`.
    fn inked_rows(pic: &Picture, x0: usize, x1: usize) -> Vec<usize> {
        (0..pic.height)
            .filter(|y| (x0..x1).any(|x| pic.rgba[(y * pic.width + x) * 4 + 3] > 0))
            .collect()
    }

    fn inked_columns(pic: &Picture) -> Vec<usize> {
        (0..pic.width)
            .filter(|x| (0..pic.height).any(|y| pic.rgba[(y * pic.width + x) * 4 + 3] > 0))
            .collect()
    }

    #[test]
    fn a_caption_goes_where_it_is_placed() {
        for (place, _) in PLACES {
            let pic = overlays_only(
                Options {
                    caption: "Melting".into(),
                    caption_place: place,
                    ..Options::default()
                },
                None,
            );
            let (rows, cols) = (inked_rows(&pic, 0, 400), inked_columns(&pic));
            assert!(!rows.is_empty(), "{place:?}: nothing drawn");
            let (top, bottom) = (rows[0], *rows.last().unwrap());
            let (left, right) = (cols[0], *cols.last().unwrap());
            assert_eq!(place.bottom(), top > 150, "{place:?}: rows {top}..{bottom}");
            match place {
                Place::TopLeft | Place::BottomLeft => assert!(right < 200, "{place:?}"),
                Place::TopRight | Place::BottomRight => assert!(left > 200, "{place:?}"),
                Place::Top | Place::Bottom => {
                    let (l, r) = (left as i64, 399 - right as i64);
                    assert!((l - r).abs() <= 3, "{place:?} off centre: {l} against {r}");
                }
            }
        }
    }

    #[test]
    fn a_caption_at_the_bottom_stays_clear_of_the_counter() {
        let counter = overlays_only(
            Options {
                counter: true,
                ..Options::default()
            },
            None,
        );
        let both = overlays_only(
            Options {
                counter: true,
                caption: "Melting".into(),
                caption_place: Place::Bottom,
                ..Options::default()
            },
            None,
        );
        let line = inked_rows(&counter, 0, 400);
        let caption: Vec<usize> = inked_rows(&both, 0, 400)
            .into_iter()
            .filter(|y| !line.contains(y))
            .collect();
        assert!(!caption.is_empty());
        assert!(
            *caption.last().unwrap() < line[0],
            "the caption ({caption:?}) runs into the counter (from row {})",
            line[0]
        );
    }

    #[test]
    fn writing_takes_the_colour_asked_for() {
        let pic = overlays_only(
            Options {
                caption: "Melting".into(),
                ink: Some([1.0, 0.0, 0.0]),
                ..Options::default()
            },
            None,
        );
        let solid: Vec<&[u8]> = pic.rgba.chunks_exact(4).filter(|p| p[3] == 255).collect();
        assert!(!solid.is_empty());
        assert!(solid.iter().all(|p| p[0] == 255 && p[1] == 0 && p[2] == 0));
    }

    #[test]
    fn a_legend_takes_its_own_title_size_and_backdrop() {
        let legend = Legend::Swatches {
            title: "Atoms".into(),
            items: vec![([0.1, 0.4, 0.9], "Type 1".into())],
            more: 0,
        };
        let draw = |o: Options| overlays_only(Options { legend: true, ..o }, Some(legend.clone()));
        let width = |p: &Picture| {
            let c = inked_columns(p);
            c.last().unwrap() - c[0]
        };
        let plain = draw(Options::default());
        let renamed = draw(Options {
            legend_title: "Particle kinds".into(),
            ..Options::default()
        });
        assert!(
            width(&renamed) > width(&plain),
            "the longer title is no wider"
        );
        let large = draw(Options {
            legend_size: TextSize::Larger,
            ..Options::default()
        });
        assert!(width(&large) > width(&plain));
        let boxed = draw(Options {
            legend_box: true,
            ..Options::default()
        });
        let covered = |p: &Picture| p.rgba.chunks_exact(4).filter(|p| p[3] > 0).count();
        assert!(
            covered(&boxed) > covered(&plain) * 3,
            "no backdrop behind the legend"
        );
        // Still in its corner.
        assert!(inked_columns(&boxed)[0] > 200 && inked_rows(&boxed, 0, 400)[0] > 150);
    }

    #[test]
    fn an_mp4_is_written_through_ffmpeg() {
        let Some(exe) = ffmpeg() else { return };
        let dir = std::env::temp_dir().join(format!("profold-movie-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.mp4");
        let o = Options {
            fps: 10,
            ..Options::default()
        };
        let mut sink = Ffmpeg::new(&o, &path, 64, 48).unwrap();
        for i in 0..12u8 {
            let rgba: Vec<u8> = (0..64 * 48)
                .flat_map(|p| [i * 20, (p % 64) as u8 * 4, 128, 255])
                .collect();
            sink.push(&Picture {
                width: 64,
                height: 48,
                rgba,
            })
            .unwrap();
        }
        Box::new(sink).finish().unwrap();
        // Decoded back, it has every frame.
        let out = std::process::Command::new(exe)
            .args(["-hide_banner", "-i"])
            .arg(&path)
            .args(["-f", "null", "-"])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        assert!(log.contains("h264"), "{log}");
        assert!(
            log.contains("frame=   12") || log.contains("frame=12"),
            "{log}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A four-shot film, exported to `path` in `format`; with `cancel`,
    /// stopped once its first frame is written.
    fn film(path: &Path, format: Format, cancel: bool) -> Result<PathBuf> {
        let melt = crate::samples::SAMPLES
            .iter()
            .find(|s| s.file.ends_with("lammpstrj.gz"))
            .unwrap();
        let s = crate::formats::load_bytes(melt.file, melt.bytes.to_vec()).unwrap();
        let options = Options {
            size: Size::Custom,
            width: 32,
            height: 32,
            supersample: 1,
            format,
            last: 4,
            ..Options::default()
        };
        let shots = plan(&options, &Camera::frame(&s), 0, s.frame_count(), None);
        assert_eq!(shots.len(), 4);
        let progress = Arc::new(Progress::default());
        let (seen, started) = (progress.clone(), AtomicBool::new(false));
        let job = Job {
            structure: s,
            build: Arc::new(move |_| {
                // Set while the second frame is drawn, the first written.
                if cancel && started.swap(true, Ordering::Relaxed) {
                    seen.cancel.store(true, Ordering::Relaxed);
                }
                Scene::default()
            }),
            style: Style::Soft,
            page: [1.0; 3],
            view: (32, 32),
            shots,
            options,
            legend: None,
            labels: Vec::new(),
            scene: None,
        };
        let result = export(&job, path, &progress);
        if cancel {
            assert_eq!(progress.done.load(Ordering::Relaxed), 2);
        }
        result
    }

    /// An empty folder for a test, and every name in one, hidden ones too.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("profold-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    const FRAMES: [&str; 4] = [
        "melt-frames_00001.png",
        "melt-frames_00002.png",
        "melt-frames_00003.png",
        "melt-frames_00004.png",
    ];

    #[test]
    fn cancelling_frames_leaves_what_was_in_the_folder() {
        let dir = scratch("cancel-into");
        let folder = dir.join("melt-frames");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("notes.txt"), "mine").unwrap();
        // An earlier film's frame, of a name this one would use.
        std::fs::write(folder.join(FRAMES[0]), "earlier").unwrap();
        let e = film(&folder, Format::Png, true).unwrap_err();
        // The dialog looks for this word.
        assert_eq!(e.to_string(), "cancelled");
        assert_eq!(names(&dir), ["melt-frames"]);
        assert_eq!(names(&folder), [FRAMES[0], "notes.txt"]);
        assert_eq!(std::fs::read(folder.join("notes.txt")).unwrap(), b"mine");
        assert_eq!(std::fs::read(folder.join(FRAMES[0])).unwrap(), b"earlier");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancelling_into_a_new_folder_leaves_nothing() {
        let dir = scratch("cancel-new");
        assert!(film(&dir.join("melt-frames"), Format::Png, true).is_err());
        assert!(names(&dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancelling_a_single_file_keeps_the_earlier_film() {
        let dir = scratch("cancel-file");
        let mut formats = vec![Format::Gif];
        if ffmpeg().is_some() && h264_encoder().is_some() {
            formats.push(Format::Mp4);
        }
        for format in formats {
            let path = dir.join("melt").with_extension(format.extension());
            assert!(film(&path, format, true).is_err());
            assert!(names(&dir).is_empty());
            std::fs::write(&path, "earlier").unwrap();
            assert!(film(&path, format, true).is_err());
            assert_eq!(names(&dir).len(), 1);
            assert_eq!(std::fs::read(&path).unwrap(), b"earlier");
            // Let run, it takes the earlier one's place.
            assert_eq!(film(&path, format, false).unwrap(), path);
            assert_eq!(names(&dir).len(), 1);
            assert!(std::fs::read(&path).unwrap().len() > 100);
            std::fs::remove_file(&path).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn frames_go_into_a_new_folder_or_over_an_earlier_film() {
        let dir = scratch("frames");
        let folder = dir.join("melt-frames");
        assert_eq!(film(&folder, Format::Png, false).unwrap(), folder);
        assert_eq!(names(&dir), ["melt-frames"]);
        assert_eq!(names(&folder), FRAMES);
        std::fs::write(folder.join("notes.txt"), "mine").unwrap();
        std::fs::write(folder.join(FRAMES[1]), "earlier").unwrap();
        film(&folder, Format::Png, false).unwrap();
        assert_eq!(names(&folder)[..4], FRAMES);
        assert_eq!(names(&folder)[4..], ["notes.txt"]);
        for f in FRAMES {
            assert_eq!(image::open(folder.join(f)).unwrap().width(), 32);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_shorter_film_leaves_none_of_a_longer_ones_frames() {
        let dir = scratch("shorter");
        let folder = dir.join("melt-frames");
        std::fs::create_dir(&folder).unwrap();
        // The earlier film's fifth and last frames, and what is not its.
        let earlier = ["melt-frames_00005.png", "melt-frames_123456.png"];
        let mine = [
            "melt-frames_5.png",
            "melt-frames_00005.txt",
            "other_00005.png",
        ];
        for f in earlier.iter().chain(&mine) {
            std::fs::write(folder.join(f), "earlier").unwrap();
        }
        assert!(film(&folder, Format::Png, true).is_err());
        assert_eq!(names(&folder).len(), 5, "cancelled, it changes nothing");
        film(&folder, Format::Png, false).unwrap();
        let left = names(&folder);
        assert!(
            earlier.iter().all(|f| !left.iter().any(|l| l == f)),
            "{left:?}"
        );
        assert!(FRAMES
            .iter()
            .chain(&mine)
            .all(|f| left.iter().any(|l| l == f)));
        assert_eq!(left.len(), 7);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_with_a_dot_in_it_is_kept_whole() {
        let made = |path: &str, f| film_path(Path::new(path), f).to_string_lossy().into_owned();
        assert_eq!(made("run.v2", Format::Gif), "run.v2.gif");
        assert_eq!(made("run.v2.gif", Format::Gif), "run.v2.gif");
        assert_eq!(made("run.mp4", Format::Gif), "run.gif");
        assert_eq!(made("run", Format::Mp4), "run.mp4");
        assert_eq!(made("run.v2.png", Format::Png), "run.v2");
        assert_eq!(made("run.v2", Format::Png), "run.v2");
        // Nor is a film written over that was not the one named.
        let dir = scratch("dotted");
        std::fs::write(dir.join("run.v2.gif"), "earlier").unwrap();
        assert!(film(&dir.join("run.v2"), Format::Gif, false).is_err());
        assert_eq!(std::fs::read(dir.join("run.v2.gif")).unwrap(), b"earlier");
        film(&dir.join("run.v2.gif"), Format::Gif, false).unwrap();
        assert_eq!(names(&dir), ["run.v2.gif"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_gif_keeps_its_time() {
        for fps in [1, 7, 24, 25, 30, 48, 50] {
            let delays: Vec<u32> = (0..10 * fps).map(|i| gif_delay(i, fps)).collect();
            assert_eq!(
                delays.iter().sum::<u32>(),
                1000,
                "{fps} fps for ten seconds"
            );
            assert!(delays.iter().all(|&d| d >= 2 && d.abs_diff(100 / fps) <= 1));
        }
        assert!((0..100).all(|i| gif_delay(i, 60) == 2));
    }

    #[test]
    fn frames_that_cannot_be_moved_in_lose_nothing() {
        let dir = scratch("stuck");
        let folder = dir.join("melt-frames");
        // The third frame's name is taken by a folder.
        std::fs::create_dir_all(folder.join(FRAMES[2])).unwrap();
        std::fs::write(folder.join(FRAMES[0]), "earlier").unwrap();
        let e = film(&folder, Format::Png, false).unwrap_err();
        assert_eq!(std::fs::read(folder.join(FRAMES[0])).unwrap(), b"earlier");
        assert!(!folder.join(FRAMES[1]).exists());
        // The new film is whole, and the message says where.
        let staged = names(&folder)[0].clone();
        assert!(staged.starts_with(".profold-film-"));
        assert!(e.to_string().contains(&staged), "{e}");
        assert_eq!(names(&folder.join(staged).join("melt-frames")), FRAMES);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_traced_film_frame_is_drawn_at_its_size_and_differs_from_a_plain_one() {
        let melt = crate::samples::SAMPLES
            .iter()
            .find(|s| s.file.ends_with("lammpstrj.gz"))
            .unwrap();
        let s = crate::formats::load_bytes(melt.file, melt.bytes.to_vec()).unwrap();
        let camera = Camera::frame(&s);
        let frame = |traced: bool| {
            let options = Options {
                traced,
                trajectory: false,
                ..Options::default()
            };
            let shots = plan(&options, &camera, 0, s.frame_count(), None);
            let job = Job {
                structure: s.clone(),
                build: Arc::new(|s: &Structure| {
                    render::build_scene(
                        s,
                        render::Repr::Spacefill,
                        render::Coloring::Element,
                        1.0,
                        Style::Studio,
                        render::Palette::Spectrum,
                        true,
                        true,
                        &render::Appearance::default(),
                    )
                }),
                style: Style::Studio,
                page: [0.97, 0.97, 0.96],
                view: (320, 240),
                shots,
                options,
                legend: None,
                labels: Vec::new(),
                scene: None,
            };
            Drawer::new(&job).draw(0, 160, 120, 2)
        };
        let (plain, traced) = (frame(false), frame(true));
        assert_eq!(
            (traced.width, traced.height, traced.rgba.len()),
            (160, 120, 160 * 120 * 4)
        );
        assert_ne!(plain.rgba, traced.rgba);
        let o = parse_args(Options::default(), Path::new("out.mp4"), &words("trace=on")).unwrap();
        assert!(o.traced);
    }

    #[test]
    fn a_label_is_drawn_where_its_atom_is_in_each_frame() {
        let melt = crate::samples::SAMPLES
            .iter()
            .find(|s| s.file.ends_with("lammpstrj.gz"))
            .unwrap();
        let s = crate::formats::load_bytes(melt.file, melt.bytes.to_vec()).unwrap();
        let camera = Camera::frame(&s);
        let frame = |labels: Vec<(u32, String)>| {
            let options = Options {
                trajectory: false,
                ..Options::default()
            };
            let shots = plan(&options, &camera, 0, s.frame_count(), None);
            let job = Job {
                structure: s.clone(),
                build: Arc::new(|s: &Structure| {
                    render::build_scene(
                        s,
                        render::Repr::Spacefill,
                        render::Coloring::Element,
                        1.0,
                        Style::Flat,
                        render::Palette::Spectrum,
                        true,
                        true,
                        &render::Appearance::default(),
                    )
                }),
                style: Style::Flat,
                page: [0.97, 0.97, 0.96],
                view: (320, 240),
                shots,
                options,
                legend: None,
                labels,
                scene: None,
            };
            Drawer::new(&job).draw(0, 320, 240, 1)
        };
        let (plain, labelled) = (frame(Vec::new()), frame(vec![(0, "first atom".into())]));
        let changed = plain
            .rgba
            .chunks_exact(4)
            .zip(labelled.rgba.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        assert!(changed > 100, "{changed} pixels changed");
    }

    /// A film of a script about crambin, small and quick to draw.
    fn filmed(script: &str, options: Options) -> Job {
        let sample = crate::samples::SAMPLES
            .iter()
            .find(|s| s.file == "1crn.pdb.gz")
            .unwrap();
        let s = crate::formats::load_bytes(sample.file, sample.bytes.to_vec()).unwrap();
        let home = Camera::frame(&s);
        let set = crate::script::Set {
            structure: Arc::new(s.clone()),
            home,
            now: home,
        };
        let played =
            crate::script::run(script, &set, Default::default(), &AtomicBool::new(false)).unwrap();
        let build = |color: render::Coloring| -> Build {
            Arc::new(move |s: &Structure| {
                render::build_scene(
                    s,
                    render::Repr::Spacefill,
                    color,
                    1.0,
                    Style::Studio,
                    render::Palette::Spectrum,
                    true,
                    true,
                    &render::Appearance::default(),
                )
            })
        };
        let options = Options {
            motion: Motion::Scene,
            ..options
        };
        let view = (320, 240);
        // Each change of look goes to the next colouring.
        let looks = (0..played.timeline.changes.len())
            .map(|_| Look {
                build: build(render::Coloring::Rainbow),
                style: Style::Studio,
                legend: None,
                labels: Vec::new(),
                measures: Vec::new(),
            })
            .collect();
        Job {
            build: build(render::Coloring::Element),
            style: Style::Studio,
            page: [0.97, 0.97, 0.96],
            view,
            shots: plan_scene(&options, &played.timeline, view, 1),
            structure: s,
            options,
            legend: None,
            labels: Vec::new(),
            scene: Some(Acted {
                timeline: Arc::new(played.timeline),
                measures: Vec::new(),
                looks,
            }),
        }
    }

    /// The frame `at`, with no blur of its own.
    fn sharp(job: &Job, script: &str, at: f64) -> Vec<u8> {
        let plain = filmed(script, job.options.clone());
        let scene = &plain.scene.as_ref().unwrap().timeline;
        let shot = moment(&plain.options, scene, at, plain.view, 1);
        let plain = Job {
            shots: vec![shot],
            ..plain
        };
        Drawer::new(&plain).draw(0, 96, 72, 1).rgba
    }

    #[test]
    fn motion_blur_is_the_plain_average_of_its_exposures() {
        let options = Options {
            fps: 10,
            ..Options::default()
        };
        let script = "orbit(90, 1, ease='linear')\nhold(1)\n";
        let job = filmed(&format!("motion_blur(0.5, 5)\n{script}"), options.clone());
        for background in [Background::Theme, Background::Transparent] {
            let mut job = filmed(&format!("motion_blur(0.5, 5)\n{script}"), options.clone());
            job.options.background = background;
            let got = Drawer::new(&job).draw(3, 96, 72, 1).rgba;
            // Open for half of a tenth of a second from 0.3 s on.
            let each: Vec<Vec<u8>> = (0..5)
                .map(|k| sharp(&job, script, 0.3 + 0.05 * k as f64 / 5.0))
                .collect();
            let mut moved = 0;
            for i in 0..96 * 72 {
                let p: Vec<[f64; 4]> = each
                    .iter()
                    .map(|e| [0, 1, 2, 3].map(|c| e[i * 4 + c] as f64))
                    .collect();
                let a: f64 = p.iter().map(|p| p[3]).sum();
                for c in 0..3 {
                    let sum: f64 = p.iter().map(|p| p[c] * p[3]).sum();
                    let want = if a > 0.0 { sum / a } else { 0.0 };
                    let d = (got[i * 4 + c] as f64 - want).abs();
                    assert!(d <= 0.5 + 1e-9, "pixel {i}: {} for {want}", got[i * 4 + c]);
                }
                assert!((got[i * 4 + 3] as f64 - a / 5.0).abs() <= 0.5 + 1e-9);
                moved += p.iter().any(|q| *q != p[0]) as usize;
            }
            assert!(moved > 500, "only {moved} pixels moved");
        }
        // Where nothing moves it is one picture, and not five.
        assert_eq!(job.exposures(&job.shots[15]).len(), 1);
        assert_eq!(
            Drawer::new(&job).draw(15, 96, 72, 1).rgba,
            sharp(&job, script, 1.5)
        );
    }

    #[test]
    fn a_cut_or_a_change_of_look_is_never_mixed_into_the_frame_before() {
        let options = Options {
            fps: 10,
            ..Options::default()
        };
        // Both fall in the middle of an open shutter.
        for cut in ["reset()\n", "show('color rainbow')\n"] {
            let job = filmed(
                &format!("motion_blur(1, 8)\norbit(90, 0.35, ease='linear')\n{cut}orbit(90, 0.35, ease='linear')\n"),
                options.clone(),
            );
            let all = job.exposures(&job.shots[3]);
            assert_eq!(all.len(), 8);
            assert!(all.iter().all(|s| s.at.unwrap() < 0.35), "{cut}");
            assert!(all.iter().all(|s| job.look_at(s) == 0));
        }
    }

    #[test]
    fn a_scenes_words_are_drawn_while_they_last() {
        let options = Options {
            fps: 10,
            ..Options::default()
        };
        let job = filmed("caption('Crambin', 0.5)\nhold(1)\n", options.clone());
        let mut d = Drawer::new(&job);
        let (with, without) = (d.draw(2, 320, 240, 1), d.draw(8, 320, 240, 1));
        assert_ne!(with.rgba, without.rgba);
        // Along the foot, and nowhere else.
        let top = 320 * 4 * 160;
        assert_eq!(with.rgba[..top], without.rgba[..top]);
    }

    #[test]
    fn what_a_scene_measures_is_drawn_from_atom_to_atom() {
        let options = Options {
            fps: 10,
            ..Options::default()
        };
        let mut job = filmed("hold(1)", options);
        let plain = Drawer::new(&job).draw(0, 320, 240, 1).rgba;
        // The two ends of crambin.
        let atoms = vec![1, job.structure.atoms.len() - 1];
        let m = Measurement {
            kind: crate::measure::Kind::Distance,
            which: 0,
            atoms: atoms.clone(),
        };
        job.scene.as_mut().unwrap().measures = vec![(m, None)];
        let got = Drawer::new(&job).draw(0, 320, 240, 1).rgba;
        let yellow: Vec<(f32, f32)> = (0..320 * 240)
            .filter(|i| {
                got[i * 4..i * 4 + 3] == [255, 210, 63] && got[i * 4..][..3] != plain[i * 4..][..3]
            })
            .map(|i| ((i % 320) as f32 + 0.5, (i / 320) as f32 + 0.5))
            .collect();
        assert!(yellow.len() > 10, "{}", yellow.len());
        let cam = job.shots[0].camera;
        let ends =
            [0, 1].map(|k| on_picture(&cam, 320, 240, job.structure.atoms[atoms[k]].pos).unwrap());
        let long = (ends[1].0 - ends[0].0).hypot(ends[1].1 - ends[0].1);
        for (x, y) in yellow {
            let off = ((x - ends[0].0) * (ends[1].1 - ends[0].1)
                - (y - ends[0].1) * (ends[1].0 - ends[0].0))
                .abs()
                / long;
            assert!(off < 1.5, "{off} off the line");
        }
    }

    #[test]
    fn a_scene_is_as_long_as_its_script_at_any_rate() {
        for (fps, n) in [(24, 49), (30, 61), (7, 15)] {
            let options = Options {
                fps,
                ..Options::default()
            };
            let job = filmed(
                "orbit(90, 1)\nlook([0, 0, 50], [0, 0, 0])\nhold(1)",
                options,
            );
            assert_eq!(job.shots.len(), n);
            assert_eq!(job.shots[0].at, Some(0.0));
            assert_eq!(job.shots[n - 1].at, Some(2.0));
        }
    }

    #[test]
    fn a_legend_sits_in_its_corner() {
        let font = ab_glyph::FontRef::try_from_slice(FONT).unwrap();
        let legend = Legend::Ramp {
            title: "Hydrophobicity".into(),
            colors: vec![[0.2, 0.5, 0.8], [1.0, 1.0, 1.0], [0.9, 0.5, 0.1]],
            low: "hydrophilic".into(),
            high: "hydrophobic".into(),
        };
        let mut pic = Picture {
            width: 400,
            height: 300,
            rgba: vec![0; 400 * 300 * 4],
        };
        let (lw, lh) = legend_size(&font, &legend, 12.0, 300.0);
        draw_legend(
            &mut pic,
            &font,
            &legend,
            400.0 - 10.0 - lw,
            300.0 - 10.0 - lh,
            12.0,
            300.0,
            [0.0; 3],
        );
        let alpha = |x: usize, y: usize| pic.rgba[(y * 400 + x) * 4 + 3];
        let ink_in = |x0: usize, x1: usize, y0: usize, y1: usize| {
            (y0..y1).any(|y| (x0..x1).any(|x| alpha(x, y) > 0))
        };
        assert!(ink_in(200, 400, 150, 300), "nothing in the bottom right");
        assert!(
            !ink_in(0, 200, 0, 300) && !ink_in(200, 400, 0, 150),
            "drawn outside its corner"
        );
    }
}

/// Films of the melting crystal in every format, for looking at:
/// `PROFOLD_FILMS=<dir> cargo test --release film_samples -- --ignored`.
#[cfg(test)]
#[test]
#[ignore]
fn film_samples() {
    let Ok(dir) = std::env::var("PROFOLD_FILMS") else {
        return;
    };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let melt = crate::samples::SAMPLES
        .iter()
        .find(|s| s.file.ends_with("lammpstrj.gz"))
        .unwrap();
    let s = crate::formats::load_bytes(melt.file, melt.bytes.to_vec()).unwrap();
    let camera = Camera::frame(&s);
    for (name, format, background) in [
        ("melt.mp4", Format::Mp4, Background::Theme),
        (
            "melt.gif",
            Format::Gif,
            Background::Color([0.08, 0.09, 0.12]),
        ),
        ("melt.webm", Format::WebM, Background::Transparent),
        ("melt.mov", Format::Mov, Background::Transparent),
        ("melt-frames", Format::Png, Background::Transparent),
    ] {
        let options = Options {
            motion: Motion::Rock,
            degrees: 25.0,
            smooth: 3,
            size: Size::Hd720,
            format,
            background,
            counter: true,
            time: true,
            dt: 0.005,
            unit: TimeUnit::Tau,
            scale_bar: true,
            legend: true,
            corner: Corner::TopRight,
            caption: "Lennard-Jones crystal melting".into(),
            ..Options::default()
        };
        let shots = plan(&options, &camera, 0, s.frame_count(), None);
        let job = Job {
            structure: s.clone(),
            build: Arc::new(|s: &Structure| {
                render::build_scene(
                    s,
                    render::Repr::Spacefill,
                    render::Coloring::Element,
                    1.0,
                    Style::Illustrative,
                    render::Palette::Spectrum,
                    true,
                    true,
                    &render::Appearance::default(),
                )
            }),
            style: Style::Illustrative,
            page: [0.97, 0.97, 0.96],
            view: (1280, 720),
            shots,
            options,
            legend: Some(Legend::Swatches {
                title: "Atoms".into(),
                items: vec![
                    ([0.13, 0.45, 0.85], "Type 1".into()),
                    ([0.90, 0.35, 0.15], "Type 2".into()),
                ],
                more: 0,
            }),
            labels: Vec::new(),
            scene: None,
        };
        let t = std::time::Instant::now();
        let progress = Progress::default();
        let path = export(&job, &dir.join(name), &progress).unwrap();
        eprintln!(
            "{} · {} frames · {:.1}s",
            path.display(),
            job.shots.len(),
            t.elapsed().as_secs_f32()
        );
    }
}
