//! Scenes in the app: a script written or opened beside the viewport, run,
//! and played there with a bar to pause it and go through it by hand.
//!
//! While one is up the camera, the trajectory's frame and how things are
//! shown are the scene's. Taking hold of the view pauses it; stopping it
//! gives back the view and the look there were before. Nothing it shows is
//! kept in the settings or as a step to undo.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;
use crate::movie;
use crate::protein::PropertyColor;
use crate::script::{self, Fault, Limits, Played, Set, Timeline};
use crate::ui::code::{Code, CodeEvent};

/// Everything about how the structure is shown that a scene can change.
#[derive(Clone, PartialEq)]
struct Worn {
    shown: ShownAs,
    labels: Vec<Label>,
    iso: Iso,
    property: Option<PropertyColor>,
}

/// A script that has run, for the structure and from the view it ran from.
pub(super) struct Ready {
    text: String,
    pub(super) timeline: Arc<Timeline>,
    /// How things are shown at the start, then after each change.
    looks: Vec<Worn>,
    camera: Camera,
    frame: usize,
}

type Parts = [(std::ops::Range<usize>, std::ops::Range<usize>); 2];

/// A scene on screen.
struct Up {
    now: f64,
    /// Which of the looks is on.
    worn: usize,
    /// Scenes built, by look, so going back and forth builds none again.
    /// Only for a structure that stands still: a trajectory's would fill
    /// the memory.
    built: HashMap<usize, (Arc<Scene>, Parts)>,
    playing: Option<Task<()>>,
}

/// What to do with a script once it has run.
pub(super) enum After {
    Play,
    /// Show it at a moment, and stay there.
    At(f64),
    Film(PathBuf, movie::Options),
    Preview,
}

/// The scene tools of a tab.
pub(super) struct Scenes {
    /// Whether the script is on screen.
    pub(super) open: bool,
    pub(super) code: Entity<Code>,
    /// The script as it is in `code`.
    pub(super) text: String,
    /// The text as last opened or saved, and where.
    kept: String,
    path: Option<PathBuf>,
    pub(super) fault: Option<Fault>,
    printed: Vec<String>,
    running: Option<(Arc<AtomicBool>, Task<()>)>,
    ready: Option<Ready>,
    up: Option<Up>,
    /// Looks are being worked out: nothing need be built.
    staging: bool,
    scrubber: Rc<Shared<Bounds<Pixels>>>,
    pub(super) scrubbing: bool,
    examples: bool,
}

