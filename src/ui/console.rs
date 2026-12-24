//! The console: commands typed, or read from a script, that do what the
//! buttons and menus do, so a figure can be made again the same way.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context as _, Result};
use gpui::Context;

use super::{residue_pick, spread, Layer, Target, Turn, Viewer};
use crate::align::Method;
use crate::formats::write;
use crate::measure::{self, Measurement};
use crate::render::{self, Coloring, LayerStyle, Palette, Repr, Style};
use crate::select::Selection;
use crate::settings::write_whole;

/// What `help` lists: each command and what it takes.
pub const HELP: &[(&str, &str)] = &[
    ("open <id, name or path>", "open a structure, as the search field does"),
    ("overlay <id or path> [by sequence|structure] [chain <X> [on <Y>]]", "superimpose another structure onto this one: its chain X on this one's Y"),
    ("align [by] sequence|structure [chain <X> [on <Y>]]", "align the overlay shown another way, or by other chains"),
    ("show cartoon|tube|sticks|licorice|spheres|surface", "set the representation"),
    ("color chain|rainbow|plddt|bfactor|secondary|hydrophobic|charge|element", "set the colouring scheme"),
    ("color property [<name>] [<low> <high>]", "colour by a per-atom value from the file, such as c_pe or vx"),
    ("color pair [<#hex> <#hex>|auto]", "colour an overlay's two structures: this one, then the one laid over it"),
    ("color deviation", "colour an overlay by how far apart its paired residues lie, from 0 to 8 Å; grey has no pair"),
    ("palette <name>", "set the colour palette (Spectrum, Viridis, Magma, …)"),
    ("style illustrative|flat|soft|studio", "set the rendering style"),
    ("sticks|spheres|hide <selection>", "apply a representation to a selection"),
    ("clear", "clear all selections"),
    ("layout", "move the panel under the view, phone-shaped, or back beside it"),
    ("distance|angle|dihedral <sel>, <sel>, …", "measure between the first atom of each"),
    ("focus <selection>", "centre the view on a selection"),
    ("site <ligand>", "show a ligand's binding site"),
    ("assembly <n>|deposited", "show an assembly, or what was deposited"),
    ("turn x|y <degrees>, zoom <factor>, reset", "move the camera"),
    ("spin, rock, stop", "toggle auto-rotation"),
    ("perspective on|off, slab on|off", "projection mode and clipping slab"),
    ("wrap, whole, unwrap, original", "put atoms in the cell, mend molecules cut by its walls, follow a trajectory through them, or undo"),
    ("replicate <a> <b> <c>", "repeat the cell, as in replicate 2 2 1"),
    ("analyse [rmsd|rg|rmsf|sasa|polar|secondary] [of <selection>], fit", "plot a measure over a trajectory, of the atoms chosen; fit its frames onto the first"),
    ("iso <level>|on|off|mesh|auto", "draw the volume's surface at a level, from a cube file or a map"),
    ("label [atoms] <selection> [\"text\"], label clear", "pin residue names, atom names or your own text to atoms"),
    ("trace on|off", "ray trace the still view and saved images: shadows and ambient occlusion"),
    ("water on|off, hydrogens on|off", "toggle display"),
    ("carbons on|off", "colour only carbons by the scheme, every other element by its own"),
    ("frame <n>, play", "step a trajectory"),
    ("save <file.png|.pdb|.cif|.profold>", "save to file without prompting"),
    (
        "movie [<file.mp4|.gif|.webm|.mov|folder> key=value …]",
        "open the film dialog, or make a film: frames=first:last:every fps= seconds= turn=° rock=° axis=x|y|z smooth= pingpong size=1080p|4k|WxH aa= quality= bg=theme|transparent|#hex counter time dt=2fs scalebar legend=corner legend-title=\"…\" legend-size= legend-box caption=\"…\" caption-at=top|bottom-right|… caption-size=small|large ink=auto|#hex recorded scene=<file.scene>",
    ),
    ("record, record stop", "record a camera path, for movie … recorded"),
    ("run <script>", "run commands from a script file, one per line"),
    ("scene [<file.scene>|play|pause|stop|at <seconds>]", "write a scene, a script of what the camera does and what is shown, or play one; movie <file> scene=<file.scene> films it"),
    ("mcp on|off", "let Claude and other MCP clients on this computer drive profold, or stop them"),
    ("undo, redo, help", ""),
];

