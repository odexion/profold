//! A session: the structure on screen and how it is shown, in one file that
//! opens again as it was left.
//!
//! The structure goes in whole, written as mmCIF, so a session still opens
//! once the file it came from has moved, and an assembly or a download
//! comes back without the network. Around it: the camera, the style and
//! colours, each chain's and ligand's own colour, the measurements, what is
//! picked out, and the binding site looked into. What mmCIF has no room for,
//! the atom types, properties and bonds, the cell as it lies and a predicted
//! model's errors, goes beside it. A trajectory is kept at the frame shown,
//! and a map and an overlay are not kept; the menu says so.

use std::sync::Arc;

use anyhow::{anyhow, bail, Context as _, Result};
use gpui::Context;
use serde_json::{json, Value};

use super::{Target, Viewer};
use crate::formats::{self, write, Format};
use crate::measure::{self, Measurement};
use crate::protein::{Cell, LigandPaint, Pae, Property, PropertyColor, Source, Ss, Structure};
use crate::render::{Camera, Coloring, Haze, LayerStyle, Palette, Picked, Repr, Style};

/// The extension a session goes by.
pub const EXTENSION: &str = "profold";

const VERSION: u64 = 1;

fn rgb(c: [f32; 3]) -> Value {
    json!(c)
}

fn read_rgb(v: &Value) -> Option<[f32; 3]> {
    let a = v.as_array()?;
    Some([
        a.first()?.as_f64()? as f32,
        a.get(1)?.as_f64()? as f32,
        a.get(2)?.as_f64()? as f32,
    ])
}

fn floats<const N: usize>(v: &Value) -> Option<[f32; N]> {
    let a = v.as_array()?;
    let mut out = [0.0; N];
    for (i, x) in out.iter_mut().enumerate() {
        *x = a.get(i)?.as_f64()? as f32;
    }
    Some(out)
}

fn haze(v: &Value) -> Option<Haze> {
    floats::<3>(v).map(|[from, to, strength]| Haze { from, to, strength })
}

/// What no earlier session has is off.
fn near(v: &Value) -> f32 {
    v.as_f64().map_or(0.0, |n| n.max(0.0) as f32)
}

/// Many numbers in one string, which the file, laid out to be read, would
/// otherwise give a line each.
fn pack<T: std::fmt::Display>(values: impl Iterator<Item = T>) -> Value {
    use std::fmt::Write;
    let mut out = String::new();
    for v in values {
        let _ = write!(out, "{}{v}", if out.is_empty() { "" } else { " " });
    }
    Value::String(out)
}

/// The numbers `pack` packed, if there are `n` of them.
fn unpack<T: std::str::FromStr>(v: &Value, n: usize) -> Option<Vec<T>> {
    let out: Vec<T> = v
        .as_str()?
        .split_ascii_whitespace()
        .map(|x| x.parse().ok())
        .collect::<Option<_>>()?;
    (out.len() == n).then_some(out)
}

/// What a structure has that its mmCIF does not say, or not exactly.
fn beyond_mmcif(s: &Structure) -> Value {
    json!({
        "format": s.format,
        "positions": pack(s.atoms.iter().flat_map(|a| a.pos)),
        "cell": s.cell.map(|c| json!({ "origin": c.origin, "vectors": c.vectors })),
        "types": s.kinds,
        "type": pack(s.atoms.iter().map(|a| a.kind)),
        "unknown_radius": s.unknown_radius,
        "bonds": pack(s.bonds.iter().flatten()),
        "bonds_inferred": s.bonds_inferred,
        "secondary": s.residues.iter().map(|r| match r.ss {
            Ss::Helix => 'H',
            Ss::Sheet => 'E',
            Ss::Coil => '-',
        }).collect::<String>(),
        "properties": s.props.iter().map(|p| json!({
            "name": p.name,
            "values": pack(p.values.iter()),
        })).collect::<Vec<_>>(),
        "colored_by": s.prop_color.map(|c| json!({ "property": c.index, "range": c.range })),
        "pae": s.pae.as_ref().map(|p| json!({
            "n": p.n,
            "max": p.max,
            "values": pack(p.values.iter()),
        })),
    })
}