impl Drop for Scenes {
    fn drop(&mut self) {
        if let Some((cancel, _)) = &self.running {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// The width of the script's card, and the least the viewport keeps.
const CARD: f32 = 420.0;

const START: &str = "# What happens, line by line. ⌘⏎ plays it.\nreset()\norbit(360, seconds=8)\n";

/// Seconds, to a tenth.
fn clock(t: f64) -> String {
    if t < 60.0 {
        format!("{t:.1}")
    } else {
        format!("{}:{:04.1}", (t / 60.0) as u32, t % 60.0)
    }
}

impl Scenes {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Viewer>) -> Self {
        let code = cx.new(Code::new);
        cx.subscribe_in(&code, window, |this, code, event, window, cx| match event {
            CodeEvent::Changed => {
                this.scenes.text = code.read(cx).text().to_string();
                this.scenes.fault = None;
                cx.notify();
            }
            CodeEvent::Run => this.play_script(cx),
            CodeEvent::Cancel => window.focus(&this.focus),
        })
        .detach();
        Scenes {
            open: false,
            code,
            text: String::new(),
            kept: String::new(),
            path: None,
            fault: None,
            printed: Vec::new(),
            running: None,
            ready: None,
            up: None,
            staging: false,
            scrubber: Rc::new(Shared::new(Bounds::default())),
            scrubbing: false,
            examples: false,
        }
    }

    pub(super) fn is_up(&self) -> bool {
        self.up.is_some()
    }

    pub(super) fn staging(&self) -> bool {
        self.staging
    }

    pub(super) fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn is_playing(&self) -> bool {
        self.up.as_ref().is_some_and(|u| u.playing.is_some())
    }

    pub(super) fn has_script(&self) -> bool {
        !self.text.trim().is_empty()
    }

    /// When it is, of how long, while a scene is up.
    pub(super) fn when(&self) -> Option<(f64, f64)> {
        let up = self.up.as_ref()?;
        Some((up.now, self.ready.as_ref()?.timeline.length))
    }

    /// What came of the last script run, in words.
    pub(super) fn said(&self) -> String {
        let mut out = match (&self.ready, self.when()) {
            (Some(r), Some((now, _))) => format!(
                "{}, {} s long, at {} s",
                if self.is_playing() {
                    "the scene is playing"
                } else {
                    "the scene is on"
                },
                clock(r.timeline.length),
                clock(now)
            ),
            (Some(r), None) => format!("the scene is {} s long", clock(r.timeline.length)),
            _ => "no scene has run".into(),
        };
        if !self.printed.is_empty() {
            out.push_str(". It printed:\n");
            out.push_str(&self.printed.join("\n"));
        }
        out
    }
}

impl Viewer {
    fn worn(&self) -> Option<Worn> {
        Some(Worn {
            shown: self.look_now()?,
            labels: self.labels.clone(),
            iso: self.iso,
            property: self.structure.as_ref()?.prop_color,
        })
    }

    /// Show things as they were, without building anything yet.
    fn wear(&mut self, w: &Worn) {
        self.show_as(&w.shown);
        self.labels = w.labels.clone();
        self.iso = w.iso;
        if let Some(s) = self.structure.as_mut() {
            if s.prop_color != w.property {
                Arc::make_mut(s).prop_color = w.property;
            }
        }
    }

    fn put_frame(&mut self, i: usize) -> bool {
        match self.structure.as_mut() {
            Some(s) if s.frame != i && i < s.frame_count() => {
                Arc::make_mut(s).set_frame(i);
                true
            }
            _ => false,
        }
    }

    /// The script written, run and played from its start.
    pub(super) fn play_script(&mut self, cx: &mut Context<Self>) {
        self.run_scene(self.scenes.text.clone(), After::Play, false, cx);
    }

    /// Run a script, away from the window's thread, from the view on screen,
    /// and go on as `after` says. `told` when it was asked for by a command,
    /// whoever gave which hears of a mistake in it.
    pub(super) fn run_scene(
        &mut self,
        text: String,
        after: After,
        told: bool,
        cx: &mut Context<Self>,
    ) {
        self.end_scene(cx);
        self.cancel_script();
        self.scenes.fault = None;
        self.scenes.ready = None;
        self.scenes.printed.clear();
        let Some(structure) = self.structure.clone() else {
            return;
        };
        self.commit_edit(cx);
        let home = {
            let all: Vec<&Structure> = self.visible().into_iter().map(|s| s.as_ref()).collect();
            if all.is_empty() {
                self.camera
            } else {
                Camera::frame_all(&all)
            }
        };
        let set = Set {
            structure,
            home,
            now: self.camera,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let work = {
            let (text, cancel) = (text.clone(), cancel.clone());
            cx.background_executor()
                .spawn(async move { script::run(&text, &set, Limits::default(), &cancel) })
        };
        let task = cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.scenes.running = None;
                let result = result.and_then(|p| this.dress(text.clone(), p, cx));
                match result {
                    Ok(()) => this.go_on(after, told, cx),
                    Err(f) => this.at_fault(text, f, told, cx),
                }
                cx.notify();
            });
        });
        self.scenes.running = Some((cancel, task));
        cx.notify();
    }

    fn cancel_script(&mut self) {
        if let Some((cancel, _)) = self.scenes.running.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn at_fault(&mut self, text: String, f: Fault, told: bool, cx: &mut Context<Self>) {
        if text == self.scenes.text {
            let line = f.line;
            self.scenes
                .code
                .update(cx, |c, cx| c.set_fault(Some(line), cx));
        }
        if told || !self.scenes.open {
            self.error = Some(format!("the script stops at {f}").into());
            self.say("scene", Err(anyhow::anyhow!("{f}")));
        }
        self.scenes.fault = Some(f);
        self.movie_unready(cx);
    }

    /// Work out how things are shown after each of a scene's changes, by
    /// making them, and put everything back.
    fn dress(&mut self, text: String, played: Played, cx: &mut Context<Self>) -> Result<(), Fault> {
        let Played { timeline, printed } = played;
        self.scenes.printed = printed;
        let lost = || Fault::new(1, "the structure was closed");
        let start = self.worn().ok_or_else(lost)?;
        let mut looks = vec![start.clone()];
        self.scenes.staging = true;
        let mut wrong = None;
        'all: for change in &timeline.changes {
            for command in &change.commands {
                if let Err(e) = self.run_command(command, cx) {
                    wrong = Some(Fault::new(change.line, format!("“{command}”: {e:#}")));
                    break 'all;
                }
            }
            looks.extend(self.worn());
        }
        self.wear(&start);
        self.refresh_layers();
        self.scenes.staging = false;
        if let Some(f) = wrong {
            return Err(f);
        }
        self.scenes.ready = Some(Ready {
            text,
            timeline: Arc::new(timeline),
            looks,
            camera: self.camera,
            frame: self.structure.as_ref().map_or(0, |s| s.frame),
        });
        Ok(())
    }

    fn go_on(&mut self, after: After, told: bool, cx: &mut Context<Self>) {
        match after {
            After::Play => {
                self.raise();
                self.scene_to(0.0, true, cx);
                self.play_scene(cx);
            }
            After::At(t) => {
                self.raise();
                self.scene_to(t, true, cx);
            }
            After::Film(path, o) => {
                self.export_movie(path, o, cx);
            }
            After::Preview => self.film_again(cx),
        }
        if told {
            let said = self.scenes.said();
            self.say("scene", Ok(said));
        }
    }

    /// Put the scene that is ready on screen.
    fn raise(&mut self) {
        self.stop_playing();
        self.halt();
        self.turning = None;
        self.turn_task = None;
        self.hover = None;
        self.open = None;
        self.scenes.up = Some(Up {
            now: 0.0,
            worn: 0,
            built: HashMap::new(),
            playing: None,
        });
    }

    /// Go to a moment of the scene. Only what changes is done again: with
    /// the same look and frame, that is the camera alone. `anew` puts the
    /// look on again, in case it was changed by hand.
    fn scene_to(&mut self, t: f64, anew: bool, cx: &mut Context<Self>) {
        let (Some(ready), Some(up)) = (&self.scenes.ready, &self.scenes.up) else {
            return;
        };
        let t = t.clamp(0.0, ready.timeline.length);
        let size = self.cache.borrow().size;
        let m = ready.timeline.at(t, size, self.frame_count());
        let look = m.look.min(ready.looks.len() - 1);
        let anew = anew || up.worn != look;
        let wear = anew.then(|| ready.looks[look].clone());
        self.camera = m.camera;
        let still = self.frame_count() < 2;
        if let Some(w) = &wear {
            self.wear(w);
        }
        if self.put_frame(m.frame) || wear.is_some() {
            let up = self.scenes.up.as_mut().expect("it is up");
            up.worn = look;
            match up.built.get(&look).filter(|_| still) {
                Some((scene, parts)) => {
                    self.base = scene.clone();
                    self.parts = parts.clone();
                    self.refresh_layers();
                    self.compose(cx);
                }
                None => {
                    self.rebuild(cx);
                    if still {
                        let made = (self.base.clone(), self.parts.clone());
                        let up = self.scenes.up.as_mut().expect("it is up");
                        if up.built.len() >= 64 {
                            up.built.clear();
                        }
                        up.built.insert(look, made);
                    }
                }
            }
        }
        self.scenes.up.as_mut().expect("it is up").now = t;
        cx.notify();
    }

    pub(super) fn play_scene(&mut self, cx: &mut Context<Self>) {
        let Some((now, length)) = self.scenes.when() else {
            return;
        };
        self.stop_playing();
        self.halt();
        let from = if now >= length { 0.0 } else { now };
        self.scene_to(from, true, cx);
        // Counted from here on, so that the time building took is not lost
        // from the scene.
        let begun = Instant::now();
        let task = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(8))
                .await;
            let going = this.update(cx, |this, cx| {
                if !this.scenes.is_playing() {
                    return false;
                }
                let t = from + begun.elapsed().as_secs_f64();
                this.scene_to(t, false, cx);
                if t < length {
                    return true;
                }
                // It ends where the script does, and stays there.
                this.pause_scene();
                cx.notify();
                false
            });
            if !matches!(going, Ok(true)) {
                return;
            }
        });
        if let Some(up) = &mut self.scenes.up {
            up.playing = Some(task);
        }
        cx.notify();
    }

    /// Hold the scene where it is, the view free to be moved.
    pub(super) fn pause_scene(&mut self) {
        if let Some(up) = &mut self.scenes.up {
            up.playing = None;
        }
    }

    /// Take the scene off, and give back the view and the look from before.
    /// A look changed by hand meanwhile is kept.
    pub(super) fn end_scene(&mut self, cx: &mut Context<Self>) {
        self.scenes.scrubbing = false;
        let (Some(up), Some(ready)) = (self.scenes.up.take(), &self.scenes.ready) else {
            return;
        };
        let (camera, frame) = (ready.camera, ready.frame);
        let was = ready.looks[0].clone();
        let own = self.worn().as_ref() != ready.looks.get(up.worn);
        self.camera = camera;
        self.put_frame(frame);
        if !own {
            self.wear(&was);
        }
        self.rebuild(cx);
    }

    /// The structure is about to go: the scene with it, and what was worked
    /// out for it.
    pub(super) fn leave_scene(&mut self, cx: &mut Context<Self>) {
        self.end_scene(cx);
        self.cancel_script();
        self.scenes.ready = None;
    }

    // -- films ----------------------------------------------------------------

    /// The script a film with these options is of.
    pub(super) fn scene_text(&self, o: &movie::Options) -> anyhow::Result<String> {
        match &o.scene {
            Some(path) => read_script(path),
            None if self.scenes.has_script() => Ok(self.scenes.text.clone()),
            None => anyhow::bail!(
                "there is no scene; write one, or give a file, as in scene=tour.scene"
            ),
        }
    }

    /// Whether what is ready is that script, run from what is on screen.
    pub(super) fn scene_ready(&self, text: &str) -> bool {
        self.scenes.ready.as_ref().is_some_and(|r| {
            r.text == text
                && (self.scenes.is_up()
                    || (r.camera == self.camera
                        && self.structure.as_ref().map(|s| s.frame) == Some(r.frame)
                        && self.worn().as_ref() == r.looks.first()))
        })
    }

    pub(super) fn ready_timeline(&self) -> Option<Arc<Timeline>> {
        self.scenes.ready.as_ref().map(|r| r.timeline.clone())
    }

    /// The scene that is ready, as a film draws it: the look it starts in
    /// and those after.
    pub(super) fn scene_looks(&mut self) -> Option<(movie::Look, movie::Acted)> {
        let ready = self.scenes.ready.as_ref()?;
        let (timeline, looks) = (ready.timeline.clone(), ready.looks.clone());
        let now = self.worn()?;
        let mut made: Vec<movie::Look> = looks
            .iter()
            .map(|w| {
                self.wear(w);
                // Made now if it is not the one last drawn.
                self.iso_scene();
                self.film_look()
            })
            .collect();
        self.wear(&now);
        self.iso_scene();
        let mut first = made.remove(0);
        let measures = std::mem::take(&mut first.measures);
        Some((
            first,
            movie::Acted {
                timeline,
                measures,
                looks: made,
            },
        ))
    }

    // -- the console ------------------------------------------------------------

    /// `scene [<file>|play|pause|stop|show|at <seconds>]`.
    pub(super) fn scene_command(
        &mut self,
        rest: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<String> {
        let (word, more) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let need = |this: &Self| -> anyhow::Result<()> {
            if this.structure.is_none() {
                anyhow::bail!("nothing is open");
            }
            if !this.scenes.has_script() {
                anyhow::bail!("there is no scene; scene <file> opens one");
            }
            Ok(())
        };
        Ok(match word.to_ascii_lowercase().as_str() {
            "" | "show" | "edit" => {
                self.open_script(cx);
                "the script is open".into()
            }
            "play" => {
                need(self)?;
                if self.scenes.is_up() && self.scene_ready(&self.scenes.text) {
                    self.play_scene(cx);
                    self.scenes.said()
                } else {
                    self.run_scene(self.scenes.text.clone(), After::Play, true, cx);
                    "running the script".into()
                }
            }
            "at" => {
                need(self)?;
                let t: f64 = more
                    .trim()
                    .trim_end_matches('s')
                    .trim()
                    .parse()
                    .ok()
                    .filter(|t: &f64| t.is_finite() && *t >= 0.0)
                    .ok_or_else(|| {
                        anyhow::anyhow!("scene at takes a time in seconds, as in scene at 3.5")
                    })?;
                if self.scenes.is_up() && self.scene_ready(&self.scenes.text) {
                    self.pause_scene();
                    self.scene_to(t, true, cx);
                    self.scenes.said()
                } else {
                    self.run_scene(self.scenes.text.clone(), After::At(t), true, cx);
                    "running the script".into()
                }
            }
            "pause" => {
                self.pause_scene();
                cx.notify();
                "paused".into()
            }
            "stop" | "end" | "off" => {
                self.cancel_script();
                self.end_scene(cx);
                cx.notify();
                "the scene is off, the view as it was".into()
            }
            _ => {
                let path = PathBuf::from(rest.trim_matches('"'));
                let text = read_script(&path)?;
                if self.structure.is_none() {
                    anyhow::bail!("nothing is open");
                }
                self.take_script(&text, Some(path), cx);
                self.run_scene(text, After::Play, true, cx);
                format!("running {rest}")
            }
        })
    }

    /// Have `text` as the script, from the file it came from if any.
    pub(super) fn take_script(
        &mut self,
        text: &str,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.scenes.code.update(cx, |c, cx| c.set_text(text, cx));
        let text = self.scenes.code.read(cx).text().to_string();
        self.scenes.kept = text.clone();
        self.scenes.text = text;
        self.scenes.path = path;
        self.scenes.fault = None;
        cx.notify();
    }

    // -- the script -------------------------------------------------------------

    pub(super) fn open_script(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        self.scenes.open = true;
        if !self.scenes.has_script() {
            self.take_script(&START.replace("⌘⏎", &theme::keys("⌘Return")), None, cx);
        }
        cx.notify();
    }

    fn prompt_script(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        self.prompt = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match read_script(&path) {
                    Ok(text) => {
                        this.end_scene(cx);
                        this.take_script(&text, Some(path), cx)
                    }
                    Err(e) => this.error = Some(format!("{e:#}").into()),
                }
                cx.notify();
            });
        }));
    }

    fn save_script(&mut self, cx: &mut Context<Self>) {
        let place = self.scenes.path.clone();
        let directory = place
            .as_deref()
            .and_then(Path::parent)
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .or_else(|| dirs::home_dir().map(|h| h.join("Desktop")))
            .unwrap_or_else(|| PathBuf::from("."));
        let name = place
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| {
                let stem = self.structure.as_ref().map(|s| s.id.to_lowercase());
                format!(
                    "{}.{}",
                    stem.unwrap_or_else(|| "scene".into()),
                    script::EXTENSION
                )
            });
        let chosen = cx.prompt_for_new_path(&directory, Some(&name));
        self.export = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let text = this.scenes.text.clone();
                match settings::write_whole(&path, text.as_bytes()) {
                    Ok(()) => {
                        this.note(format!("Saved {}", path.display()));
                        this.scenes.kept = text;
                        this.scenes.path = Some(path);
                    }
                    Err(e) => this.error = Some(format!("{e}").into()),
                }
                cx.notify();
            });
        }));
    }

    /// The script, over the right of the viewport, with what to do with it
    /// above and what came of it below.
    pub(super) fn script_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.scenes.open {
            return None;
        }
        let s = &self.scenes;
        let unsaved = s.text != s.kept;
        let name = s
            .path
            .as_deref()
            .and_then(Path::file_name)
            .map_or("Scene script".into(), |n| n.to_string_lossy().to_string());
        let button = |id: &'static str, label: &'static str, on: bool| {
            pill(id, label, on)
                .debug_selector(move || id.into())
                .cursor_pointer()
        };
        let ready = self.structure.is_some();
        let head =
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .px(px(8.))
                .py(px(6.))
                .border_b_1()
                .border_color(theme::border())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(4.))
                        .text_size(px(11.5))
                        .text_color(theme::ink())
                        .truncate()
                        .child(if unsaved { format!("{name} •") } else { name }),
                )
                .child(
                    div()
                        .relative()
                        .child(button("scene-examples", "Examples", s.examples).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.scenes.examples = !this.scenes.examples;
                                cx.notify();
                            }),
                        ))
                        .when(s.examples, |d| d.child(self.examples_menu(cx))),
                )
                .child(
                    button("scene-open", "Open…", false)
                        .on_click(cx.listener(|this, _, _, cx| this.prompt_script(cx))),
                )
                .child(
                    button("scene-save", "Save…", false)
                        .on_click(cx.listener(|this, _, _, cx| this.save_script(cx))),
                )
                .child(button("scene-close", "×", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.scenes.open = false;
                        this.scenes.examples = false;
                        cx.notify();
                    },
                )));
        let fault = s.fault.as_ref().map(|f| {
            let line = f.line;
            div()
                .id("scene-fault")
                .debug_selector(|| "scene-fault".into())
                .px(px(12.))
                .py(px(7.))
                .border_t_1()
                .border_color(theme::border())
                .text_size(px(11.))
                .text_color(theme::danger())
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    let code = this.scenes.code.clone();
                    code.update(cx, |c, cx| c.set_fault(Some(line), cx));
                    window.focus(&code.read(cx).focus_handle(cx));
                }))
                .child(clip(&format!("Line {line}: {}", f.message), 400))
        });
        let printed = (s.fault.is_none() && !s.printed.is_empty()).then(|| {
            let all = &s.printed;
            div()
                .px(px(12.))
                .py(px(7.))
                .border_t_1()
                .border_color(theme::border())
                .font_family(theme::MONO)
                .text_size(px(10.))
                .text_color(theme::muted())
                .children(
                    all[all.len().saturating_sub(5)..]
                        .iter()
                        .map(|l| div().child(clip(l, 160))),
                )
        });
        let foot =
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(6.))
                .border_t_1()
                .border_color(theme::border())
                .child(if s.is_running() {
                    button("scene-run", "Stop", true).on_click(cx.listener(|this, _, _, cx| {
                        this.cancel_script();
                        cx.notify();
                    }))
                } else {
                    button("scene-run", "Play", ready).when(ready, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| this.play_script(cx)))
                    })
                })
                .child(button("scene-film", "Film…", false).when(ready, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| this.film_script(cx)))
                }))
                .child(div().flex_1())
                .child(div().text_size(px(10.)).text_color(theme::faint()).child(
                    if s.is_running() {
                        "working it out…".to_string()
                    } else {
                        format!("{} plays it", theme::keys("⌘Return"))
                    },
                ));
        let width = self.card_width();
        Some(
            div()
                .id("scene-script")
                .debug_selector(|| "scene-script".into())
                .absolute()
                .top(px(48.))
                .right(px(12.))
                .bottom(px(104.))
                .w(px(width))
                .flex()
                .flex_col()
                .rounded(px(8.))
                .bg(theme::surface())
                .border_1()
                .border_color(theme::border())
                .shadow_md()
                .on_mouse_down(MouseButton::Left, swallow)
                .on_mouse_down(MouseButton::Right, swallow)
                .on_mouse_move(cx.listener(Self::over_card))
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .child(head)
                .child(div().flex_1().min_h_0().child(s.code.clone()))
                .children(fault)
                .children(printed)
                .child(foot)
                .into_any_element(),
        )
    }

    fn card_width(&self) -> f32 {
        match f32::from(self.cache.borrow().bounds.size.width) {
            room if room > 0.0 => CARD.min(room - 24.0).max(200.0),
            _ => CARD,
        }
    }

    fn examples_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let list = menu(200.)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.scenes.examples = false;
                cx.notify();
            }))
            .children(
                script::EXAMPLES
                    .iter()
                    .enumerate()
                    .map(|(i, (name, text))| {
                        item(("scene-example", i), name.to_string(), false)
                            .debug_selector(move || format!("scene-example-{i}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.scenes.examples = false;
                                this.end_scene(cx);
                                this.take_script(text, None, cx);
                            }))
                    }),
            );
        gpui::deferred(list).with_priority(2)
    }

    /// The bar along the foot while a scene is up: play and pause, where it
    /// is, and an end to it.
    pub(super) fn scene_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (now, length) = self.scenes.when()?;
        let playing = self.scenes.is_playing();
        let store = self.scenes.scrubber.clone();
        let part = if length > 0.0 { now / length } else { 1.0 } as f32;
        Some(
            div()
                .id("scene-bar")
                .debug_selector(|| "scene-bar".into())
                .absolute()
                .bottom(px(12.))
                .left(px(20.))
                .right(px(20.))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(8.))
                .bg(theme::surface())
                .border_1()
                .border_color(theme::border())
                .shadow_sm()
                .on_mouse_down(MouseButton::Left, swallow)
                .on_mouse_move(cx.listener(Self::over_card))
                .child(
                    pill(
                        "scene-play",
                        if playing { "Pause" } else { "Play" },
                        playing,
                    )
                    .debug_selector(|| "scene-play".into())
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.scenes.is_playing() {
                            this.pause_scene();
                            cx.notify();
                        } else {
                            this.play_scene(cx);
                        }
                    })),
                )
                .child(
                    div()
                        .id("scene-scrubber")
                        .debug_selector(|| "scene-scrubber".into())
                        .relative()
                        .flex_1()
                        .h(px(18.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .child(
                            canvas(move |bounds, _, _| store.set(bounds), |_, _, _, _| {})
                                .absolute()
                                .size_full(),
                        )
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(px(4.))
                                .rounded_full()
                                .bg(theme::sunken())
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(part))
                                        .rounded_full()
                                        .bg(theme::ink()),
                                ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, e: &MouseDownEvent, _, cx| {
                                this.scenes.scrubbing = true;
                                this.pause_scene();
                                this.scrub_scene(e.position.x, true, cx);
                                cx.stop_propagation();
                            }),
                        ),
                )
                .child(
                    div()
                        .font_family(theme::MONO)
                        .text_size(px(10.5))
                        .text_color(theme::muted())
                        .child(format!("{} / {} s", clock(now), clock(length))),
                )
                .child(
                    pill("scene-stop", "Stop", false)
                        .debug_selector(|| "scene-stop".into())
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.end_scene(cx);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    pub(super) fn scrub_scene(&mut self, x: Pixels, anew: bool, cx: &mut Context<Self>) {
        let bounds = self.scenes.scrubber.get();
        let width = f32::from(bounds.size.width);
        let Some((_, length)) = self.scenes.when().filter(|_| width > 0.0) else {
            return;
        };
        let part = (f32::from(x - bounds.origin.x) / width).clamp(0.0, 1.0);
        self.scene_to(part as f64 * length, anew, cx);
    }

    /// What the scene has written over the view.
    pub(super) fn scene_caption(&self) -> Option<gpui::AnyElement> {
        let (now, _) = self.scenes.when()?;
        let text = self.scenes.ready.as_ref()?.timeline.caption(now).trim();
        if text.is_empty() {
            return None;
        }
        let size = self.cache.borrow().bounds.size;
        // Beside the script, not under it, where there is room.
        let card = self.card_width() + 32.0;
        let beside = self.scenes.open && f32::from(size.width) - card > 200.0;
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        let across = if beside { w - card - 20.0 } else { w - 40.0 };
        let em = movie::caption_ems(text, across, w.min(h));
        let page = theme::view();
        let ink = movie::auto_ink(movie::Background::Theme, page);
        Some(
            div()
                .debug_selector(|| "scene-caption".into())
                .absolute()
                .left(px(20.))
                .right(px(if beside { card } else { 20. }))
                .bottom(px(108.))
                .flex()
                .justify_center()
                .text_size(px(em))
                .line_height(relative(1.2))
                .text_color(swatch(ink))
                .child(
                    div()
                        .px(px(em * 0.35))
                        .py(px(em * 0.12))
                        .whitespace_nowrap()
                        .bg(gpui::Rgba {
                            a: 0.85,
                            ..swatch(page)
                        })
                        .child(SharedString::from(text.to_string())),
                )
                .into_any_element(),
        )
    }
}

pub(super) fn read_script(path: &Path) -> anyhow::Result<String> {
    // Nothing that long is a script, and it is told before it is read.
    let long = std::fs::metadata(path)
        .map_err(|e| anyhow::anyhow!("could not read {}: {e}", path.display()))?;
    if long.len() > 1 << 20 {
        anyhow::bail!("{} is too long for a script", path.display());
    }
    std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("could not read {}: {e}", path.display()))
}

#[cfg(test)]
#[path = "scene_tests.rs"]
mod tests;
