//! Gaussian cube files: a molecule, and an orbital or a density on a grid
//! through it.

use anyhow::{anyhow, bail, Result};

use crate::protein::{Builder, Cell, Element, Record, Source, Structure};

const BOHR: f32 = 0.529_177_2;

fn floats(line: Option<&str>) -> Result<Vec<f32>> {
    let line = line.ok_or_else(|| anyhow!("cube file ends early"))?;
    Ok(line
        .split_whitespace()
        .map_while(|x| x.parse().ok())
        .collect())
}

/// A value, in Fortran's hand or C's: an exponent of three figures leaves no
/// room for its letter, so 0.12345-100 is 0.12345e-100.
fn value(word: &str) -> Option<f32> {
    if let Ok(x) = word.parse() {
        return Some(x);
    }
    let word = word.replace(['d', 'D'], "e");
    word.parse().ok().or_else(|| {
        let sign = word.rfind(['+', '-']).filter(|&i| i > 0)?;
        format!("{}e{}", &word[..sign], &word[sign..]).parse().ok()
    })
}

pub fn parse(text: &str, id: String, source: Source) -> Result<Structure> {
    let mut lines = text.lines();
    let title = lines.next().unwrap_or("").trim().to_string();
    lines.next();
    let head = floats(lines.next())?;
    if head.len() < 4 {
        bail!("missing atom count and origin");
    }
    let natoms = head[0].abs() as usize;

    let mut vectors = [[0.0f32; 3]; 3];
    let mut steps = [[0.0f32; 3]; 3];
    let mut counts = [0usize; 3];
    // A negative voxel count means the vectors are already in ångström.
    let mut unit = BOHR;
    for ((row, step), count) in vectors.iter_mut().zip(&mut steps).zip(&mut counts) {
        let v = floats(lines.next())?;
        if v.len() < 4 {
            bail!("missing voxel axes");
        }
        if v[0] < 0.0 {
            unit = 1.0;
        }
        let n = v[0].abs();
        *count = n as usize;
        *step = [v[1], v[2], v[3]];
        *row = [v[1] * n, v[2] * n, v[3] * n];
    }
    for row in vectors.iter_mut().chain(&mut steps) {
        for x in row.iter_mut() {
            *x *= unit;
        }
    }

    let mut b = Builder::new("Gaussian cube");
    b.cell = Some(Cell {
        origin: [head[1] * unit, head[2] * unit, head[3] * unit],
        vectors,
    });
    for _ in 0..natoms {
        let v = floats(lines.next())?;
        if v.len() < 5 {
            bail!("short atom line");
        }
        let element = Element::from_number(v[0] as u32);
        let kind = b.kind(element.symbol());
        b.push(Record {
            name: element.symbol(),
            element,
            pos: [v[2] * unit, v[3] * unit, v[4] * unit],
            kind,
            ..Record::default()
        });
    }
    // A negative atom count says a line of orbital numbers follows the
    // atoms, and that each point holds a value per orbital: the first is
    // drawn.
    let per_point = if head[0] < 0.0 {
        // How many, then their numbers, over as many lines as that takes.
        let mut ids = floats(lines.next())?;
        let n = ids.first().map_or(1, |n| (*n as usize).max(1));
        while ids.len() <= n {
            let more = floats(lines.next())?;
            if more.is_empty() {
                bail!("the orbital numbers end early");
            }
            ids.extend(more);
        }
        n
    } else {
        1
    };
    // A grid the file is too short to fill is not made room for.
    let total = counts
        .iter()
        .try_fold(1usize, |n, &c| n.checked_mul(c))
        .unwrap_or(usize::MAX);
    let wanted = total.saturating_mul(per_point);
    let mut values = Vec::with_capacity(super::room(wanted, text.len()));
    let mut unread = false;
    'read: for line in lines {
        for x in line.split_whitespace() {
            if values.len() >= wanted {
                break 'read;
            }
            // One left out would move all those after it.
            let Some(x) = value(x) else {
                unread = true;
                break 'read;
            };
            values.push(x);
        }
    }
    let mut s = b.finish(id, title, source);
    if unread {
        s.notes
            .push("The grid was left out: it holds something that is not a number.".into());
    } else if total > 0 && values.len() < wanted {
        s.notes
            .push("The grid was left out: the file ends before its last value.".into());
    }
    if total > 0 && !unread && values.len() >= wanted {
        // Points run with z fastest, so the cube's last axis is the grid's first.
        let data = values.into_iter().step_by(per_point).collect::<Vec<f32>>();
        let origin = [head[1] * unit, head[2] * unit, head[3] * unit];
        s.volume = Some(std::sync::Arc::new(crate::volume::Volume {
            origin,
            axes: [steps[2], steps[1], steps[0]],
            dims: [counts[2], counts[1], counts[0]],
            data,
        }));
    }
    Ok(s)
}