/// How an overlay is to be aligned, as the console has it: `by structure
/// chain A on B`, any part of it left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct How {
    method: Option<Method>,
    /// Of the structure laid over, and of the one under it. `auto` is none.
    chains: [Option<String>; 2],
}

impl How {
    /// All of `words`, or nothing.
    fn parse(words: &[&str]) -> Option<How> {
        let is = |w: &str, what: &str| w.eq_ignore_ascii_case(what);
        let chain = |w: &str| (!is(w, "auto")).then(|| w.to_string());
        let mut how = How::default();
        let mut rest = words;
        if let [by, method, after @ ..] = rest {
            if is(by, "by") {
                how.method = Some(match method.to_ascii_lowercase().as_str() {
                    "sequence" => Method::Sequence,
                    "structure" | "shape" => Method::Structure,
                    _ => return None,
                });
                rest = after;
            }
        }
        match rest {
            [] => {}
            // No chain has a longer name; a longer word is a search's.
            [_, names @ ..] if names.iter().any(|n| n.len() > 4) => return None,
            [c, over] if is(c, "chain") => how.chains[0] = chain(over),
            [c, over, on, under] if is(c, "chain") && is(on, "on") => {
                how.chains = [chain(over), chain(under)];
            }
            _ => return None,
        }
        Some(how)
    }
}

/// What to overlay, and how: the longest ending that reads as `How`, off
/// the end of the name or path it follows.
pub(super) fn overlay_words(text: &str) -> (&str, How) {
    text.match_indices(char::is_whitespace)
        .find_map(|(at, _)| {
            let words: Vec<&str> = text[at..].split_whitespace().collect();
            let name = text[..at].trim();
            (!words.is_empty() && !name.is_empty())
                .then(|| How::parse(&words))
                .flatten()
                .map(|how| (name, how))
        })
        .unwrap_or((text, How::default()))
}

fn on_off(arg: &str) -> Result<bool> {
    match arg.trim() {
        "on" | "yes" | "true" | "1" | "" => Ok(true),
        "off" | "no" | "false" | "0" => Ok(false),
        other => bail!("\"{other}\" is neither on nor off"),
    }
}

