//! What `profold mcp` asks of the window: to run console commands, to say
//! what is open, and to draw it. Everything here runs on the window's own
//! thread but the drawing, one request after another, and a command counts
//! as done only once what it set going has finished.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context as _, Result};
use base64::Engine as _;
use gpui::{App, AsyncApp, Entity, WeakEntity, WindowHandle};
use serde_json::{json, Value};

use super::console::{overlay_words, HELP};
use super::scene::{read_script, After};
use super::{Mode, Place, Viewer};
use crate::analysis::Plot;
use crate::compare::Comparison;
use crate::link::{self, Inbox, Job};
use crate::movie;
use crate::protein::{Ss, Structure};
use crate::render::{self, Camera};
use crate::theme;
use crate::ui::chat::Chat;
use crate::ui::workspace::Workspace;

/// How often a command under way is looked in on.
const LOOK: Duration = Duration::from_millis(50);
/// How deep scripts may run scripts.
const NESTED: usize = 8;
/// The most chains, ligand copies, values and so on listed one by one.
const LISTED: usize = 200;

/// Commands and what they take, for whoever types them unseen.
pub fn help() -> &'static [(&'static str, &'static str)] {
    HELP
}

pub fn commands() -> String {
    let mut out = String::from("Commands:\n");
    for (command, what) in help().iter().filter(|(c, _)| !c.starts_with("mcp ")) {
        out.push_str(command);
        if !what.is_empty() {
            out.push_str(" — ");
            out.push_str(what);
        }
        out.push('\n');
    }
    out.push_str(
        "\nSelections: chain A+B · resi 10-20,45 · resn HIS+TYR · name CA · elem Fe · \
         index 1-100 · type 1+2 · protein, ligand, water, backbone, sidechain, hydrogen, \
         helix, strand, coil, all, none · within 5 of ligand · byres (name CA) · \
         comparisons of x, y, z, b or a property of the file, as in z > 10 · \
         joined with and, or, not and parentheses.\n\
         distance, angle and dihedral measure between the first atom each selection matches, \
         so name one atom: chain A and resi 87 and name NE2.\n",
    );
    out
}

/// Listen, if the user has turned that on or does later, and do what is
/// asked, until the window closes.
pub fn listen(window: WindowHandle<Workspace>, cx: &mut App) {
    let inbox = link::attend();
    cx.on_app_quit(|_| {
        link::close();
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        serve(window, inbox, None, cx).await;
        link::close();
    })
    .detach();
}

/// Do what comes to `inbox`. From who answers in the chat bar, `chat` is
/// the bar:
/// it says whether anything may be done now, and the user is asked there
/// before a file is written.
pub async fn serve(
    window: WindowHandle<Workspace>,
    inbox: Arc<Inbox>,
    chat: Option<WeakEntity<Chat>>,
    cx: &mut AsyncApp,
) {
    loop {
        let job = inbox.next().await;
        if job.cancelled.load(Ordering::SeqCst) {
            continue;
        }
        if window.update(cx, |_, _, _| ()).is_err() {
            let _ = job.reply.send(json!({ "gone": true }));
            return;
        }
        let answer = answer(&window, &job, chat.as_ref(), cx)
            .await
            .unwrap_or_else(|e| json!({ "text": format!("{e:#}"), "failed": true }));
        let _ = job.reply.send(answer);
    }
}

async fn answer(
    window: &WindowHandle<Workspace>,
    job: &Job,
    chat: Option<&WeakEntity<Chat>>,
    cx: &mut AsyncApp,
) -> Result<Value> {
    if let Some(chat) = chat {
        if !chat.read_with(cx, |c, _| c.lets_in())? {
            bail!("nothing is being asked in profold's chat bar now");
        }
    }
    let args = &job.ask["args"];
    let tool = job.ask["tool"].as_str().unwrap_or_default();
    let place = args["tab"].as_u64().map(|n| n as usize);
    match tool {
        "run_command" | "save_files" | "run_scene" => {
            let new = args["new_tab"].as_bool().unwrap_or(false);
            let viewer = window.update(cx, |this, window, cx| -> Result<_> {
                let typing = this.chat().read(cx).is_typed_in(window, cx);
                if let Some(n) = place {
                    find(this, Some(n))?;
                    this.activate(n - 1, window, cx);
                }
                let front = this.active();
                let blank = front.read(cx).is_blank() && front.read(cx).mode() == Mode::View;
                let tab = if new && !blank {
                    this.add(Mode::View, window, cx)
                } else {
                    front
                };
                // Whoever is typing the next question goes on typing it.
                if typing {
                    this.chat().read(cx).take_caret(window, cx);
                }
                Ok(tab)
            })??;
            let run = Run {
                viewer,
                job,
                cwd: match chat {
                    // Who answers in the chat is nowhere in particular.
                    Some(_) => dirs::download_dir().or_else(dirs::home_dir),
                    None => job.ask["cwd"].as_str().map(PathBuf::from),
                },
                chat,
                files: tool == "save_files",
                overwrite: args["overwrite"].as_bool().unwrap_or(false),
            };
            if tool == "run_scene" {
                return run.scene(args, cx).await;
            }
            let lines = args["commands"].as_array().into_iter().flatten();
            let lines: Vec<String> = lines
                .filter_map(Value::as_str)
                .flat_map(str::lines)
                .map(str::to_string)
                .collect();
            Ok(run.all(lines, cx).await)
        }
        "describe" => window.update(cx, |this, _, cx| {
            let (viewer, n) = find(this, place)?;
            let (tabs, front) = this.tabs();
            let tabs: Vec<Value> = tabs
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let t = t.read(cx);
                    json!({ "tab": i + 1, "title": t.title(), "in_front": i == front,
                            "busy": t.busy.as_ref().map(|b| b.to_string()) })
                })
                .collect();
            let sequences = args["sequences"].as_bool().unwrap_or(false);
            let alignment = args["alignment_from"].as_u64().map(|n| n as usize);
            let mut data = viewer.read(cx).describe(sequences, alignment)?;
            data["profold"] = json!(crate::update::VERSION);
            data["tab"] = json!(n);
            data["tabs"] = json!(tabs);
            tidy(&mut data);
            Ok(json!({ "text": data.to_string(), "data": data }))
        })?,
        "picture" => {
            let width = args["width"].as_u64().unwrap_or(1024).clamp(256, 2048) as usize;
            let (still, said) = window.update(cx, |this, _, cx| -> Result<_> {
                let (viewer, _) = find(this, place)?;
                let viewer = viewer.read(cx);
                Ok((viewer.still(width)?, viewer.title()))
            })??;
            let (w, h) = (still.width, still.height);
            let png = cx
                .background_executor()
                .spawn(async move { still.png() })
                .await?;
            Ok(json!({
                "text": format!("{said}, {w} × {h}"),
                "png": base64::engine::general_purpose::STANDARD.encode(png),
            }))
        }
        other => bail!("this profold has no tool {other}; restart it if it has been updated"),
    }
}

/// Tab `n`, counted from 1, or the one in front; and its number.
fn find(this: &Workspace, n: Option<usize>) -> Result<(Entity<Viewer>, usize)> {
    let (tabs, front) = this.tabs();
    let n = n.unwrap_or(front + 1);
    let tab = n.checked_sub(1).and_then(|i| tabs.get(i));
    Ok((
        tab.ok_or_else(|| anyhow!("there is no tab {n}; there are {}", tabs.len()))?
            .clone(),
        n,
    ))
}

// -- commands ----------------------------------------------------------------

/// A path as whoever asked meant it, which is from where they are, not from
/// where this window was started.
fn whole(path: &str, cwd: Option<&Path>) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    match cwd {
        Some(d) => d.join(path),
        None => path.into(),
    }
}

/// A command and what it takes, its verb in small letters.
fn split(line: &str) -> (String, &str) {
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    (verb.to_ascii_lowercase(), rest.trim())
}