/// Put back what `beyond_mmcif` saved; what is not there, as in a session
/// of an earlier profold, stays as the mmCIF gives it.
fn restore_beyond(s: &mut Structure, v: &Value) {
    let n = s.atoms.len();
    if let Some(pos) = unpack::<f32>(&v["positions"], 3 * n) {
        for (a, p) in s.atoms.iter_mut().zip(pos.chunks_exact(3)) {
            a.pos = [p[0], p[1], p[2]];
        }
    }
    if let Some(cell) = v.get("cell") {
        let vectors = |v: &Value| {
            Some([
                floats::<3>(&v[0])?,
                floats::<3>(&v[1])?,
                floats::<3>(&v[2])?,
            ])
        };
        s.cell = floats::<3>(&cell["origin"])
            .zip(vectors(&cell["vectors"]))
            .map(|(origin, vectors)| Cell { origin, vectors });
    }
    let kinds: Vec<String> = v["types"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| Some(k.as_str()?.to_string()))
        .collect();
    if let Some(kind) = unpack::<u16>(&v["type"], n) {
        if !kinds.is_empty() && kind.iter().all(|&k| (k as usize) < kinds.len()) {
            s.kinds = kinds;
            for (a, k) in s.atoms.iter_mut().zip(kind) {
                a.kind = k;
            }
        }
    }
    if let Some(ss) = v["secondary"]
        .as_str()
        .filter(|ss| ss.len() == s.residues.len())
    {
        for (r, c) in s.residues.iter_mut().zip(ss.chars()) {
            r.ss = match c {
                'H' => Ss::Helix,
                'E' => Ss::Sheet,
                _ => Ss::Coil,
            };
        }
    }
    if let Some(r) = v["unknown_radius"].as_f64().filter(|r| *r > 0.0) {
        s.unknown_radius = r as f32;
    }
    let ends = v["bonds"]
        .as_str()
        .map_or(0, |b| b.split_ascii_whitespace().count());
    if let (Some(ends), Some(inferred)) = (
        unpack::<u32>(&v["bonds"], ends),
        v["bonds_inferred"].as_bool(),
    ) {
        if ends.len() % 2 == 0 && ends.iter().all(|&i| (i as usize) < n) {
            s.bonds = ends.chunks_exact(2).map(|b| [b[0], b[1]]).collect();
            s.bonds_inferred = inferred;
        }
    }
    let props: Option<Vec<Property>> = v["properties"].as_array().and_then(|list| {
        list.iter()
            .map(|p| {
                Some(Property {
                    name: p["name"].as_str()?.to_string(),
                    values: unpack(&p["values"], n)?,
                    frames: Arc::default(),
                })
            })
            .collect()
    });
    if let Some(props) = props {
        s.props = props;
        let by = &v["colored_by"];
        s.prop_color = by["property"]
            .as_u64()
            .map(|i| i as usize)
            .filter(|&i| i < s.props.len())
            .map(|index| PropertyColor {
                index,
                range: floats::<2>(&by["range"]).map(|[lo, hi]| (lo, hi)),
            });
    }
    let pae = &v["pae"];
    if let (Some(side), Some(max)) = (pae["n"].as_u64(), pae["max"].as_f64()) {
        let side = side as usize;
        if let Some(values) = side
            .checked_mul(side)
            .and_then(|cells| unpack(&pae["values"], cells))
        {
            s.pae = Some(Arc::new(Pae {
                n: side,
                values,
                max: max as f32,
            }));
        }
    }
    // These are the formats' own names for themselves.
    if let Some(name) = v["format"].as_str() {
        s.format = formats::label_named(name);
    }
    s.forget_derived();
}

impl Viewer {
    /// What of the view a session leaves behind, to be said before it is
    /// saved.
    pub(super) fn session_leaves(&self) -> Option<String> {
        let s = self.structure.as_ref()?;
        let left: Vec<&str> = [
            (s.frame_count() > 1, "the other frames"),
            (s.volume.is_some(), "the map"),
            (self.compare.is_some(), "the overlay"),
        ]
        .into_iter()
        .filter_map(|(is, what)| is.then_some(what))
        .collect();
        match left.as_slice() {
            [] => None,
            [one] => Some(one.to_string()),
            [most @ .., last] => Some(format!("{} and {last}", most.join(", "))),
        }
    }