impl Viewer {
    /// Run one command. What it says back, or what went wrong.
    pub(super) fn run_command(&mut self, line: &str, cx: &mut Context<Self>) -> Result<String> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return Ok(String::new());
        }
        let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        let verb = verb.to_ascii_lowercase();
        // Whatever is asked for, it is asked of the view as it is now.
        if !matches!(verb.as_str(), "scene" | "help" | "?") {
            self.pause_scene();
        }
        let need = |what: &str| -> Result<()> {
            if rest.is_empty() {
                bail!("{verb} requires {what}");
            }
            Ok(())
        };
        let shown = || -> Result<Arc<crate::protein::Structure>> {
            self.structure
                .clone()
                .ok_or_else(|| anyhow!("nothing is open"))
        };
        Ok(match verb.as_str() {
            "layout" => {
                cx.dispatch_action(&crate::ui::workspace::ToggleLayout);
                "the panel moved".into()
            }
            "help" | "?" => HELP.iter().map(|(c, _)| *c).collect::<Vec<_>>().join(" · "),
            "open" | "load" | "fetch" => {
                need("a structure to open")?;
                self.free_to_open()?;
                let path = PathBuf::from(rest);
                if path.is_file() {
                    self.open_path(path, cx);
                } else {
                    self.open(rest, cx);
                }
                format!("opening {rest}")
            }
            "overlay" => {
                need("a structure to superimpose")?;
                shown()?;
                self.free_to_open()?;
                // A file is taken by its whole name, whatever words are in it.
                let (rest, how) = match PathBuf::from(rest).is_file() {
                    true => (rest, How::default()),
                    false => overlay_words(rest),
                };
                if let Some(m) = how.method {
                    self.overlay_by = m;
                }
                self.overlay_chains = how.chains;
                self.overlay_next = true;
                let path = PathBuf::from(rest);
                if path.is_file() {
                    self.open_path(path, cx);
                } else {
                    self.open(rest, cx);
                }
                format!("laying {rest} over")
            }
            "align" => {
                need("sequence or structure, as in align by structure chain A on B")?;
                let words: Vec<&str> = rest.split_whitespace().collect();
                let how = match words[0].to_ascii_lowercase().as_str() {
                    "by" | "chain" => How::parse(&words),
                    _ => How::parse(&[&["by"], &words[..]].concat()),
                }
                .ok_or_else(|| {
                    anyhow!(
                        "align takes a method and chains, as in align by structure chain A on B"
                    )
                })?;
                let was = self.overlay_by;
                self.overlay_by = how.method.unwrap_or(was);
                if let Err(e) = self.realign_named(&how.chains, cx) {
                    self.overlay_by = was;
                    return Err(e);
                }
                format!("aligning by {}", self.overlay_by.label())
            }
            "show" | "as" => {
                let repr = match rest.to_ascii_lowercase().as_str() {
                    "cartoon" | "ribbon" => Repr::Cartoon,
                    "tube" | "trace" => Repr::Tube,
                    "sticks" | "ballandstick" | "ball&stick" | "balls" => Repr::BallAndStick,
                    "licorice" => Repr::Licorice,
                    "spheres" | "spacefill" | "cpk" => Repr::Spacefill,
                    "surface" => Repr::Surface,
                    other => bail!("\"{other}\" is not a known representation"),
                };
                let s = shown()?;
                if repr.needs_polymer() && !s.has_polymer() {
                    bail!("{} needs a backbone", repr.label());
                }
                self.set_repr(repr, cx);
                format!("drawn as {}", repr.label())
            }
            "color" | "colour"
                if rest
                    .split_whitespace()
                    .next()
                    .is_some_and(|w| w.eq_ignore_ascii_case("property")) =>
            {
                // color property [name] [low high]
                let s = shown()?;
                if s.props.is_empty() {
                    bail!("this file has no per-atom properties");
                }
                let words: Vec<&str> = rest.split_whitespace().skip(1).collect();
                let (index, numbers) = match words.first() {
                    Some(w) if w.parse::<f32>().is_err() => {
                        let names = s
                            .props
                            .iter()
                            .map(|p| p.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        (
                            s.prop(w)
                                .ok_or_else(|| anyhow!("no property {w}; there are {names}"))?,
                            &words[1..],
                        )
                    }
                    _ => (s.prop_color.map_or(0, |p| p.index), &words[..]),
                };
                let range = match numbers {
                    [] => None,
                    [lo, hi] => Some((
                        lo.parse::<f32>().context("low end")?,
                        hi.parse::<f32>().context("high end")?,
                    )),
                    _ => bail!("color property takes a name, then a low and a high value"),
                };
                let name = s.props[index].name.clone();
                self.colour_by_property(index, range, cx);
                format!("coloured by {name}")
            }
            "color" | "colour"
                if rest
                    .split_whitespace()
                    .next()
                    .is_some_and(|w| w.eq_ignore_ascii_case("pair")) =>
            {
                shown()?;
                let words: Vec<&str> = rest.split_whitespace().skip(1).collect();
                let hex = |w: &str| {
                    crate::settings::parse_hex(w)
                        .ok_or_else(|| anyhow!("\"{w}\" is not a colour like #336699"))
                };
                let colors = match words[..] {
                    [] => None,
                    ["auto"] => Some([None, None]),
                    [a, b] => Some([Some(hex(a)?), Some(hex(b)?)]),
                    _ => bail!("color pair takes two colours, or auto for the palette's"),
                };
                if !self.color_pair(colors, cx) {
                    bail!("nothing is overlaid; overlay <id or path> comes first");
                }
                "coloured by structure".into()
            }
            "color" | "colour" => {
                let want = rest.to_ascii_lowercase();
                let coloring = match want.as_str() {
                    "chain" | "chains" | "molecule" => Coloring::Chain,
                    "rainbow" => Coloring::Rainbow,
                    "plddt" | "confidence" => Coloring::Confidence,
                    "bfactor" | "b-factor" | "b" => Coloring::BFactor,
                    "secondary" | "ss" | "structure" => Coloring::Structure,
                    "hydrophobic" | "hydrophobicity" => Coloring::Hydrophobic,
                    "charge" | "electrostatic" | "electrostatics" => Coloring::Charge,
                    "amino" | "aminoacid" | "amino acid" | "residue" | "residues" => {
                        Coloring::Residue
                    }
                    "element" | "elements" | "atom" => Coloring::Element,
                    "deviation" => {
                        if self.compare.is_none() {
                            bail!("nothing is overlaid; overlay <id or path> comes first");
                        }
                        Coloring::Deviation
                    }
                    _ => {
                        // A palette's name colours by it too.
                        return self.run_command(&format!("palette {rest}"), cx);
                    }
                };
                shown()?;
                self.coloring = coloring;
                self.rebuild(cx);
                format!("coloured by {}", coloring.label())
            }
            "palette" => {
                let p = Palette::ALL
                    .into_iter()
                    .find(|p| p.label().eq_ignore_ascii_case(rest))
                    .ok_or_else(|| anyhow!("\"{rest}\" is not a palette"))?;
                self.palette = p;
                self.rebuild(cx);
                format!("in {}", p.label())
            }
            "style" | "look" => {
                let st = Style::ALL
                    .into_iter()
                    .find(|st| st.label().eq_ignore_ascii_case(rest))
                    .ok_or_else(|| anyhow!("\"{rest}\" is not a style"))?;
                self.set_style(st, cx);
                format!("in the {} style", st.label())
            }
            "sticks" | "spheres" | "hide" | "select" => {
                need("a selection")?;
                shown()?;
                let selection = Selection::parse(rest)?;
                let style = match verb.as_str() {
                    "spheres" => LayerStyle::Spheres,
                    "hide" => LayerStyle::Hidden,
                    _ => LayerStyle::Sticks,
                };
                let n = selection
                    .atoms(self.structure.as_ref().unwrap())
                    .iter()
                    .filter(|a| **a)
                    .count();
                self.layers.push(Layer {
                    selection,
                    atoms: Arc::new(Vec::new()),
                    style,
                    color: None,
                });
                self.rebuild(cx);
                format!("{n} atoms as {}", style.label().to_lowercase())
            }
            "clear" => {
                self.layers.clear();
                self.measurements.clear();
                self.rebuild(cx);
                "selections and measurements cleared".into()
            }
            "distance" | "angle" | "dihedral" => {
                let kind = match verb.as_str() {
                    "distance" => measure::Kind::Distance,
                    "angle" => measure::Kind::Angle,
                    _ => measure::Kind::Dihedral,
                };
                let s = shown()?;
                let parts: Vec<&str> = rest
                    .split([',', ';'])
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .collect();
                if parts.len() != kind.atoms() {
                    bail!(
                        "{verb} requires {} comma-separated selections",
                        kind.atoms()
                    );
                }
                let atoms: Vec<usize> = parts
                    .iter()
                    .map(|p| {
                        let mask = Selection::parse(p)?.atoms(&s);
                        mask.iter()
                            .position(|a| *a)
                            .ok_or_else(|| anyhow!("\"{p}\" matches no atoms"))
                    })
                    .collect::<Result<_>>()?;
                let m = Measurement {
                    kind,
                    which: 0,
                    atoms,
                };
                let value = m.value(&s).map(|v| kind.format(v)).unwrap_or_default();
                self.measurements.push(m);
                self.compose(cx);
                format!("{verb} {value}")
            }
            "focus" | "zoomto" | "center" | "centre" => {
                need("a selection")?;
                let s = shown()?;
                let mask = Selection::parse(rest)?.atoms(&s);
                let points: Vec<[f32; 3]> = (0..s.atoms.len())
                    .filter(|&i| mask[i])
                    .map(|i| s.atoms[i].pos)
                    .collect();
                if points.is_empty() {
                    bail!("\"{rest}\" matches no atoms");
                }
                let (centre, reach) = spread(points.iter().copied());
                self.fly_to(centre, self.focus_extent(reach, 8.0), None, cx);
                format!("{} atoms in view", points.len())
            }
            "site" => {
                need("a ligand's name")?;
                let s = shown()?;
                if s.copies(&rest.to_uppercase()).is_empty() {
                    bail!("there is no ligand called {rest}");
                }
                self.next_site(&rest.to_uppercase(), cx);
                format!("the site of {}", rest.to_uppercase())
            }
            "assembly" => {
                let k = match rest {
                    "" | "deposited" | "none" | "0" => None,
                    n => Some(
                        n.parse::<usize>()
                            .context("assembly requires a number")?
                            .checked_sub(1)
                            .ok_or_else(|| anyhow!("assemblies count from 1"))?,
                    ),
                };
                let base = self
                    .deposited
                    .clone()
                    .or_else(|| self.structure.clone())
                    .ok_or_else(|| anyhow!("nothing is open"))?;
                if let Some(k) = k {
                    if k >= base.assemblies.len() {
                        bail!("there are {} assemblies", base.assemblies.len());
                    }
                }
                self.show_assembly(k, cx);
                match k {
                    Some(k) => format!("assembly {}", k + 1),
                    None => "as deposited".into(),
                }
            }
            "turn" | "rotate" => {
                let mut it = rest.split_whitespace();
                let (axis, deg) = (
                    it.next().unwrap_or(""),
                    it.next().and_then(|d| d.parse::<f32>().ok()),
                );
                let Some(deg) = deg else {
                    bail!("turn requires an axis and an angle in degrees, as in \"turn y 90\"")
                };
                let r = deg.to_radians();
                match axis {
                    "y" => self.camera.rotate(r, 0.0),
                    "x" => self.camera.rotate(0.0, r),
                    _ => bail!("turn about x or y"),
                }
                cx.notify();
                format!("turned {deg}° about {axis}")
            }
            "zoom" => {
                let f: f32 = rest.parse().context("zoom requires a factor")?;
                self.camera.zoom = (self.camera.zoom * f).clamp(0.12, 24.0);
                cx.notify();
                format!("zoom {:.2}×", self.camera.zoom)
            }
            "reset" => {
                self.reset_view(cx);
                "view reset".into()
            }
            "spin" => {
                self.toggle_turn(Turn::Spin, cx);
                "spinning".into()
            }
            "rock" => {
                self.toggle_turn(Turn::Rock, cx);
                "rocking".into()
            }
            "stop" => {
                self.halt();
                self.stop_playing();
                cx.notify();
                "stopped".into()
            }
            "perspective" => {
                self.camera.perspective = on_off(rest)?;
                cx.notify();
                format!(
                    "perspective {}",
                    if self.camera.perspective { "on" } else { "off" }
                )
            }
            "wrap" => self.periodic(crate::ui::app::Periodic::Wrap, cx)?,
            "whole" => self.periodic(crate::ui::app::Periodic::Whole, cx)?,
            "unwrap" => self.periodic(crate::ui::app::Periodic::InTime, cx)?,
            "original" => self.periodic(crate::ui::app::Periodic::Original, cx)?,
            "fit" => self.periodic(crate::ui::app::Periodic::Fit, cx)?,
            "label" | "labels" => {
                shown()?;
                if matches!(rest, "clear" | "off" | "none") {
                    let n = self.labels.len();
                    self.labels.clear();
                    cx.notify();
                    return Ok(format!("{n} labels taken off"));
                }
                need("a selection, as in label resi 10-20, label atoms name CA, or label ligand \"the drug\"")?;
                // A quoted end is the label's own text.
                let (rest, text) = match rest.split_once('"') {
                    Some((sel, quoted)) => {
                        (sel.trim(), Some(quoted.trim_end_matches('"').to_string()))
                    }
                    None => (rest, None),
                };
                let (atoms, rest) = match rest.strip_prefix("atoms ") {
                    Some(r) => (true, r.trim()),
                    None => (false, rest),
                };
                let selection = Selection::parse(rest)?;
                let n = self.add_labels(&selection, atoms, text, cx);
                format!("{n} labels added")
            }
            "analyse" | "analyze" | "analysis" => {
                // analyse [measure] [of <selection>]
                if shown()?.frame_count() < 2 {
                    bail!("there is one frame");
                }
                use crate::analysis::Measure;
                let (first, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                let named = Measure::ALL.into_iter().find(|m| {
                    let w = first.to_ascii_lowercase();
                    m.label().to_ascii_lowercase().starts_with(&w) && !w.is_empty()
                });
                let selection = match named {
                    Some(_) => after.trim(),
                    None => rest,
                };
                let selection = selection.strip_prefix("of ").unwrap_or(selection).trim();
                if !selection.is_empty() {
                    Selection::parse(selection)?;
                    self.analysis_custom = Some(selection.to_string());
                }
                self.analysis_open = true;
                match named.or(self.analysis_pick) {
                    Some(m) => {
                        self.start_measure(m, cx);
                        format!("working out {}; it is in the panel", m.label())
                    }
                    None => {
                        cx.notify();
                        "the analysis is open in the panel; pick a measure".into()
                    }
                }
            }
            "replicate" => {
                let n: Vec<usize> = rest
                    .split([' ', 'x', '×'])
                    .filter(|w| !w.is_empty())
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .context("replicate takes three counts, as in replicate 2 2 1")?;
                let n = match n[..] {
                    [k] => [k; 3],
                    [a, b, c] => [a, b, c],
                    _ => bail!("replicate takes three counts, as in replicate 2 2 1"),
                };
                self.periodic(crate::ui::app::Periodic::Replicate(n), cx)?
            }
            "iso" | "isosurface" => {
                let s = shown()?;
                let volume = s
                    .volume
                    .clone()
                    .ok_or_else(|| anyhow!("there is no volume; open a cube file or a map"))?;
                let mut iso = self.iso;
                match rest {
                    "" | "on" | "show" | "solid" | "surface" => {
                        (iso.shown, iso.mesh) = (true, false)
                    }
                    "mesh" | "wire" => (iso.shown, iso.mesh) = (true, true),
                    "off" | "hide" => iso.shown = false,
                    "auto" | "default" => iso.level = volume.default_level(),
                    level => {
                        iso.level = level.parse().with_context(|| {
                            format!("iso takes a level, on, off, mesh or auto, not {level}")
                        })?;
                        iso.shown = true;
                    }
                }
                self.set_iso(iso, cx);
                if iso.shown {
                    format!(
                        "isosurface at {}{}",
                        crate::ui::app::figure(iso.level),
                        if iso.mesh { " as a mesh" } else { "" }
                    )
                } else {
                    "isosurface hidden".into()
                }
            }
            "trace" | "raytrace" => {
                self.traced = on_off(rest)?;
                cx.notify();
                format!("ray tracing {}", if self.traced { "on" } else { "off" })
            }
            "slab" => {
                if on_off(rest)? != self.camera.slab.is_some() {
                    self.toggle_slab(cx);
                }
                format!(
                    "slab {}",
                    if self.camera.slab.is_some() {
                        "on"
                    } else {
                        "off"
                    }
                )
            }
            "carbons" => {
                self.appearance.carbons_only = on_off(rest)?;
                self.rebuild(cx);
                format!(
                    "{} by the scheme",
                    if self.appearance.carbons_only {
                        "only carbons"
                    } else {
                        "every atom"
                    }
                )
            }
            "water" => {
                self.appearance.hide_solvent = !on_off(rest)?;
                self.rebuild(cx);
                format!(
                    "water {}",
                    if self.appearance.hide_solvent {
                        "hidden"
                    } else {
                        "shown"
                    }
                )
            }
            "hydrogens" | "hydrogen" => {
                let on = on_off(rest)?;
                let h = render::Species::Element(1);
                let look = self.appearance.get(&h);
                self.appearance.set(
                    h,
                    render::Look {
                        size: if on { 1.0 } else { 0.0 },
                        ..look
                    },
                );
                self.rebuild(cx);
                format!("hydrogens {}", if on { "shown" } else { "hidden" })
            }
            "frame" => {
                let n: usize = rest.parse().context("frame requires a number")?;
                let count = self.frame_count();
                if n == 0 || n > count {
                    bail!("there are {count} frames");
                }
                self.set_frame(n - 1, cx);
                format!("frame {n} of {count}")
            }
            "play" => {
                if !self.playing {
                    self.toggle_play(cx);
                }
                "playing".into()
            }
            "pause" => {
                self.stop_playing();
                cx.notify();
                "paused".into()
            }
            "save" | "write" => {
                need("a file to write")?;
                let path = Path::new(rest);
                let ext = path
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                let s = shown()?;
                let mut without = String::new();
                match ext.as_str() {
                    "pdb" => write_whole(path, write::pdb(&s, |_| true)?.as_bytes())?,
                    "cif" | "mmcif" => write_whole(path, write::mmcif(&s, |_| true).as_bytes())?,
                    "profold" => {
                        self.end_scene(cx);
                        write_whole(path, self.session_json().unwrap_or_default().as_bytes())?;
                        if let Some(left) = self.session_leaves() {
                            without = format!(", without {left}");
                        }
                    }
                    "png" => {
                        let shown = self.cache.borrow().size;
                        let (w, h) = (shown.0.max(640), shown.1.max(480));
                        let camera = self.camera.resized(shown, (w, h));
                        let frame = if self.traced {
                            crate::trace::render(
                                &self.scene,
                                &camera,
                                w,
                                h,
                                crate::theme::view(),
                                self.style,
                                &Default::default(),
                            )
                            .expect("not cancelled")
                        } else {
                            render::render(
                                &self.scene,
                                &camera,
                                w,
                                h,
                                crate::theme::view(),
                                self.style,
                            )
                        };
                        let mut rgba = frame.bgra;
                        for p in rgba.chunks_exact_mut(4) {
                            p.swap(0, 2);
                        }
                        image::save_buffer(
                            path,
                            &rgba,
                            w as u32,
                            h as u32,
                            image::ColorType::Rgba8,
                        )?;
                    }
                    other => bail!("save writes .png, .pdb, .cif or .profold, not .{other}"),
                }
                format!("saved {}{without}", path.display())
            }
            "movie" | "film" => self.movie_command(rest, cx)?,
            "record" => match rest {
                "" | "start" | "on" => {
                    if self.recording() {
                        bail!("already recording; record stop ends it");
                    }
                    self.start_recording(cx);
                    "recording; record stop ends it".into()
                }
                "stop" | "off" | "end" => match self.stop_recording(cx) {
                    Some(t) => {
                        format!("recorded {t:.1} s; movie <file> recorded makes a film of it")
                    }
                    None => bail!("nothing is being recorded"),
                },
                other => bail!("record takes start or stop, not {other}"),
            },
            "run" | "source" | "@" => {
                need("a script")?;
                let text = std::fs::read_to_string(rest)
                    .with_context(|| format!("could not read {rest}"))?;
                let lines: Vec<String> = text.lines().map(str::to_string).collect();
                self.run_script(lines, cx);
                format!("ran {rest}")
            }
            "scene" => self.scene_command(rest, cx)?,
            "mcp" => {
                let dir = crate::link::dir().ok_or_else(|| anyhow!("there is no home folder"))?;
                if !rest.is_empty() {
                    crate::link::switch(&dir, on_off(rest)?)?;
                    crate::link::refresh();
                }
                if crate::link::enabled(&dir) {
                    "on: Claude and other MCP clients on this computer can drive profold".into()
                } else {
                    "off: nothing is listening".into()
                }
            }
            "undo" => {
                self.undo(false, cx);
                "undone".into()
            }
            "redo" => {
                self.undo(true, cx);
                "redone".into()
            }
            "pick" => {
                let s = shown()?;
                let mask = Selection::parse(rest)?.atoms(&s);
                let atom = mask
                    .iter()
                    .position(|a| *a)
                    .ok_or_else(|| anyhow!("\"{rest}\" matches no atoms"))?;
                let target = residue_pick(&s, s.atoms[atom].residue as usize)
                    .map(|picked| Target { which: 0, picked });
                self.select(target, cx);
                "picked".into()
            }
            other => bail!("\"{other}\" is not a known command; type help for a list"),
        })
    }

    /// An error while something else is still on its way.
    fn free_to_open(&self) -> Result<()> {
        if self.busy.is_some() {
            bail!("something is still being opened; wait for it, or use a new tab");
        }
        Ok(())
    }

    /// Run lines one after another. Opening something waits: the lines after
    /// it run once it is open.
    pub(super) fn run_script(&mut self, lines: Vec<String>, cx: &mut Context<Self>) {
        let mut lines = lines.into_iter();
        while let Some(line) = lines.next() {
            let result = self.run_command(&line, cx);
            self.say(&line, result);
            // Whatever comes after an open waits for what it opens, and after
            // an overlay, for it to be aligned.
            if self.busy.is_some() || self.aligning.is_some() {
                self.script = lines.collect();
                return;
            }
        }
    }

    /// Put a command and what came of it in the console's log.
    pub(super) fn say(&mut self, line: &str, result: Result<String>) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return;
        }
        let (ok, text) = match result {
            Ok(t) => (true, t),
            Err(e) => (false, format!("{e:#}")),
        };
        self.console_log.push((ok, format!("{line}  →  {text}")));
        let len = self.console_log.len();
        if len > 50 {
            self.console_log.drain(..len - 50);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_overlay_says_how_it_is_aligned() {
        let how = |method, over: Option<&str>, under: Option<&str>| How {
            method,
            chains: [over.map(str::to_string), under.map(str::to_string)],
        };
        assert_eq!(overlay_words("1MBN"), ("1MBN", How::default()));
        assert_eq!(
            overlay_words("1MBN by structure"),
            ("1MBN", how(Some(Method::Structure), None, None))
        );
        assert_eq!(
            overlay_words("my file.pdb by sequence chain A on b"),
            (
                "my file.pdb",
                how(Some(Method::Sequence), Some("A"), Some("b"))
            )
        );
        assert_eq!(
            overlay_words("4HHB chain auto on B"),
            ("4HHB", how(None, None, Some("B")))
        );
        // Words that only look like it stay in the name.
        for name in [
            "protein by design",
            "heavy chain",
            "heavy chain ferritin",
            "by structure",
        ] {
            assert_eq!(overlay_words(name), (name, How::default()));
        }
    }
}