/// The line with its path, if it has one, made whole; and the file or
/// folder it will write, if it writes one.
fn resolved(line: &str, cwd: Option<&Path>) -> (String, Option<PathBuf>) {
    let (verb, rest) = split(line);
    let same = || (line.to_string(), None);
    if rest.is_empty() {
        return same();
    }
    match verb.as_str() {
        "open" | "load" | "fetch" => {
            let path = whole(rest, cwd);
            match path.is_file() {
                true => (format!("{verb} {}", path.display()), None),
                false => same(),
            }
        }
        "overlay" => {
            let path = whole(rest, cwd);
            if path.is_file() {
                return (format!("{verb} {}", path.display()), None);
            }
            let (name, _) = overlay_words(rest);
            let path = whole(name, cwd);
            match path.is_file() {
                true => (
                    format!("{verb} {}{}", path.display(), &rest[name.len()..]),
                    None,
                ),
                false => same(),
            }
        }
        "save" | "write" => {
            let path = whole(rest, cwd);
            (format!("{verb} {}", path.display()), Some(path))
        }
        "movie" | "film" => {
            let words = movie::words(rest);
            let path = whole(words[0].trim_matches('"'), cwd);
            let rest: Vec<String> = words[1..]
                .iter()
                .map(|w| match w.split_once('=') {
                    // The script filmed is a file too.
                    Some((k, v)) if k.eq_ignore_ascii_case("scene") && !v.is_empty() => {
                        format!("{k}=\"{}\"", whole(v.trim_matches('"'), cwd).display())
                    }
                    _ => w.clone(),
                })
                .collect();
            let line = format!("{verb} \"{}\" {}", path.display(), rest.join(" "));
            // Bad settings are for the command itself to refuse.
            let format = movie::parse_args(Default::default(), &path, &words[1..])
                .map(|o| o.format)
                .ok();
            let goes = format.map_or(path.clone(), |f| movie::film_path(&path, f));
            (line, Some(goes))
        }
        "scene" => {
            // A word of its own unless there is a file of that name.
            let path = whole(rest.trim_matches('"'), cwd);
            match path.is_file() {
                true => (format!("{verb} {}", path.display()), None),
                false => same(),
            }
        }
        _ => same(),
    }
}

/// A run of commands, and what it may do.
struct Run<'a> {
    viewer: Entity<Viewer>,
    job: &'a Job,
    cwd: Option<PathBuf>,
    /// Where the user is asked about files, if they are to be.
    chat: Option<&'a WeakEntity<Chat>>,
    files: bool,
    overwrite: bool,
}

impl Run<'_> {
    /// Each line in turn, a script's own lines in its place, up to the first
    /// that fails; and what was said of each.
    async fn all(&self, lines: Vec<String>, cx: &mut AsyncApp) -> Value {
        let mut said: Vec<String> = Vec::new();
        let mut scripts = vec![lines.into_iter()];
        while let Some(lines) = scripts.last_mut() {
            let Some(line) = lines.next() else {
                scripts.pop();
                continue;
            };
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (verb, rest) = split(line);
            let done = if matches!(verb.as_str(), "run" | "source" | "@") && !rest.is_empty() {
                let path = whole(rest, self.cwd.as_deref());
                if scripts.len() > NESTED {
                    Err(anyhow!("scripts run scripts more than {NESTED} deep"))
                } else {
                    std::fs::read_to_string(&path)
                        .with_context(|| format!("could not read {}", path.display()))
                        .map(|text| {
                            let lines: Vec<String> = text.lines().map(str::to_string).collect();
                            scripts.push(lines.into_iter());
                            "running its commands".to_string()
                        })
                }
            } else {
                self.one(line, cx).await
            };
            match done {
                Ok(text) => said.push(format!("{line} → {text}")),
                Err(e) => {
                    said.push(format!("{line} → failed: {e:#}"));
                    let left: usize = scripts.iter().map(|s| s.len()).sum();
                    if left > 0 {
                        said.push(format!("Stopped there; {left} more not run."));
                    }
                    return json!({ "text": said.join("\n"), "failed": true });
                }
            }
        }
        json!({ "text": if said.is_empty() { "nothing to run".into() } else { said.join("\n") } })
    }

    /// Put a script in the tab and play it, once what is under way is done.
    async fn scene(&self, args: &Value, cx: &mut AsyncApp) -> Result<Value> {
        let path = args["path"].as_str().map(|p| whole(p, self.cwd.as_deref()));
        let text = match (args["script"].as_str(), &path) {
            (Some(text), None) => text.to_string(),
            (None, Some(path)) => read_script(path)?,
            _ => bail!("run_scene takes the script or its path, one of them"),
        };
        self.settle(cx).await?;
        let before = self.viewer.update(cx, |this, cx| -> Result<_> {
            if this.structure.is_none() {
                bail!("nothing is open; open a structure first");
            }
            let before = this.error.take();
            this.take_script(&text, path, cx);
            this.run_scene(this.scenes.text.clone(), After::Play, true, cx);
            Ok(before)
        })??;
        self.settle(cx).await?;
        self.viewer.update(cx, |this, _| {
            if let Some(e) = &this.error {
                bail!("{e}");
            }
            this.error = before;
            Ok(json!({ "text": this.scenes.said() }))
        })?
    }

    async fn one(&self, line: &str, cx: &mut AsyncApp) -> Result<String> {
        let (line, writes) = resolved(line, self.cwd.as_deref());
        let (verb, rest) = split(&line);
        if verb == "mcp" {
            bail!("only the user turns this on or off, in profold itself");
        }
        if let Some(path) = &writes {
            if !self.files {
                bail!("{verb} writes a file; use save_files for it");
            }
            // A link that leads nowhere is still something in the way.
            if !self.overwrite && path.symlink_metadata().is_ok() {
                bail!(
                    "{} is there already; choose another name, or set overwrite if the user wants it replaced",
                    path.display()
                );
            }
        }
        if let (Some(path), Some(chat)) = (&writes, self.chat) {
            self.allowed(path, chat, cx).await?;
        }
        // What the user set going comes first: opening while something else
        // opens does nothing.
        self.settle(cx).await?;

        let opens = matches!(verb.as_str(), "open" | "load" | "fetch" | "overlay");
        let (text, film, opened, before) = self.viewer.update(cx, |this, cx| -> Result<_> {
            if opens && this.mode == Mode::Fold {
                bail!("this tab is for folding, and opening in it would start a prediction; use new_tab");
            }
            let before = this.error.take();
            let opened = this.opened;
            let result = this.run_command(&line, cx);
            let text = result.as_ref().map_or_else(|e| format!("{e:#}"), String::clone);
            let kept = match &result {
                Ok(t) => Ok(t.clone()),
                Err(_) => Err(anyhow!(text.clone())),
            };
            // In the console's log, for the user to see what was done.
            this.say(&line, kept);
            cx.notify();
            if result.is_err() && this.error.is_none() {
                this.error = before.clone();
            }
            result.map(|text| (text, this.film(), opened, before))
        })??;

        // A scene's script runs first, and the film is begun after.
        let film = match (&film, &writes) {
            (None, Some(_)) if matches!(verb.as_str(), "movie" | "film") => {
                self.settle(cx).await?;
                self.viewer.update(cx, |this, _| this.film())?
            }
            _ => film,
        };
        if let (Some(film), Some(path)) = (&film, &writes) {
            self.film(film, cx).await?;
            return self.viewer.update(cx, |this, _| {
                if let Some(e) = &this.error {
                    bail!("{e}");
                }
                if film.cancel.load(Ordering::Relaxed) {
                    bail!("the film was cancelled, in profold");
                }
                Ok(format!("saved {}", path.display()))
            })?;
        }

        self.settle(cx).await?;
        self.viewer.update(cx, |this, _| {
            if let Some(e) = &this.error {
                bail!("{e}");
            }
            if opens {
                if this.opened == opened {
                    // Not to be laid over whatever the user opens next.
                    this.overlay_next = false;
                    this.overlay_chains = [None, None];
                    bail!(this.not_opened(rest));
                }
                return Ok(this.log.last().map_or(text, |l| l.to_string()));
            }
            // An error from before is still the user's to read.
            this.error = before;
            match verb.as_str() {
                "scene" if !rest.is_empty() && this.scenes.when().is_some() => {
                    Ok(this.scenes.said())
                }
                "align" => Ok(this.log.last().map_or(text, |l| l.to_string())),
                "analyse" | "analyze" | "analysis" if !rest.is_empty() => {
                    let found = this.analysis_found(false)?;
                    Ok(found.map_or(text, |mut v| {
                        tidy(&mut v);
                        v.to_string()
                    }))
                }
                _ => Ok(text),
            }
        })?
    }

    /// Ask the user, in the chat bar, whether this file may be written.
    async fn allowed(&self, path: &Path, chat: &WeakEntity<Chat>, cx: &mut AsyncApp) -> Result<()> {
        let there = || path.symlink_metadata().is_ok();
        let over = there();
        chat.update(cx, |c, cx| c.ask_to_save(path.into(), over, cx))?;
        let mut told = Instant::now();
        let may = loop {
            if let Some(may) = chat.update(cx, |c, cx| c.may_save(cx))? {
                break may;
            }
            let doing = "Waiting for the user to allow the file".to_string();
            if let Err(e) = self.wait(&mut told, doing, cx).await {
                chat.update(cx, |c, cx| c.stop_asking_to_save(cx))?;
                return Err(e);
            }
        };
        if !may {
            bail!("the user did not allow it; do not try again unless they ask");
        }
        if !over && there() {
            bail!("{} has come to be there meanwhile", path.display());
        }
        Ok(())
    }

    /// Wait until nothing is opening, searching, aligning, being worked out
    /// or on its way across the view.
    async fn settle(&self, cx: &mut AsyncApp) -> Result<()> {
        let mut told = Instant::now();
        loop {
            let doing = self.viewer.update(cx, |this, _| this.doing())?;
            let Some(doing) = doing else {
                return Ok(());
            };
            self.wait(&mut told, doing, cx).await?;
        }
    }

    async fn film(&self, film: &Arc<movie::Progress>, cx: &mut AsyncApp) -> Result<()> {
        let mut told = Instant::now();
        loop {
            let making = self.viewer.update(cx, |this, _| {
                this.film().is_some_and(|f| Arc::ptr_eq(&f, film))
            })?;
            if !making {
                return Ok(());
            }
            let doing = format!(
                "Drawing frame {} of {}",
                film.done.load(Ordering::Relaxed),
                film.total.load(Ordering::Relaxed)
            );
            if let Err(e) = self.wait(&mut told, doing, cx).await {
                film.cancel.store(true, Ordering::Relaxed);
                return Err(e);
            }
        }
    }

    /// A moment, saying every second or so what is being done.
    async fn wait(&self, told: &mut Instant, doing: String, cx: &mut AsyncApp) -> Result<()> {
        if self.job.cancelled.load(Ordering::SeqCst) {
            bail!("cancelled");
        }
        if told.elapsed() > Duration::from_secs(1) {
            *told = Instant::now();
            let _ = self.job.reply.send(json!({ "progress": doing }));
        }
        cx.background_executor().timer(LOOK).await;
        Ok(())
    }
}

