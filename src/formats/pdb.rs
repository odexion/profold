//! PDB, and PQR, its whitespace-separated cousin from electrostatics.
//!
//! Every MODEL after the first becomes a frame, so an NMR ensemble or a
//! trajectory written out by VMD can be stepped through. VMD separates its
//! frames with END rather than MODEL, which is honoured too.

use std::ops::Range;

use anyhow::{bail, Result};

use super::{cell_from_parameters, guess_element, Conformers};
use crate::protein::{three_to_one, Builder, Element, Record, Snapshot, Source, Structure};

/// A residue number: decimal, or hybrid-36 past 9999, where A000 follows
/// 9999 and a000 follows ZZZZ.
fn residue_number(field: &str) -> Option<i32> {
    if let Ok(n) = field.parse() {
        return Some(n);
    }
    const LETTERS: i32 = 26 * 36 * 36 * 36;
    let upper = field.bytes().next()?.is_ascii_uppercase();
    let one_case = field.bytes().all(|c| {
        c.is_ascii_digit() || (c.is_ascii_alphabetic() && c.is_ascii_uppercase() == upper)
    });
    if field.len() != 4 || !one_case || field.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let n = i32::from_str_radix(field, 36).ok()? - 10 * 36 * 36 * 36 + 10_000;
    Some(if upper { n } else { n + LETTERS })
}

/// Whether a file that names no elements keeps to PDB's columns, where an
/// atom's name is set so its element ends in the second: " CA " is an alpha
/// carbon and "CA  " calcium. Names all set to the left say nothing.
fn names_aligned(text: &str) -> bool {
    !text
        .lines()
        .filter(|l| l.starts_with("ATOM  ") || l.starts_with("HETATM"))
        .any(|l| {
            let name = l.get(12..16).unwrap_or("");
            let res = l.get(17..20).unwrap_or("").trim();
            if name.trim_end().len() > 3 || !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
                return false;
            }
            let amino = three_to_one(res) != 'X' && !matches!(res, "MSE" | "SEC");
            amino || !Element::from_symbol(&name[..2]).is_known()
        })
}

/// The element of an atom whose line does not say, from where its name sits.
fn aligned_element(name: &str, res: &str) -> Option<Element> {
    if three_to_one(res) != 'X' && !matches!(res, "MSE" | "SEC") {
        return None;
    }
    let two = name
        .get(..2)
        .filter(|t| t.bytes().all(|c| c.is_ascii_alphabetic()))?;
    // A name four long starts in the first column whatever its element.
    if name.trim_end().len() > 3 && !matches!(two, "CL" | "BR" | "FE") {
        return None;
    }
    Some(Element::from_symbol(two)).filter(|e| e.is_known())
}

pub fn parse(text: &str, id: String, source: Source) -> Result<Structure> {
    let mut b = Builder::new("PDB");
    let mut conformers = Conformers::default();
    // Asked only of a file that leaves an element out.
    let mut aligned: Option<bool> = None;
    b.assemblies = crate::assembly::from_pdb(text);
    let mut title = String::new();
    // Which model the lines belong to; past the first, only positions are kept.
    let mut model = 0usize;
    let mut frame: Vec<[f32; 3]> = Vec::new();
    let mut seen_atoms = false;

    for line in text.lines() {
        if line.starts_with("TITLE ") {
            let part = line.get(10..).unwrap_or("").trim();
            if !title.is_empty() {
                title.push(' ');
            }
            title.push_str(part);
            continue;
        }
        if line.starts_with("CRYST1") && model == 0 {
            let col = |r: Range<usize>| line.get(r).unwrap_or("").trim().parse::<f32>().ok();
            if let (Some(a), Some(bb), Some(c), Some(al), Some(be), Some(ga)) = (
                col(6..15),
                col(15..24),
                col(24..33),
                col(33..40),
                col(40..47),
                col(47..54),
            ) {
                // 1 x 1 x 1 is the placeholder NMR and EM entries carry.
                if a > 1.0 && bb > 1.0 && c > 1.0 {
                    b.cell = Some(cell_from_parameters(a, bb, c, al, be, ga));
                }
            }
            continue;
        }
        if line.starts_with("ENDMDL") || line.trim_end() == "END" {
            if seen_atoms {
                if model > 0 {
                    b.frames.push(Snapshot {
                        step: None,
                        pos: std::mem::take(&mut frame),
                        cell: None,
                    });
                }
                model += 1;
                seen_atoms = false;
            }
            continue;
        }
        if !(line.starts_with("ATOM  ") || line.starts_with("HETATM")) {
            continue;
        }
        let col = |r: Range<usize>| line.get(r).unwrap_or("").trim();

        // Crystal waters are kept, and hidden until asked for.
        let res_name = col(17..20);
        if !conformers.takes(col(21..22), col(22..26), col(26..27), col(16..17)) {
            continue;
        }
        let (Ok(x), Ok(y), Ok(z)) = (
            col(30..38).parse::<f32>(),
            col(38..46).parse::<f32>(),
            col(46..54).parse::<f32>(),
        ) else {
            continue;
        };
        seen_atoms = true;
        if model > 0 {
            frame.push([x, y, z]);
            continue;
        }

        let atom_name = col(12..16);
        let chain = match col(21..22) {
            "" => "A",
            c => c,
        };
        let element = match col(76..78) {
            "" => Some(line.get(12..16).unwrap_or(""))
                .filter(|_| *aligned.get_or_insert_with(|| names_aligned(text)))
                .and_then(|name| aligned_element(name, res_name))
                .unwrap_or_else(|| guess_element(atom_name, res_name)),
            sym => Element::from_symbol(sym),
        };
        b.push(Record {
            chain,
            res_name,
            res_seq: residue_number(col(22..26)).unwrap_or(0),
            ins: col(26..27),
            name: atom_name,
            element,
            pos: [x, y, z],
            b: col(60..66).parse().unwrap_or(0.0),
            ..Record::default()
        });
    }
    // A last model with no ENDMDL after it.
    if !frame.is_empty() {
        b.frames.push(Snapshot {
            step: None,
            pos: frame,
            cell: None,
        });
    }

    if b.len() == 0 {
        bail!("no atoms found in PDB file");
    }
    Ok(b.finish(id, title, source))
}

/// PQR keeps PDB's record names but separates fields by whitespace, with a
/// charge and a radius where the occupancy and B-factor were. The chain is
/// optional, which is told from the number of fields.
pub fn parse_pqr(text: &str, id: String, source: Source) -> Result<Structure> {
    let mut b = Builder::new("PQR");
    for line in text.lines() {
        if line.starts_with("ENDMDL") {
            break;
        }
        if !(line.starts_with("ATOM") || line.starts_with("HETATM")) {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 10 {
            continue;
        }
        let n = f.len();
        let (Ok(x), Ok(y), Ok(z)) = (
            f[n - 5].parse::<f32>(),
            f[n - 4].parse::<f32>(),
            f[n - 3].parse::<f32>(),
        ) else {
            continue;
        };
        let has_chain = n >= 11;
        let (chain, seq) = if has_chain { (f[4], f[5]) } else { ("A", f[4]) };
        b.push(Record {
            chain,
            res_name: f[3],
            res_seq: seq.parse().unwrap_or(0),
            name: f[2],
            element: guess_element(f[2], f[3]),
            pos: [x, y, z],
            b: f[n - 2].parse().unwrap_or(0.0),
            ..Record::default()
        });
    }
    if b.len() == 0 {
        bail!("no atoms found in PQR file");
    }
    Ok(b.finish(id, String::new(), source))
}