    /// The session as JSON, or `None` with nothing on screen.
    pub(super) fn session_json(&self) -> Option<String> {
        let s = self.structure.as_ref()?;
        let c = &self.camera;
        let o = c.orientation;
        let chains: Vec<Value> = s
            .chains
            .iter()
            .filter_map(|ch| Some(json!([ch.id, rgb(ch.color?)])))
            .collect();
        let ligands: Vec<Value> = s
            .ligand_paint
            .iter()
            .map(|(name, paint)| match paint {
                LigandPaint::Solid(c) => json!([name, "solid", rgb(*c)]),
                LigandPaint::Carbons(c) => json!([name, "carbons", rgb(*c)]),
            })
            .collect();
        let measurements: Vec<Value> = self
            .measurements
            .iter()
            .filter(|m| m.which == 0)
            .map(|m| json!({ "kind": m.kind.label(), "atoms": m.atoms }))
            .collect();
        let selected = self
            .selected
            .filter(|t| t.which == 0)
            .map(|t| json!({ "atom": t.picked.atom, "residue": t.picked.residue }));
        let value = json!({
            "profold": VERSION,
            "id": s.id,
            "source": s.source.label(),
            "origin": self.origin,
            "structure": write::mmcif(s, |_| true),
            "beyond_mmcif": beyond_mmcif(s),
            "labels": self.labels.iter().map(|l| json!([l.atom, l.text])).collect::<Vec<_>>(),
            "frame": (s.frame_count() > 1).then(|| [s.frame + 1, s.frame_count()]),
            "camera": {
                "orientation": [o[0][0], o[0][1], o[0][2], o[1][0], o[1][1], o[1][2], o[2][0], o[2][1], o[2][2]],
                "zoom": c.zoom,
                "pan": c.pan,
                "center": c.center,
                "radius": c.radius,
                "perspective": c.perspective,
                "slab": c.slab,
                "near": c.near,
                "haze": c.haze.map(|h| [h.from, h.to, h.strength]),
            },
            "repr": self.repr.label(),
            "coloring": self.coloring.label(),
            "style": self.style.label(),
            "palette": self.palette.label(),
            "standard_colors": self.standard_colors,
            "amino_palette": self.appearance.amino_palette,
            "carbons_only": self.appearance.carbons_only,
            "show_cell": self.show_cell,
            "chain_colors": chains,
            "ligand_paint": ligands,
            "measurements": measurements,
            "selected": selected,
            "site": self.site.as_ref().map(|site| site.ligand),
            "views": self.views.iter().map(|c| {
                let o = c.orientation;
                json!({
                    "orientation": [o[0][0], o[0][1], o[0][2], o[1][0], o[1][1], o[1][2], o[2][0], o[2][1], o[2][2]],
                    "zoom": c.zoom, "pan": c.pan, "center": c.center, "radius": c.radius,
                    "perspective": c.perspective, "slab": c.slab, "near": c.near,
                    "haze": c.haze.map(|h| [h.from, h.to, h.strength]),
                })
            }).collect::<Vec<_>>(),
            "layers": self.layers.iter().map(|l| json!({
                "select": l.selection.text(),
                "style": l.style.label(),
                "color": l.color,
            })).collect::<Vec<_>>(),
            "script": self.scenes.has_script().then_some(&self.scenes.text),
        });
        serde_json::to_string_pretty(&value).ok()
    }