// -- what the viewer says of itself -------------------------------------------

/// Numbers kept in single precision, written with the digits they have:
/// 63.15, not the 63.150001525878906 it is in double.
fn tidy(v: &mut Value) {
    match v {
        Value::Array(all) => all.iter_mut().for_each(tidy),
        Value::Object(all) => all.values_mut().for_each(tidy),
        Value::Number(n) if n.is_f64() => {
            let x = n.as_f64().unwrap_or_default();
            if f64::from(x as f32) == x {
                *v = json!((x as f32).to_string().parse::<f64>().unwrap_or(x));
            }
        }
        _ => {}
    }
}

/// The least, the greatest and the mean of some values.
fn spread_of(values: impl Iterator<Item = f32> + Clone) -> Value {
    let n = values.clone().count().max(1) as f64;
    let sum: f64 = values.clone().map(f64::from).sum();
    json!({
        "min": values.clone().fold(f32::INFINITY, f32::min),
        "max": values.fold(f32::NEG_INFINITY, f32::max),
        "mean": sum / n,
    })
}

/// At most `LISTED` of a list, evenly spread, the first and last among them.
fn some<T>(all: &[T]) -> Vec<&T> {
    if all.len() <= LISTED {
        return all.iter().collect();
    }
    (0..LISTED)
        .map(|i| &all[i * (all.len() - 1) / (LISTED - 1)])
        .collect()
}

fn atom(s: &Structure, i: usize) -> Value {
    let Some(a) = s.atoms.get(i) else {
        return Value::Null;
    };
    let r = &s.residues[a.residue as usize];
    let mut v = json!({
        "index": i + 1,
        "name": a.name(),
        "element": a.element.symbol(),
        "residue": r.name,
        "number": r.seq,
        "chain": s.chains.get(r.chain as usize).map(|c| c.id.as_str()),
        "position": a.pos,
    });
    // 52A is not 52.
    if let Some(c) = r.ins {
        v["insertion_code"] = json!(c.to_string());
    }
    v
}

fn structure(s: &Structure, sequences: bool) -> Value {
    let by_residue = s.atoms_by_residue();
    let chains: Vec<Value> = s
        .chains
        .iter()
        .take(LISTED)
        .map(|c| {
            let residues: Vec<_> = c
                .residues
                .iter()
                .map(|&r| &s.residues[r as usize])
                .collect();
            let polymer: Vec<_> = residues.iter().filter(|r| !r.outside_polymer()).collect();
            let atoms: usize = c
                .residues
                .iter()
                .map(|&r| by_residue.of(r as usize).len())
                .sum();
            let mut v = json!({
                "chain": c.id,
                "atoms": atoms,
                "residues": residues.len(),
                "polymer_residues": polymer.len(),
            });
            if let (Some(a), Some(b)) = (polymer.first(), polymer.last()) {
                v["polymer_range"] = json!([a.seq, b.seq]);
            }
            if sequences && !polymer.is_empty() {
                v["sequence"] = json!(polymer.iter().map(|r| r.code).collect::<String>());
            }
            v
        })
        .collect();
    let ligands: Vec<Value> = s
        .ligands()
        .into_iter()
        .take(LISTED)
        .map(|(name, count)| {
            let at: Vec<Value> = s
                .copies(&name)
                .into_iter()
                .take(LISTED / 10)
                .map(|r| {
                    let r = &s.residues[r];
                    let chain = s.chains.get(r.chain as usize).map(|c| c.id.as_str());
                    json!({ "chain": chain, "number": r.seq })
                })
                .collect();
            json!({ "name": name, "count": count, "at": at })
        })
        .collect();
    let mut v = json!({
        "id": s.id,
        "title": s.title,
        "source": s.source.label(),
        "atoms": s.atoms.len(),
        "residues": s.residues.len(),
        "bonds": s.bonds.len(),
        "chain_count": s.chains.len(),
        "chains": chains,
        "ligands": ligands,
        "elements": s.composition().into_iter()
            .map(|(e, n)| json!({ "element": e.symbol(), "atoms": n }))
            .collect::<Vec<_>>(),
        "assemblies": s.assemblies.len(),
        "properties": s.props.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
    });
    if s.frame_count() > 1 {
        v["trajectory"] = json!({ "frame": s.frame + 1, "frames": s.frame_count() });
    }
    if let Some(c) = &s.cell {
        v["cell"] = json!({ "lengths_angstrom": c.lengths() });
    }
    if s.has_confidence {
        v["mean_plddt"] = json!(s.mean_confidence());
    }
    v
}

impl Viewer {
    /// What is under way that a command may have set going.
    fn doing(&self) -> Option<String> {
        if let Some(busy) = &self.busy {
            return Some(match &self.progress {
                Some(p) => format!("{busy}: {}", p.text),
                None => busy.to_string(),
            });
        }
        if self.aligning.is_some() {
            return Some("Aligning".into());
        }
        if self.scenes.is_running() {
            return Some("Running the script".into());
        }
        if self.open_when_found && self.searching.is_some() {
            return Some("Searching".into());
        }
        if self.analysis_task.is_some() {
            return Some(match &self.analysis_done {
                Some((done, all)) => {
                    format!("Analysing, {} of {all}", done.load(Ordering::Relaxed))
                }
                None => "Analysing".into(),
            });
        }
        self.fly_task.as_ref().map(|_| "Moving the view".into())
    }

    /// Why `name` did not open, though nothing went wrong: the search it
    /// became found nothing of just that name.
    fn not_opened(&self, name: &str) -> String {
        if let Some(e) = &self.search_error {
            return format!("the search for {name} failed: {e}");
        }
        if self.search_text().is_none() || self.hits.is_empty() {
            return format!("nothing called {name} was found, as a file or by searching");
        }
        let hits: Vec<String> = self
            .hits
            .iter()
            .take(10)
            .map(|h| format!("{} ({})", h.label(), h.title))
            .collect();
        format!(
            "nothing is called exactly {name}; open one of these by its identifier: {}",
            hits.join("; ")
        )
    }

