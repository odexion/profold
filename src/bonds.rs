//! Bonds from geometry, for files that do not list them.
//!
//! Two atoms are bonded when they sit closer than their covalent radii added
//! up, plus a tolerance — the rule VMD and most viewers use. Neighbours are
//! found on a grid, so this is linear in the number of atoms.

use std::collections::HashMap;

use crate::protein::{Atom, Cell};

/// Slack on top of the summed covalent radii, in ångström.
const TOLERANCE: f32 = 0.4;
/// Closer than this is two atoms on top of each other, not a bond.
const TOO_CLOSE: f32 = 0.4;
/// Past this many atoms the bonds are not worth the wait; nothing that size
/// is looked at as ball and stick.
const LIMIT: usize = 3_000_000;

fn cell_of(p: [f32; 3], size: f32) -> (i32, i32, i32) {
    // Short of the last number, so the cells beside any can be counted.
    let cell = |x: f32| (x / size).floor().clamp(-1e9, 1e9) as i32;
    (cell(p[0]), cell(p[1]), cell(p[2]))
}

fn grid(atoms: &[Atom], size: f32) -> HashMap<(i32, i32, i32), Vec<u32>> {
    let mut grid: HashMap<(i32, i32, i32), Vec<u32>> = HashMap::new();
    for (i, a) in atoms.iter().enumerate() {
        grid.entry(cell_of(a.pos, size)).or_default().push(i as u32);
    }
    grid
}

/// How far apart the largest two atoms can be and still bond, or `None`
/// where nothing bonds.
fn reach(atoms: &[Atom]) -> Option<f32> {
    let largest = atoms
        .iter()
        .map(|a| a.element.covalent())
        .fold(0.0f32, f32::max);
    (atoms.len() <= LIMIT && largest > 0.0).then_some(2.0 * largest + TOLERANCE)
}

/// The bonds of atoms in a periodic cell, through its walls as well as
/// within it: those `infer` finds once every atom is put inside the cell and
/// copied to wherever outside its images could bond from.
pub fn infer_periodic(atoms: &[Atom], cell: &Cell) -> Vec<[u32; 2]> {
    let (Some(size), Some(frame)) = (reach(atoms), crate::pbc::Frame::new(*cell)) else {
        return infer(atoms);
    };
    // How far past each pair of walls an image can be and still bond.
    let margin = frame.heights().map(|h| size / h);
    // A box thinner than an atom is no box, and its images are without end.
    if margin.iter().any(|&m| !(m < 4.0)) {
        return infer(atoms);
    }
    let mut all: Vec<Atom> = atoms.to_vec();
    let mut of: Vec<u32> = (0..atoms.len() as u32).collect();
    for (i, a) in atoms.iter().enumerate() {
        let f = frame.fractional(a.pos);
        let inside = f.map(|x| x - x.floor());
        let home = frame.shift(std::array::from_fn(|k| inside[k] - f[k]));
        let home: [f32; 3] = std::array::from_fn(|k| a.pos[k] + home[k]);
        all[i].pos = home;
        let steps = |k: usize| {
            let far = margin[k].ceil() as i32;
            (-far..=far).filter(move |&n| {
                let x = inside[k] + n as f32;
                x >= -margin[k] && x <= 1.0 + margin[k]
            })
        };
        for x in steps(0) {
            for y in steps(1) {
                for z in steps(2) {
                    if (x, y, z) == (0, 0, 0) {
                        continue;
                    }
                    let d = frame.shift([x as f32, y as f32, z as f32]);
                    let mut image = *a;
                    image.pos = std::array::from_fn(|k| home[k] + d[k]);
                    all.push(image);
                    of.push(i as u32);
                }
            }
        }
    }
    let n = atoms.len() as u32;
    let mut bonds: Vec<[u32; 2]> = infer(&all)
        .into_iter()
        .filter(|&[a, b]| a < n || b < n)
        .map(|[a, b]| [of[a as usize], of[b as usize]])
        .filter(|[a, b]| a != b)
        .map(|[a, b]| [a.min(b), a.max(b)])
        .collect();
    bonds.sort_unstable();
    bonds.dedup();
    bonds
}

pub fn infer(atoms: &[Atom]) -> Vec<[u32; 2]> {
    let Some(size) = reach(atoms) else {
        return Vec::new();
    };
    let grid = grid(atoms, size);

    let mut bonds = Vec::new();
    for (i, a) in atoms.iter().enumerate() {
        let ra = a.element.covalent();
        if ra <= 0.0 {
            continue;
        }
        let (cx, cy, cz) = cell_of(a.pos, size);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let Some(cell) = grid.get(&(cx + dx, cy + dy, cz + dz)) else {
                        continue;
                    };
                    for &j in cell {
                        // Each pair once.
                        if j as usize <= i {
                            continue;
                        }
                        let b = &atoms[j as usize];
                        let rb = b.element.covalent();
                        if rb <= 0.0 || (a.element.is_metal() && b.element.is_metal()) {
                            continue;
                        }
                        // Hydrogens bond to one thing; two of them this close
                        // are a water's pair, not a molecule of H2.
                        if a.element == crate::elements::Element::H
                            && b.element == crate::elements::Element::H
                        {
                            continue;
                        }
                        let d = [
                            a.pos[0] - b.pos[0],
                            a.pos[1] - b.pos[1],
                            a.pos[2] - b.pos[2],
                        ];
                        let d2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
                        let reach = ra + rb + TOLERANCE;
                        if d2 < reach * reach && d2 > TOO_CLOSE * TOO_CLOSE {
                            bonds.push([i as u32, j]);
                        }
                    }
                }
            }
        }
    }
    bonds
}