    /// Open a session saved by `session_json`.
    pub(super) fn open_session(&mut self, text: &str, cx: &mut Context<Self>) -> Result<()> {
        let v: Value = serde_json::from_str(text).context("reading the session")?;
        if v.get("profold")
            .and_then(Value::as_u64)
            .is_none_or(|n| n > VERSION)
        {
            bail!("this session was saved by a newer profold");
        }
        let cif = v["structure"]
            .as_str()
            .ok_or_else(|| anyhow!("the session holds no structure"))?;
        let id = v["id"].as_str().unwrap_or("session").to_string();
        // Where it came from, so it still says so, and a predicted model's
        // B-factors are read as the confidence they are.
        let source = [
            Source::Pdb,
            Source::AlphaFold,
            Source::PubChem,
            Source::SimpleFold,
            Source::Sample,
        ]
        .into_iter()
        .find(|source| Some(source.label()) == v["source"].as_str())
        .unwrap_or(Source::File);
        let mut s: Structure = formats::parse(cif, Format::Cif, id, source)?;
        restore_beyond(&mut s, &v["beyond_mmcif"]);
        s.check_positions()?;
        if let Some([at, of]) = floats::<2>(&v["frame"]) {
            s.notes.push(format!(
                "The session was saved with frame {at} of {of} only."
            ));
        }
        for c in v["chain_colors"].as_array().into_iter().flatten() {
            if let (Some(id), Some(color)) = (c[0].as_str(), read_rgb(&c[1])) {
                if let Some(ch) = s.chains.iter_mut().find(|ch| ch.id == id) {
                    ch.color = Some(color);
                }
            }
        }
        for l in v["ligand_paint"].as_array().into_iter().flatten() {
            if let (Some(name), Some(kind), Some(color)) =
                (l[0].as_str(), l[1].as_str(), read_rgb(&l[2]))
            {
                let paint = if kind == "carbons" {
                    LigandPaint::Carbons(color)
                } else {
                    LigandPaint::Solid(color)
                };
                s.ligand_paint.insert(name.to_string(), paint);
            }
        }
        let atoms = s.atoms.len();

        self.show(s, cx);
        let pick = |list: &[&'static str], v: &Value| {
            v.as_str().and_then(|t| list.iter().position(|l| *l == t))
        };
        if let Some(i) = pick(&Repr::ALL.map(Repr::label), &v["repr"]) {
            self.repr = Repr::ALL[i];
        }
        if let Some(i) = pick(&Coloring::ALL.map(Coloring::label), &v["coloring"]) {
            self.coloring = Coloring::ALL[i];
        }
        if let Some(i) = pick(&Style::ALL.map(Style::label), &v["style"]) {
            self.style = Style::ALL[i];
        }
        if let Some(i) = pick(&Palette::ALL.map(Palette::label), &v["palette"]) {
            self.palette = Palette::ALL[i];
        }
        if let Some(b) = v["standard_colors"].as_bool() {
            self.standard_colors = b;
        }
        if let Some(b) = v["amino_palette"].as_bool() {
            self.appearance.amino_palette = b;
        }
        if let Some(b) = v["carbons_only"].as_bool() {
            self.appearance.carbons_only = b;
        }
        if let Some(b) = v["show_cell"].as_bool() {
            self.show_cell = b;
        }
        let cam = &v["camera"];
        if let (Some(o), Some(pan), Some(center)) = (
            floats::<9>(&cam["orientation"]),
            floats::<2>(&cam["pan"]),
            floats::<3>(&cam["center"]),
        ) {
            self.camera = Camera {
                orientation: [[o[0], o[1], o[2]], [o[3], o[4], o[5]], [o[6], o[7], o[8]]],
                zoom: cam["zoom"].as_f64().unwrap_or(1.0) as f32,
                pan,
                center,
                radius: cam["radius"].as_f64().unwrap_or(self.camera.radius as f64) as f32,
                perspective: cam["perspective"].as_bool().unwrap_or(false),
                slab: floats::<2>(&cam["slab"]),
                near: near(&cam["near"]),
                haze: haze(&cam["haze"]),
            };
        }
        let in_range = |i: &Value| i.as_u64().map(|i| i as usize).filter(|&i| i < atoms);
        self.measurements = v["measurements"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let kind = measure::Kind::ALL
                    .into_iter()
                    .find(|k| Some(k.label()) == m["kind"].as_str())?;
                let atoms: Vec<usize> = m["atoms"]
                    .as_array()?
                    .iter()
                    .map(in_range)
                    .collect::<Option<_>>()?;
                (atoms.len() == kind.atoms()).then_some(Measurement {
                    kind,
                    which: 0,
                    atoms,
                })
            })
            .collect();
        self.labels = v["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| {
                Some(super::Label {
                    atom: in_range(&l[0])? as u32,
                    text: l[1].as_str()?.to_string(),
                })
            })
            .collect();
        self.selected = in_range(&v["selected"]["atom"]).map(|atom| Target {
            which: 0,
            picked: Picked {
                atom,
                residue: v["selected"]["residue"].as_bool().unwrap_or(false),
                depth: 0.0,
            },
        });
        self.views = v["views"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let (o, pan, center) = (
                    floats::<9>(&c["orientation"])?,
                    floats::<2>(&c["pan"])?,
                    floats::<3>(&c["center"])?,
                );
                Some(Camera {
                    orientation: [[o[0], o[1], o[2]], [o[3], o[4], o[5]], [o[6], o[7], o[8]]],
                    zoom: c["zoom"].as_f64()? as f32,
                    pan,
                    center,
                    radius: c["radius"].as_f64()? as f32,
                    perspective: c["perspective"].as_bool().unwrap_or(false),
                    slab: floats::<2>(&c["slab"]),
                    near: near(&c["near"]),
                    haze: haze(&c["haze"]),
                })
            })
            .collect();
        for l in v["layers"].as_array().into_iter().flatten() {
            let Some(selection) = l["select"]
                .as_str()
                .and_then(|t| crate::select::Selection::parse(t).ok())
            else {
                continue;
            };
            let style = LayerStyle::ALL
                .into_iter()
                .find(|k| Some(k.label()) == l["style"].as_str())
                .unwrap_or(LayerStyle::Sticks);
            self.layers.push(super::Layer {
                selection,
                atoms: Default::default(),
                style,
                color: read_rgb(&l["color"]),
            });
        }
        // Only put there to be played: opening a file runs nothing.
        if let Some(script) = v["script"].as_str() {
            self.take_script(script, None, cx);
        }
        self.rebuild(cx);
        if let Some(ligand) = v["site"].as_u64().map(|r| r as usize) {
            let camera = self.camera;
            if self
                .structure
                .as_ref()
                .is_some_and(|s| ligand < s.residues.len())
            {
                self.show_site(ligand, cx);
                // The site comes back as it was seen, without flying there.
                self.fly_task = None;
                self.camera = camera;
            }
        }
        cx.notify();
        Ok(())
    }
}