    /// The analysis on show, summed up, with its values too if `whole`.
    /// `None` when no measure is picked, and an error when the one picked
    /// has nothing to be taken of.
    fn analysis_found(&self, whole: bool) -> Result<Option<Value>> {
        let (Some(m), Some(s)) = (self.analysis_pick, self.structure.as_ref()) else {
            return Ok(None);
        };
        let atoms = self.analysis_atoms(s);
        let selection = self.analysis_selection(s);
        let Some(plot) = self.analysis.get(&self.analysis_key(s, m)) else {
            bail!("{} cannot be taken of {selection}", m.label());
        };
        let mut v = json!({
            "measure": m.label(), "about": m.about(), "unit": m.unit(),
            "of": selection, "atoms": atoms.len(), "frames": s.frame_count(),
        });
        match &**plot {
            Plot::Time(points) => {
                v["summary"] = spread_of(points.iter().map(|p| p.1));
                v["summary"]["first"] = json!(points.first().map(|p| p.1));
                v["summary"]["last"] = json!(points.last().map(|p| p.1));
                v["frames_measured"] = json!(points.len());
                if whole {
                    v["values"] = some(points)
                        .into_iter()
                        .map(|(f, y)| json!({ "frame": f + 1, "value": y }))
                        .collect();
                    v["values_left_out"] = json!(points.len().saturating_sub(LISTED));
                }
            }
            Plot::Along(values) => {
                v["summary"] = spread_of(values.iter().copied());
                if whole && values.len() == atoms.len() {
                    let named: Vec<_> = atoms.iter().zip(values).collect();
                    v["values"] = some(&named)
                        .into_iter()
                        .map(|(i, y)| json!({ "atom": Self::atom_words(s, **i), "value": y }))
                        .collect();
                    v["values_left_out"] = json!(named.len().saturating_sub(LISTED));
                }
            }
            Plot::Secondary { frames, residues } => {
                let all = (frames.len() * residues.len()).max(1) as f64;
                let share = |is: Ss| {
                    let n: usize = frames
                        .iter()
                        .map(|(_, ss)| ss.iter().filter(|x| **x == is).count())
                        .sum();
                    100.0 * n as f64 / all
                };
                v["unit"] = json!("% of residues, over the frames measured");
                v["summary"] = json!({ "helix": share(Ss::Helix), "strand": share(Ss::Sheet) });
                v["frames_measured"] = json!(frames.len());
            }
        }
        Ok(Some(v))
    }

    /// All there is to say about the tab, as data; with an overlay's
    /// alignment, residue by residue, from row `alignment` on if given.
    fn describe(&self, sequences: bool, alignment: Option<usize>) -> Result<Value> {
        if alignment.is_some() && self.compare.is_none() {
            bail!("nothing is overlaid in this tab, so there is no alignment");
        }
        let mut v = json!({
            "structure": self.structure.as_ref().map(|s| structure(s, sequences)),
            "busy": self.doing(),
            "error": self.error.as_ref().map(|e| e.to_string()),
        });
        let Some(s) = &self.structure else {
            return Ok(v);
        };
        if let Some((now, length)) = self.scenes.when() {
            v["scene"] = json!({
                "at_seconds": now, "length_seconds": length, "playing": self.scenes.is_playing(),
            });
        }
        v["view"] = json!({
            "representation": self.repr.label(),
            "coloring": self.coloring.label(),
            "palette": self.palette.label(),
            "style": self.style.label(),
            "zoom": self.camera.zoom,
            "perspective": self.camera.perspective,
            "ray_traced": self.traced,
            "water_hidden": self.appearance.hide_solvent,
            "assembly": self.assembly.map(|k| k + 1),
            "periodic": {
                "atoms": match self.boundary.place {
                    Place::AsRead => "as read",
                    Place::Wrap => "wrapped into the cell",
                    Place::Whole => "molecules made whole",
                    Place::InTime => "followed through the walls",
                },
                "frames_fitted": self.boundary.fitted,
                "replicated": self.boundary.replicate,
            },
            "layers": self.layers.iter().map(|l| json!({
                "selection": l.selection.text(),
                "drawn_as": l.style.label(),
                "atoms": l.atoms.iter().filter(|a| **a).count(),
            })).collect::<Vec<_>>(),
        });
        // Whether or not the structure it is of is hidden just now.
        let of = |which: usize| match which {
            0 => Some(s),
            _ => self.compare.as_ref(),
        };
        v["selection"] = json!(self.selected.and_then(|t| {
            let s = of(t.which)?;
            let mut v = atom(s, t.picked.atom);
            v["structure"] = json!(s.id);
            v["whole_residue"] = json!(t.picked.residue);
            Some(v)
        }));
        if let Some(run) = self.seq_run() {
            let (_, first, last) = run;
            v["selected_run"] = json!({
                "residues": self.seq_run_residues().len(),
                "from": Self::residue_label(s, first), "to": Self::residue_label(s, last),
            });
        }
        v["measurements"] = self
            .measurements
            .iter()
            .filter_map(|m| {
                let s = of(m.which)?;
                Some(json!({
                    "kind": m.kind.label().to_lowercase(),
                    "value": m.value(s)?,
                    "unit": if m.kind == crate::measure::Kind::Distance { "Å" } else { "°" },
                    "structure": s.id,
                    "atoms": m.atoms.iter().map(|&i| atom(s, i)).collect::<Vec<_>>(),
                }))
            })
            .collect();
        v["labels"] = self
            .labels
            .iter()
            .take(LISTED)
            .map(|l| json!({ "text": l.text, "atom": l.atom + 1 }))
            .collect();
        if let Some(site) = &self.site {
            let residue = |r: usize| json!(crate::compare::name(s, r));
            v["binding_site"] = json!({
                "ligand": residue(site.ligand),
                "within_angstrom": super::SITE_CUTOFF,
                "residues": site.residues.iter().map(|&r| residue(r)).collect::<Vec<_>>(),
                "contacts": site.contacts.iter().take(LISTED).map(|c| json!({
                    "kind": c.kind.label(1),
                    "ligand_atom": s.atoms[c.a].name(),
                    "residue": residue(s.atoms[c.b].residue as usize),
                    "atom": s.atoms[c.b].name(),
                    "distance": c.distance,
                })).collect::<Vec<_>>(),
            });
        }
        if let Some(over) = &self.compare {
            let mut o = json!({ "structure": structure(over, sequences), "onto": s.id });
            if let Some((rmsd, matched)) = self.fit {
                o["rmsd_angstrom"] = json!(rmsd);
                o["residues_in_rmsd"] = json!(matched);
            }
            if let Some(fit) = &self.alignment {
                o["aligned_by"] = json!(fit.options.method.label());
                o["residues_paired"] = json!(fit.aligned);
                o["identical_residues"] = json!(fit.identical);
                o["chains_paired"] = fit
                    .chains
                    .iter()
                    .map(|&(under, over_)| {
                        json!({ "onto": crate::align::chain_name(s, under),
                                "laid_over": crate::align::chain_name(over, over_) })
                    })
                    .collect();
                if let Some([under, over]) = fit.tm {
                    o["tm_score"] = json!({
                        "by_length_of_the_one_underneath": under,
                        "by_length_of_the_one_laid_over": over,
                    });
                }
            }
            let compared = Comparison::new(s, over, self.alignment.as_ref());
            if let Some(c) = &compared {
                o["differences"] = c.summary();
            }
            if let Some(from) = alignment {
                let c = compared.ok_or_else(|| {
                    anyhow!("the structures have changed since they were overlaid; overlay again")
                })?;
                o["alignment"] = c.page(from);
            }
            v["overlay"] = o;
        }
        if let Some(volume) = &s.volume {
            v["volume"] = json!({ "grid": volume.dims, "surface_shown": self.iso.shown,
                                  "level": self.iso.level });
        }
        if self.analysis_open {
            // Nothing yet, or nothing it can be taken of, is no analysis.
            if let Ok(Some(found)) = self.analysis_found(true) {
                v["analysis"] = found;
            }
        }
        Ok(v)
    }