/// Half the typical spacing between atoms, which is how large an atom of
/// unknown element is drawn. Taken from the density over the bounding box, so
/// it is right for a liquid or a crystal in whatever units the file uses.
pub fn spacing_radius(atoms: &[Atom]) -> f32 {
    let default = crate::elements::Element::UNKNOWN.vdw();
    if atoms.len() < 2 || atoms.iter().all(|a| a.element.is_known()) {
        return default;
    }
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for a in atoms {
        for k in 0..3 {
            lo[k] = lo[k].min(a.pos[k]);
            hi[k] = hi[k].max(a.pos[k]);
        }
    }
    // A flat or linear arrangement has no volume; measure what it has.
    let extents: Vec<f32> = (0..3)
        .map(|k| hi[k] - lo[k])
        .filter(|e| *e > 1e-3)
        .collect();
    if extents.is_empty() {
        return default;
    }
    let measure: f32 = extents.iter().product();
    let spacing = (measure / atoms.len() as f32).powf(1.0 / extents.len() as f32);
    if spacing.is_finite() && spacing > 0.0 {
        spacing * 0.5
    } else {
        default
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elements::Element;

    fn atom(element: Element, pos: [f32; 3]) -> Atom {
        Atom {
            pos,
            element,
            b: 0.0,
            residue: 0,
            kind: 0,
            name: [0; 4],
        }
    }

    #[test]
    fn water() {
        let atoms = [
            atom(Element::O, [0.0, 0.0, 0.0]),
            atom(Element::H, [0.96, 0.0, 0.0]),
            atom(Element::H, [-0.24, 0.93, 0.0]),
        ];
        let mut bonds = infer(&atoms);
        bonds.sort();
        assert_eq!(bonds, vec![[0, 1], [0, 2]]);
    }

    #[test]
    fn a_bond_through_a_wall_is_found_in_any_cell() {
        // A water whose hydrogen lies on the far side of a 20 Å box.
        let water = [
            atom(Element::O, [0.1, 5.0, 5.0]),
            atom(Element::H, [19.2, 5.0, 5.0]),
            atom(Element::H, [0.3, 5.9, 5.0]),
        ];
        let cube = Cell::from_bounds([0.0; 3], [20.0; 3]);
        assert_eq!(infer(&water), vec![[0, 2]]);
        assert_eq!(infer_periodic(&water, &cube), vec![[0, 1], [0, 2]]);

        // Against every pair and every image, in a tilted cell.
        let cell = Cell {
            origin: [1.0, -2.0, 0.5],
            vectors: [[9.0, 0.0, 0.0], [4.0, 8.0, 0.0], [-3.0, 2.0, 7.0]],
        };
        let mut x = 7u64;
        let mut r = || {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 0.5
        };
        let atoms: Vec<Atom> = (0..60)
            .map(|i| {
                let e = [Element::C, Element::O, Element::N][i % 3];
                atom(e, cell.to_cartesian([r(), r(), r()]))
            })
            .collect();
        let mut want = Vec::new();
        for i in 0..atoms.len() {
            for j in i + 1..atoms.len() {
                let near = (-4..=4).any(|a| {
                    (-4..=4).any(|b| {
                        (-4..=4).any(|c| {
                            let v = &cell.vectors;
                            let d2: f32 = (0..3)
                                .map(|k| {
                                    let s = a as f32 * v[0][k]
                                        + b as f32 * v[1][k]
                                        + c as f32 * v[2][k];
                                    (atoms[j].pos[k] - atoms[i].pos[k] + s).powi(2)
                                })
                                .sum();
                            let reach = atoms[i].element.covalent()
                                + atoms[j].element.covalent()
                                + TOLERANCE;
                            d2 < reach * reach && d2 > TOO_CLOSE * TOO_CLOSE
                        })
                    })
                });
                if near {
                    want.push([i as u32, j as u32]);
                }
            }
        }
        assert!(want.len() > 20);
        assert_eq!(infer_periodic(&atoms, &cell), want);
    }

    #[test]
    fn metals_do_not_bond() {
        let fe = Element::from_symbol("Fe");
        let atoms = [atom(fe, [0.0; 3]), atom(fe, [2.48, 0.0, 0.0])];
        assert!(infer(&atoms).is_empty());
    }
}
