//! VASP POSCAR, CONTCAR and XDATCAR.
//!
//! A comment, a scale, three lattice vectors, the species (VASP 5 names them;
//! VASP 4 leaves them to the comment line), their counts, then positions in
//! direct or Cartesian coordinates. XDATCAR repeats the position block once
//! per ionic step.

use anyhow::{anyhow, bail, Result};

use crate::protein::{cut_short, Builder, Cell, Element, Record, Snapshot, Source, Structure};

fn floats(line: &str) -> Vec<f32> {
    line.split_whitespace()
        .map_while(|x| x.parse().ok())
        .collect()
}

/// The lattice, species and counts that lead a file, and lead every frame of
/// an XDATCAR whose cell changes.
struct Header {
    comment: String,
    /// What Cartesian positions are multiplied by, axis by axis.
    scale: [f32; 3],
    cell: Cell,
    names: Vec<String>,
    counts: Vec<usize>,
}

fn header<'a>(comment: &str, lines: &mut impl Iterator<Item = &'a str>) -> Result<Header> {
    let comment = comment.trim().to_string();
    let factors = floats(lines.next().unwrap_or(""));
    let factor = *factors
        .first()
        .ok_or_else(|| anyhow!("missing scale factor"))?;

    let mut vectors = [[0.0f32; 3]; 3];
    for row in &mut vectors {
        let v = floats(lines.next().unwrap_or(""));
        if v.len() < 3 {
            bail!("missing lattice vectors");
        }
        *row = [v[0], v[1], v[2]];
    }
    let scale = if let [x, y, z] = factors[..] {
        // One for each of x, y and z.
        [x, y, z]
    } else if factor < 0.0 {
        // A negative scale is the cell volume rather than a factor.
        let [a, b, c] = vectors;
        let volume = (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            .abs();
        [(-factor / volume).cbrt(); 3]
    } else {
        [factor; 3]
    };
    for row in &mut vectors {
        for (x, s) in row.iter_mut().zip(scale) {
            *x *= s;
        }
    }

    let mut line = lines.next().unwrap_or("");
    let names: Vec<String> = if floats(line).is_empty() {
        let n = line.split_whitespace().map(|s| s.to_string()).collect();
        line = lines.next().unwrap_or("");
        n
    } else {
        comment.split_whitespace().map(|s| s.to_string()).collect()
    };
    let counts: Vec<usize> = line
        .split_whitespace()
        .map_while(|x| x.parse().ok())
        .collect();
    if counts.is_empty() {
        bail!("missing atom counts");
    }
    Ok(Header {
        comment,
        scale,
        cell: Cell {
            origin: [0.0; 3],
            vectors,
        },
        names,
        counts,
    })
}

/// The line saying how positions are written, past "Selective dynamics" and
/// blank lines: "Direct" or "Cartesian", or "Direct configuration= 12".
fn mode<'a>(lines: &mut impl Iterator<Item = &'a str>) -> Option<&'a str> {
    lines
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with(['s', 'S']))
}

/// Whether a mode line leads a frame of an XDATCAR.
fn configuration(line: &str) -> bool {
    line.to_ascii_lowercase().contains("configuration")
}

pub fn parse(text: &str, id: String, source: Source) -> Result<Structure> {
    let mut lines = text.lines();
    let mut head = header(lines.next().unwrap_or(""), &mut lines)?;
    let comment = head.comment.clone();
    // Every atom has a line of its own.
    let total = head
        .counts
        .iter()
        .try_fold(0usize, |n, &c| n.checked_add(c))
        .filter(|&n| n <= text.len())
        .ok_or_else(|| anyhow!("more atoms than the file has room for"))?;
    let species: Vec<(Element, String)> = head
        .counts
        .iter()
        .enumerate()
        .flat_map(|(i, n)| {
            // "Fe_pv" and "O_s" are POTCAR names; the element comes first.
            let name = head
                .names
                .get(i)
                .cloned()
                .unwrap_or_else(|| format!("type {}", i + 1));
            let sym = name.split(['_', '/']).next().unwrap_or("").to_string();
            std::iter::repeat_n((Element::from_symbol(&sym), name), *n)
        })
        .collect();

    let mut b = Builder::new("VASP");
    b.cell = Some(head.cell);
    let mut line = mode(&mut lines);
    let trajectory = line.is_some_and(configuration);
    let mut first = true;
    while let Some(m) = line {
        let cartesian = m.starts_with(['c', 'C', 'k', 'K']);
        let mut frame = Vec::with_capacity(total);
        for i in 0..total {
            let Some(l) = lines.next() else { break };
            let v = floats(l);
            if v.len() < 3 {
                break;
            }
            let p = if cartesian {
                std::array::from_fn(|k| v[k] * head.scale[k])
            } else {
                head.cell.to_cartesian([v[0], v[1], v[2]])
            };
            if first {
                let (element, name) = &species[i];
                let kind = b.kind(name);
                b.push(Record {
                    name,
                    element: *element,
                    pos: p,
                    kind,
                    ..Record::default()
                });
            } else {
                frame.push(p);
            }
        }
        if first {
            first = false;
        } else {
            if frame.len() != total {
                break;
            }
            b.frames.push(Snapshot {
                step: None,
                pos: frame,
                cell: Some(head.cell),
            });
        }
        // Another frame of an XDATCAR, perhaps with its own cell before it.
        // What follows the atoms of a CONTCAR is their velocities.
        let Some(next) = lines.by_ref().find(|l| !l.trim().is_empty()) else {
            break;
        };
        line = if trajectory && configuration(next) {
            Some(next)
        } else {
            match header(next, &mut lines) {
                Ok(h) if h.counts == head.counts => {
                    head = h;
                    mode(&mut lines)
                }
                Ok(_) if trajectory => {
                    b.notes.push(cut_short(b.frames.len() + 1));
                    break;
                }
                _ => break,
            }
        };
    }

    if b.len() == 0 {
        bail!("no atoms found in POSCAR");
    }
    Ok(b.finish(id, comment, source))
}