    /// The view as it stands, to be drawn `width` pixels wide.
    fn still(&self, width: usize) -> Result<Still> {
        if self.structure.is_none() {
            bail!("nothing is open in this tab");
        }
        // Not laid out yet, when the window has only just come up.
        let from = match self.cache.borrow().size {
            (0, _) | (_, 0) => (4, 3),
            size => size,
        };
        let height = (width * from.1 / from.0).clamp(width / 4, width * 2);
        let mut words: Vec<([f32; 3], String)> = Vec::new();
        if let Some(s) = self.shown(0) {
            words.extend(
                self.labels
                    .iter()
                    .filter_map(|l| Some((s.atoms.get(l.atom as usize)?.pos, l.text.clone()))),
            );
        }
        let mut lines = Vec::new();
        for m in &self.measurements {
            let Some(s) = self.shown(m.which) else {
                continue;
            };
            lines.extend(m.segments(s));
            if let (Some(at), Some(v)) = (m.anchor(s), m.value(s)) {
                words.push((at, m.kind.format(v)));
            }
        }
        Ok(Still {
            scene: self.scene.clone(),
            camera: self.camera.resized(from, (width, height)),
            style: self.style,
            traced: self.traced,
            page: theme::view(),
            width,
            height,
            words,
            lines,
        })
    }
}

/// All a picture needs, to be drawn away from the window's thread.
struct Still {
    scene: Arc<render::Scene>,
    camera: Camera,
    style: render::Style,
    traced: bool,
    page: [f32; 3],
    width: usize,
    height: usize,
    words: Vec<([f32; 3], String)>,
    lines: Vec<([f32; 3], [f32; 3])>,
}

impl Still {
    fn png(&self) -> Result<Vec<u8>> {
        let (w, h) = (self.width, self.height);
        let frame = if self.traced {
            crate::trace::render(
                &self.scene,
                &self.camera,
                w,
                h,
                self.page,
                self.style,
                &Default::default(),
            )
            .ok_or_else(|| anyhow!("the drawing was cancelled"))?
        } else {
            render::render(&self.scene, &self.camera, w, h, self.page, self.style)
        };
        let mut rgba = frame.bgra;
        for p in rgba.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        let mut pic = movie::Picture {
            width: w,
            height: h,
            rgba,
        };
        let ink = self.page.map(|c| if c > 0.5 { 0.07 } else { 0.92 });
        for (a, b) in &self.lines {
            self.line(&mut pic, *a, *b, ink);
        }
        if let Some(font) = movie::font() {
            let words: Vec<_> = self.words.iter().map(|(p, t)| (*p, t.as_str())).collect();
            let size = (w.min(h) as f32 * 0.026).max(11.0);
            movie::draw_labels(&mut pic, &font, &self.camera, &words, size, ink, self.page);
        }
        let mut png = std::io::Cursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut png,
            &pic.rgba,
            w as u32,
            h as u32,
            image::ColorType::Rgba8,
            image::ImageFormat::Png,
        )?;
        Ok(png.into_inner())
    }

    /// Where a point is drawn, as `Viewer::project` has it for the window.
    fn place(&self, p: [f32; 3]) -> [f32; 2] {
        let cam = &self.camera;
        let m = cam.basis();
        let q = [0, 1, 2].map(|k| p[k] - cam.center[k]);
        let d = |r: [f32; 3]| r[0] * q[0] + r[1] * q[1] + r[2] * q[2];
        let v = [d(m[0]), d(m[1]), d(m[2])];
        // Behind a camera among the atoms: nowhere, and no line goes there.
        if !cam.clears(v, 0.0) {
            return [f32::NAN; 2];
        }
        let (v, _) = cam.warp(v);
        let (w, h) = (self.width as f32, self.height as f32);
        let scale = w.min(h) / (2.2 * cam.radius) * cam.zoom;
        [
            w * 0.5 + cam.pan[0] + v[0] * scale,
            h * 0.5 + cam.pan[1] - v[1] * scale,
        ]
    }

    /// A dashed line over the picture.
    fn line(&self, pic: &mut movie::Picture, a: [f32; 3], b: [f32; 3], ink: [f32; 3]) {
        let (a, b) = (self.place(a), self.place(b));
        let long = (b[0] - a[0]).hypot(b[1] - a[1]);
        // One end behind the eye, or a zoom so close that it is all line.
        if !long.is_finite() || long > 1e5 {
            return;
        }
        for i in 0..=(long as usize) {
            if i % 9 > 5 {
                continue;
            }
            let t = i as f32 / long.max(1.0);
            let (x, y) = (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
            for (dx, dy) in [(0., 0.), (1., 0.), (0., 1.), (1., 1.)] {
                let (x, y) = (x + dx, y + dy);
                if x >= 0. && y >= 0. && x < pic.width as f32 && y < pic.height as f32 {
                    let o = (y as usize * pic.width + x as usize) * 4;
                    for (c, v) in ink.iter().enumerate() {
                        pic.rgba[o + c] = (v * 255.) as u8;
                    }
                    pic.rgba[o + 3] = 255;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! A client's words in at one end, over a real socket, and the window
    //! doing them at the other, headless.

    use super::*;
    use crate::link::tests::Scratch;
    use crate::link::Listener;
    use crate::mcp::{tests::Kept, Server};
    use gpui::TestAppContext;
    use std::io::{BufReader, Read};
    use std::sync::mpsc;

    /// Lines typed at a server while it runs.
    struct Typed(mpsc::Receiver<Vec<u8>>);

    impl Read for Typed {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            // Each line is shorter than the reader's buffer.
            let line = self.0.recv().unwrap_or_default();
            buf[..line.len()].copy_from_slice(&line);
            Ok(line.len())
        }
    }

    struct Desk {
        dir: Scratch,
        window: WindowHandle<Workspace>,
        type_: mpsc::Sender<Vec<u8>>,
        out: Kept,
        asked: u64,
        _listener: Listener,
    }

    impl Desk {
        fn new(cx: &mut TestAppContext) -> Desk {
            let dir = Scratch::new();
            for s in crate::samples::SAMPLES {
                std::fs::write(dir.0.join(s.file), s.bytes).unwrap();
            }
            let link = dir.0.join("link");
            link::switch(&link, true).unwrap();
            let window = cx.add_window(Workspace::new);
            let inbox = Arc::new(Inbox::default());
            let listener = Listener::start(&link, inbox.clone()).unwrap();
            cx.update(|cx| {
                cx.spawn(async move |cx| serve(window, inbox, None, cx).await)
                    .detach()
            });
            let out = Kept::default();
            let server = Server::new(link, None, Box::new(|| bail!("one is open")), out.clone());
            let (type_, typed) = mpsc::channel();
            std::thread::spawn(move || server.serve(BufReader::new(Typed(typed))));
            let mut desk = Desk {
                dir,
                window,
                type_,
                out,
                asked: 0,
                _listener: listener,
            };
            desk.write(json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize",
                "params": { "protocolVersion": "2025-11-25", "capabilities": {} } }));
            desk
        }

        fn write(&mut self, v: Value) {
            self.type_.send(format!("{v}\n").into_bytes()).unwrap();
        }

        fn start(&mut self, tool: &str, args: Value) -> u64 {
            self.asked += 1;
            self.write(
                json!({ "jsonrpc": "2.0", "id": self.asked, "method": "tools/call",
                "params": { "name": tool, "arguments": args, "_meta": { "progressToken": "p" } } }),
            );
            self.asked
        }

        /// Let the window get on until `done`.
        fn until(
            &self,
            cx: &mut TestAppContext,
            mut done: impl FnMut(&mut TestAppContext) -> bool,
        ) {
            let started = Instant::now();
            while !done(cx) {
                assert!(started.elapsed() < Duration::from_secs(60), "never came");
                cx.run_until_parked();
                cx.executor().advance_clock(LOOK);
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn result(&self, id: u64) -> Option<Value> {
            let all = self.out.messages();
            Some(all.into_iter().find(|m| m["id"] == id)?["result"].clone())
        }

        /// Whether it failed, what was said, and the whole result.
        fn call(
            &mut self,
            cx: &mut TestAppContext,
            tool: &str,
            args: Value,
        ) -> (bool, String, Value) {
            let id = self.start(tool, args);
            self.until(cx, |_| self.result(id).is_some());
            let r = self.result(id).unwrap();
            let text = r["content"].as_array().unwrap().last().unwrap()["text"].clone();
            (r["isError"] == true, text.as_str().unwrap().to_string(), r)
        }

        fn run(&mut self, cx: &mut TestAppContext, lines: &[&str]) -> (bool, String) {
            let (failed, text, _) = self.call(cx, "run_command", json!({ "commands": lines }));
            (failed, text)
        }

        fn describe(&mut self, cx: &mut TestAppContext) -> Value {
            let (failed, _, r) = self.call(cx, "describe", json!({}));
            assert!(!failed);
            r["structuredContent"].clone()
        }

        fn path(&self, name: &str) -> String {
            self.dir.0.join(name).display().to_string()
        }
    }

    /// Where the PDB file has an atom, read without profold.
    fn in_file(text: &str, name: &str, residue: &str, chain: &str, seq: &str) -> [f64; 3] {
        let line = text
            .lines()
            .find(|l| {
                (l.starts_with("ATOM") || l.starts_with("HETATM"))
                    && l[12..16].trim() == name
                    && l[17..20].trim() == residue
                    && &l[21..22] == chain
                    && l[22..26].trim() == seq
            })
            .expect("the atom is in the file");
        [30, 38, 46].map(|at| line[at..at + 8].trim().parse().unwrap())
    }

    #[gpui::test]
    fn a_client_opens_colours_measures_and_sees(cx: &mut TestAppContext) {
        let mut desk = Desk::new(cx);
        let file = desk.path("4hhb.pdb.gz");
        let (failed, said) = desk.run(
            cx,
            &[
                &format!("open {file}"),
                "color rainbow",
                "distance chain A and resi 87 and name NE2, chain A and resn HEM and name FE",
                "focus chain A and resn HEM",
            ],
        );
        assert!(!failed, "{said}");
        // Opened by the time it is said to be.
        assert!(said.contains("4,779 atoms"), "{said}");

        let mut text = String::new();
        flate2::read::GzDecoder::new(std::fs::File::open(&file).unwrap())
            .read_to_string(&mut text)
            .unwrap();
        let (a, b) = (
            in_file(&text, "NE2", "HIS", "A", "87"),
            in_file(&text, "FE", "HEM", "A", "142"),
        );
        let apart = (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt();

        let d = desk.describe(cx);
        let atoms = text
            .lines()
            .filter(|l| l.starts_with("ATOM") || l.starts_with("HETATM"))
            .count();
        assert_eq!(d["structure"]["atoms"], atoms);
        assert_eq!(d["structure"]["chain_count"], 4);
        assert_eq!(d["structure"]["chains"][0]["chain"], "A");
        assert_eq!(d["structure"]["chains"][0]["polymer_residues"], 141);
        assert_eq!(d["structure"]["chains"][1]["polymer_residues"], 146);
        let hem = &d["structure"]["ligands"][0];
        assert_eq!((&hem["name"], &hem["count"]), (&json!("HEM"), &json!(4)));
        assert_eq!(hem["at"][0], json!({ "chain": "A", "number": 142 }));
        assert_eq!(d["view"]["coloring"], "Rainbow");
        let m = &d["measurements"][0];
        assert_eq!(m["unit"], "Å");
        assert!((m["value"].as_f64().unwrap() - apart).abs() < 1e-3, "{m}");
        assert_eq!(m["atoms"][1]["residue"], "HEM");
        // The view had stopped moving by the time it was said to have.
        assert!(d["busy"].is_null());

        let (failed, _, r) = desk.call(cx, "picture", json!({ "width": 400 }));
        assert!(!failed);
        let image = &r["content"][0];
        assert_eq!(image["mimeType"], "image/png");
        let png = base64::engine::general_purpose::STANDARD
            .decode(image["data"].as_str().unwrap())
            .unwrap();
        let pic = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!(pic.width(), 400);
        let colours: std::collections::HashSet<_> = pic.pixels().collect();
        assert!(colours.len() > 100, "only {} colours", colours.len());
    }

    #[gpui::test]
    fn what_fails_is_said_and_stops_the_rest(cx: &mut TestAppContext) {
        let mut desk = Desk::new(cx);
        std::fs::write(desk.path("empty.pdb"), "REMARK nothing here\n").unwrap();
        for (lines, why) in [
            (vec!["color rainbow".to_string()], "nothing is open"),
            (vec!["open /no/such/file.pdb".into()], "No file at"),
            (vec!["frobnicate".into()], "not a known command"),
            (vec!["mcp off".into()], "only the user"),
            // Read on a thread of its own, and found wanting later.
            (vec![format!("open {}", desk.path("empty.pdb"))], "failed: "),
        ] {
            let lines: Vec<&str> = lines.iter().map(String::as_str).chain(["reset"]).collect();
            let (failed, said) = desk.run(cx, &lines);
            assert!(failed && said.contains(why), "{said}");
            assert!(said.contains("1 more not run"), "{said}");
        }
        // And one after them that is right is not blamed for them.
        let (failed, said) = desk.run(cx, &[&format!("open {}", desk.path("caffeine.sdf"))]);
        assert!(!failed, "{said}");
        let d = desk.describe(cx);
        assert_eq!(d["structure"]["atoms"], 24);
        assert!(d["error"].is_null());
    }

    #[gpui::test]
    fn files_are_written_only_when_asked_and_never_over_others(cx: &mut TestAppContext) {
        let mut desk = Desk::new(cx);
        let (failed, said) = desk.run(cx, &[&format!("open {}", desk.path("caffeine.sdf"))]);
        assert!(!failed, "{said}");
        let out = desk.path("out.pdb");
        let save = format!("save {out}");
        let (failed, said) = desk.run(cx, &[&save]);
        assert!(failed && said.contains("save_files"), "{said}");
        // Nor by way of a script.
        let script = desk.path("script.txt");
        std::fs::write(&script, format!("# a script\nreset\n{save}\n")).unwrap();
        let (failed, said) = desk.run(cx, &[&format!("run {script}")]);
        assert!(failed && said.contains("save_files"), "{said}");
        assert!(!Path::new(&out).exists());

        let mut write = |cx: &mut TestAppContext, line: &str, over: bool| {
            let args = json!({ "commands": [line], "overwrite": over });
            let (failed, said, _) = desk.call(cx, "save_files", args);
            (failed, said)
        };
        assert!(!write(cx, &save, false).0);
        assert!(Path::new(&out).exists());
        std::fs::write(&out, "mine").unwrap();
        let (failed, said) = write(cx, &format!("run {script}"), false);
        assert!(failed && said.contains("is there already"), "{said}");
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "mine");
        assert!(!write(cx, &save, true).0);
        assert_ne!(std::fs::read_to_string(&out).unwrap(), "mine");

        // A film is whole when it is said to be, and its true name is the
        // one looked at: frames go to a folder without the ending.
        let dir = Path::new(&out).parent().unwrap().to_path_buf();
        let gif = dir.join("a film.gif");
        let film = format!(
            "movie \"{}\" turn=90 seconds=1 fps=5 size=64x64",
            gif.display()
        );
        let (failed, said) = write(cx, &film, false);
        assert!(!failed, "{said}");
        assert!(image::open(&gif).is_ok());
        assert!(write(cx, &film, false).0);
        std::fs::create_dir(dir.join("frames")).unwrap();
        std::fs::write(dir.join("frames/thesis.txt"), "mine").unwrap();
        let png = dir.join("frames.png");
        let film = format!("movie {} turn=90 seconds=1 fps=5 size=64x64", png.display());
        let (failed, said) = write(cx, &film, false);
        assert!(failed && said.contains("is there already"), "{said}");
    }

    #[gpui::test]
    fn an_analysis_and_an_overlay_are_waited_for(cx: &mut TestAppContext) {
        let mut desk = Desk::new(cx);
        let melt = desk.path("lj-melt.lammpstrj.gz");
        let (failed, said) = desk.run(cx, &[&format!("open {melt}"), "analyse rg of all"]);
        assert!(!failed, "{said}");
        let d = desk.describe(cx);
        let found = &d["analysis"];
        assert_eq!(
            (&found["measure"], &found["unit"]),
            (&json!("Rg"), &json!("Å"))
        );
        let frames = d["structure"]["trajectory"]["frames"].as_u64().unwrap() as usize;
        let values = found["values"].as_array().unwrap();
        assert_eq!(values.len(), frames);
        // The first frame's, worked out from its positions here.
        let viewer = desk.window.update(cx, |w, _, _| w.active()).unwrap();
        let mean = viewer.read_with(cx, |v, _| {
            let s = v.structure.as_ref().unwrap();
            let pos = &s.frames[0].pos;
            let n = pos.len() as f64;
            let c = [0, 1, 2].map(|k| pos.iter().map(|p| p[k] as f64).sum::<f64>() / n);
            let sq = |p: &[f32; 3]| (0..3).map(|k| (p[k] as f64 - c[k]).powi(2)).sum::<f64>();
            (pos.iter().map(sq).sum::<f64>() / n).sqrt()
        });
        let first = values[0]["value"].as_f64().unwrap();
        assert!((first - mean).abs() < 1e-3, "{first} is not {mean}");
        let (failed, said) = desk.run(cx, &["analyse secondary"]);
        assert!(failed && said.contains("cannot be taken"), "{said}");

        // In a tab of its own, the trajectory stays.
        let file = desk.path("4hhb.pdb.gz");
        let (failed, said, _) = desk.call(
            cx,
            "run_command",
            json!({ "new_tab": true, "commands":
                [format!("open {file}"), format!("overlay {file} by structure chain B on A")] }),
        );
        assert!(!failed, "{said}");
        let d = desk.describe(cx);
        assert_eq!(d["tabs"].as_array().unwrap().len(), 2);
        assert_eq!(d["tab"], 2);
        let over = &d["overlay"];
        let pair = json!([{ "onto": "A", "laid_over": "B" }]);
        assert_eq!(over["chains_paired"], pair);
        let (rmsd, tm) = viewer_fit(&desk, cx);
        assert_eq!(over["rmsd_angstrom"].as_f64().unwrap() as f32, rmsd);
        let said = over["tm_score"]["by_length_of_the_one_underneath"].as_f64();
        assert_eq!(said.unwrap() as f32, tm);
        let differ = &over["differences"];
        assert_eq!(differ["pairs"], over["residues_paired"]);
        assert_eq!(differ["residues_in_paired_chains"]["onto"], 141);
        assert_eq!(differ["residues_in_paired_chains"]["laid_over"], 146);
        assert!(over["alignment"].is_null());
        let (_, _, r) = desk.call(cx, "describe", json!({ "alignment_from": 1 }));
        let rows = &r["structuredContent"]["overlay"]["alignment"];
        assert_eq!(rows["of"], rows["rows"].as_array().unwrap().len());
        // Drawn by it too, where there is something to compare with.
        let (failed, said) = desk.run(cx, &["color deviation"]);
        assert!(!failed, "{said}");
        assert_eq!(desk.describe(cx)["view"]["coloring"], "Deviation");
        let (failed, said, _) = desk.call(cx, "describe", json!({ "tab": 1, "alignment_from": 1 }));
        assert!(failed && said.contains("nothing is overlaid"), "{said}");
        let (failed, said, _) = desk.call(cx, "picture", json!({ "tab": 3 }));
        assert!(failed && said.contains("there is no tab 3"), "{said}");
    }

    /// Written, mended, looked at and filmed, as an agent goes about it.
    #[gpui::test]
    fn an_agent_writes_a_scene_and_films_it(cx: &mut TestAppContext) {
        let mut desk = Desk::new(cx);
        let (failed, said, _) = desk.call(cx, "run_scene", json!({ "script": "hold(1)" }));
        assert!(failed && said.contains("nothing is open"), "{said}");
        let file = desk.path("4hhb.pdb.gz");
        let (failed, said) = desk.run(cx, &[&format!("open {file}")]);
        assert!(!failed, "{said}");
        let (failed, said, _) = desk.call(cx, "run_scene", json!({}));
        assert!(failed && said.contains("one of them"), "{said}");
        let bad = json!({ "script": "hold(1)\nfocus(\"chain Q\")\n" });
        let (failed, said, _) = desk.call(cx, "run_scene", bad);
        assert!(failed && said.contains("line 2: "), "{said}");
        let endless = json!({ "script": "while True:\n    hold(0)\n" });
        let (failed, said, _) = desk.call(cx, "run_scene", endless);
        assert!(failed && said.contains("line "), "{said}");

        // A command it cannot run is told by the line it is on.
        let bad = json!({ "script": "hold(1)\n\nshow(\"sticks chain (\")\n" });
        let (failed, said, _) = desk.call(cx, "run_scene", bad);
        assert!(failed && said.contains("line 3: "), "{said}");

        let good = "motion_blur(0.5, 2)\nprint(chains(\"resn HEM\"))\norbit(90, 1)\n\
                    show(\"color rainbow\")\nhold(1)\n";
        std::fs::write(desk.path("tour.scene"), good).unwrap();
        // By its path, from where the agent is.
        let args = json!({ "path": desk.path("tour.scene") });
        let (failed, said, _) = desk.call(cx, "run_scene", args);
        assert!(!failed && said.contains("2.0 s long"), "{said}");
        assert!(said.contains("['A', 'B', 'C', 'D']"), "{said}");
        let (failed, said) = desk.run(cx, &["scene at 1.5"]);
        assert!(!failed && said.contains("at 1.5 s"), "{said}");
        let d = desk.describe(cx);
        assert_eq!(d["scene"]["at_seconds"], 1.5);
        assert_eq!(d["view"]["coloring"], "Rainbow");
        let (failed, _) = desk.run(cx, &["scene stop"]);
        assert!(!failed);
        assert!(desk.describe(cx)["scene"].is_null());

        // Both ways, whether or not it has just been run.
        let film = desk.path("film.gif");
        let line = format!("movie {film} scene fps=4 size=64x48");
        let (failed, said, _) = desk.call(cx, "save_files", json!({ "commands": [line] }));
        assert!(!failed && said.contains("saved"), "{said}");
        assert!(std::fs::read(&film).unwrap().starts_with(b"GIF89a"));
        let frames = desk.path("frames.png");
        let tour = desk.path("tour.scene");
        let line = format!("movie {frames} scene={tour} fps=4 size=64x48");
        let (failed, said, _) = desk.call(cx, "save_files", json!({ "commands": [line] }));
        assert!(!failed && said.contains("saved"), "{said}");
        let made = said.rsplit("saved ").next().unwrap().trim().to_string();
        assert_eq!(std::fs::read_dir(made).unwrap().count(), 9);
        for (words, why) in [
            ("scene seconds=3", "as long as"),
            ("scene=no.scene", "read"),
        ] {
            let line = format!("movie {} {words}", desk.path("x.gif"));
            let (failed, said, _) = desk.call(cx, "save_files", json!({ "commands": [line] }));
            assert!(failed && said.contains(why), "{said}");
        }
        // The script itself can save nothing.
        let sly = format!("show(\"save {}\")", desk.path("sly.png"));
        let (failed, said, _) = desk.call(cx, "run_scene", json!({ "script": sly }));
        assert!(failed && said.contains("line 1: "), "{said}");
        assert!(!Path::new(&desk.path("sly.png")).exists());
    }

    fn viewer_fit(desk: &Desk, cx: &mut TestAppContext) -> (f32, f32) {
        let viewer = desk.window.update(cx, |w, _, _| w.active()).unwrap();
        viewer.read_with(cx, |v, _| {
            let fit = v.alignment.as_ref().unwrap();
            (fit.rmsd, fit.tm.unwrap()[0])
        })
    }

    const GUIDE: &str = include_str!("../../docs/agent-guide.md");

    /// The fenced examples of the agents' guide: the state each is for, and
    /// its commands.
    fn examples() -> Vec<(&'static str, Vec<&'static str>)> {
        GUIDE
            .split("\n```profold ")
            .skip(1)
            .map(|part| {
                let (block, _) = part.split_once("\n```").expect("a block ends");
                let mut lines = block.lines();
                (lines.next().unwrap().trim(), lines.collect())
            })
            .collect()
    }

    /// Every example is run, but for those that download or write, which
    /// are read as they would be.
    #[gpui::test]
    fn the_guides_examples_work(cx: &mut TestAppContext) {
        let mut desk = Desk::new(cx);
        let file = desk.path("4hhb.pdb.gz");
        let melt = desk.path("lj-melt.lammpstrj.gz");
        let mut ran = 0;
        for (state, lines) in examples() {
            if state == "scene" {
                // One script, and not lines of commands.
                let (failed, said) = desk.run(cx, &[&format!("open {file}")]);
                assert!(!failed, "{said}");
                let args = json!({ "script": lines.join("\n") });
                let (failed, said, _) = desk.call(cx, "run_scene", args);
                assert!(!failed && said.contains("s long"), "{said}");
                continue;
            }
            let first = match state {
                "protein" => vec![format!("open {file}")],
                "overlay" => vec![
                    format!("open {file}"),
                    format!("overlay {file} by structure chain B on A"),
                ],
                "trajectory" => vec![format!("open {melt}")],
                "properties" => {
                    let text = "3\nProperties=species:S:1:pos:R:3:c_pe:R:1\n\
                                C 0 0 0 -4.5\nC 0 0 1.5 -2\nO 0 1.2 2 -3.5\n";
                    std::fs::write(desk.path("p.xyz"), text).unwrap();
                    vec![format!("open {}", desk.path("p.xyz"))]
                }
                "map" => {
                    let mut text = String::from(
                        "a\nb\n1 0 0 0\n3 1.0 0 0\n3 0 1.0 0\n3 0 0 1.0\n8 8.0 1 1 1\n",
                    );
                    for i in 0..27 {
                        text += &format!("{}\n", if i == 13 { 1.0 } else { 0.01 });
                    }
                    std::fs::write(desk.path("m.cube"), text).unwrap();
                    vec![format!("open {}", desk.path("m.cube"))]
                }
                "open" => {
                    for line in lines {
                        let (verb, rest) = split(line);
                        assert!(verb == "open" || verb == "overlay", "{line}");
                        // All that follows the name is taken for how.
                        let name = match verb.as_str() {
                            "overlay" => overlay_words(rest).0,
                            _ => rest,
                        };
                        assert!(verb == "open" || !name.contains(' '), "{line}");
                        use crate::fetch::Input::*;
                        let input = crate::fetch::classify(name);
                        assert!(
                            matches!(input, Pdb(_) | UniProt(_) | Cid(_) | Query(_)),
                            "{line}"
                        );
                    }
                    continue;
                }
                "save" => {
                    for line in lines {
                        let (verb, rest) = split(line);
                        assert!(resolved(line, None).1.is_some(), "{line}");
                        if verb == "movie" {
                            let words = movie::words(rest);
                            let path = Path::new(&words[0]);
                            movie::parse_args(Default::default(), path, &words[1..]).unwrap();
                        } else {
                            let ends = [".png", ".pdb", ".cif", ".profold"];
                            assert!(verb == "save" && ends.iter().any(|e| rest.ends_with(e)));
                        }
                    }
                    continue;
                }
                other => panic!("there is no state {other}"),
            };
            let first: Vec<&str> = first.iter().map(String::as_str).collect();
            let (failed, said) = desk.run(cx, &first);
            assert!(!failed, "{said}");
            let (failed, said) = desk.run(cx, &lines);
            assert!(!failed, "{said}");
            for line in said.lines() {
                let none = line.contains("→ 0 atoms") || line.contains("→ 0 labels");
                assert!(!none || line.starts_with("label clear"), "{line}");
            }
            ran += lines.len();
        }
        assert!(ran > 80, "only {ran}");
    }

    /// Every command that `help` lists, each way it can be said.
    #[test]
    fn the_guide_covers_every_command() {
        let has = |words: &str| {
            [format!("`{words}"), format!("\n{words}")]
                .iter()
                .any(|w| GUIDE.contains(w.as_str()))
        };
        for (command, _) in HELP {
            for part in command.split(", ") {
                let part = part.trim_start_matches('[');
                let (verbs, takes) = part.split_once(' ').unwrap_or((part, ""));
                if verbs.starts_with('<') || verbs == "…" {
                    continue;
                }
                for verb in verbs.split('|') {
                    assert!(has(verb), "{verb} is not in the guide");
                }
                let first = takes.split(' ').next().unwrap_or_default();
                let choices = first.trim_matches(['[', ']']);
                if choices.contains('|') && !choices.contains(['<', '.', '#']) {
                    for choice in choices.split('|') {
                        assert!(
                            has(&format!("{verbs} {choice}")) || has(choice),
                            "{verbs} {choice} is not in the guide"
                        );
                    }
                }
                // A film's settings.
                for word in takes
                    .split(' ')
                    .filter(|w| verbs == "movie" && w.contains('='))
                {
                    let key = word.split('=').next().unwrap().trim_start_matches('[');
                    let written = format!("{key}=");
                    assert!(key == "key" || GUIDE.contains(&written), "{written}");
                }
            }
        }
    }

    /// A pocket as data: haem A of 4HHB is held by His 87 and lies by His 58.
    #[gpui::test]
    fn a_binding_site_is_described(cx: &mut TestAppContext) {
        let mut desk = Desk::new(cx);
        let file = desk.path("4hhb.pdb.gz");
        let (failed, said) = desk.run(cx, &[&format!("open {file}"), "site HEM"]);
        assert!(!failed, "{said}");
        let site = desk.describe(cx)["binding_site"].clone();
        assert_eq!(site["ligand"], "A HEM 142");
        let residues = site["residues"].as_array().unwrap();
        for r in ["A HIS 58", "A HIS 87"] {
            assert!(residues.contains(&json!(r)), "{site}");
        }
        let contacts = site["contacts"].as_array().unwrap();
        let iron = contacts.iter().find(|c| c["kind"] == "metal contact");
        let iron = iron.unwrap();
        assert_eq!(
            (&iron["ligand_atom"], &iron["residue"], &iron["atom"]),
            (&json!("FE"), &json!("A HIS 87"), &json!("NE2"))
        );
        assert!((iron["distance"].as_f64().unwrap() - 2.14).abs() < 0.01);
    }

    #[gpui::test]
    fn what_is_cancelled_is_not_waited_for_or_answered(cx: &mut TestAppContext) {
        let mut desk = Desk::new(cx);
        let viewer = desk.window.update(cx, |w, _, _| w.active()).unwrap();
        // Something slow, that a command has to wait for.
        viewer.update(cx, |v, _| v.busy = Some("Fetching".into()));
        let id = desk.start("run_command", json!({ "commands": ["spin"] }));
        let told = |desk: &Desk| {
            let all = desk.out.messages();
            all.iter().any(|m| m["params"]["message"] == "Fetching")
        };
        desk.until(cx, |_| told(&desk));
        desk.write(
            json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": { "requestId": id } }),
        );
        // Another gets its turn, though the first could still not go on.
        let _ = desk.describe(cx);
        viewer.update(cx, |v, _| v.busy = None);
        let (failed, said) = desk.run(cx, &["stop"]);
        assert!(!failed, "{said}");
        assert!(desk.result(id).is_none());
        assert!(viewer.read_with(cx, |v, _| v.turning.is_none()));
    }

    #[gpui::test]
    fn a_window_that_has_closed_is_not_driven(cx: &mut TestAppContext) {
        let mut desk = Desk::new(cx);
        assert_eq!(desk.describe(cx)["tab"], 1);
        // As on a Mac, where the app goes on without it.
        desk.window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        let (failed, said, _) = desk.call(cx, "describe", json!({}));
        assert!(failed && said.contains("No profold window"), "{said}");
        let (failed, said) = desk.run(cx, &["reset"]);
        assert!(failed && said.contains("one is open"), "{said}");
    }

    #[test]
    fn paths_are_taken_from_where_the_asker_is() {
        let dir = Scratch::new();
        std::fs::write(dir.0.join("a.pdb"), "").unwrap();
        let here = Some(dir.0.as_path());
        let at = |n: &str| dir.0.join(n);
        let is = |line: &str, whole: String, writes: Option<PathBuf>| {
            assert_eq!(resolved(line, here), (whole, writes));
        };
        is(
            "open a.pdb",
            format!("open {}", at("a.pdb").display()),
            None,
        );
        is("open 4HHB", "open 4HHB".into(), None);
        is(
            "overlay a.pdb by structure chain A on B",
            format!(
                "overlay {} by structure chain A on B",
                at("a.pdb").display()
            ),
            None,
        );
        is(
            "save b c.png",
            format!("save {}", at("b c.png").display()),
            Some(at("b c.png")),
        );
        is(
            "movie turn.mp4 turn=360",
            format!("movie \"{}\" turn=360", at("turn.mp4").display()),
            Some(at("turn.mp4")),
        );
        is("movie", "movie".into(), None);
    }

    #[test]
    fn numbers_are_written_with_the_digits_they_have() {
        let mut v = json!({ "a": [63.15f32, 0.1f64, 3], "b": f32::MIN_POSITIVE });
        tidy(&mut v);
        assert_eq!(v["a"].to_string(), "[63.15,0.1,3]");
        assert_eq!(v["b"].as_f64().unwrap() as f32, f32::MIN_POSITIVE);
    }

    #[test]
    fn what_is_left_out_of_a_long_list_is_from_between() {
        let all: Vec<usize> = (0..1000).collect();
        let few = some(&all);
        assert_eq!((few.len(), *few[0], *few[LISTED - 1]), (LISTED, 0, 999));
        assert!(few.windows(2).all(|w| w[0] < w[1]));
    }
}
