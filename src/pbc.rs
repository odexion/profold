//! Periodic boundaries: what a simulation box is for. Atoms put back inside
//! the cell, molecules split across its walls made whole again, a
//! trajectory followed through the walls rather than jumping back, and the
//! cell repeated as its neighbours would be. Every frame is changed alike.

use std::sync::Arc;

use anyhow::{bail, Result};

use crate::protein::{Cell, Structure};

type V = [f32; 3];

/// Fractional coordinates in a cell, and back.
pub(crate) struct Frame {
    cell: Cell,
    /// Inverse of the cell's vectors as columns.
    inv: [[f32; 3]; 3],
    /// The same lattice by shorter vectors, and how short a way through the
    /// walls has to be, squared, to be known the shortest. `None` for a
    /// rectangular cell, where rounding alone finds it.
    skew: Option<Skew>,
}

struct Skew {
    vectors: [V; 3],
    inv: [[f32; 3]; 3],
    sure: f32,
}

/// The lattice's vectors made as short as they go by taking whole ones from
/// each other (Semaev's reduction): then the nearest image is one of those
/// next to where rounding puts it.
fn reduced(vectors: [V; 3]) -> [V; 3] {
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let mut v = vectors.map(|r| r.map(f64::from));
    // Each round shortens the longest, so it ends; the bound is for cells
    // that are not numbers.
    for _ in 0..1000 {
        v.sort_by(|a, b| dot(*a, *a).total_cmp(&dot(*b, *b)));
        // The second against the first, then the third against both.
        let k = (dot(v[1], v[0]) / dot(v[0], v[0])).round();
        if k != 0.0 {
            v[1] = std::array::from_fn(|i| v[1][i] - k * v[0][i]);
            continue;
        }
        let (aa, ab, bb) = (dot(v[0], v[0]), dot(v[0], v[1]), dot(v[1], v[1]));
        let (ca, cb) = (dot(v[2], v[0]), dot(v[2], v[1]));
        let det = aa * bb - ab * ab;
        let (y0, x0) = ((cb * aa - ca * ab) / det, (ca * bb - cb * ab) / det);
        let mut best = v[2];
        for dy in [y0.floor(), y0.ceil()] {
            for dx in [x0.floor(), x0.ceil()] {
                let c = std::array::from_fn(|i| v[2][i] - dx * v[0][i] - dy * v[1][i]);
                if dot(c, c) < dot(best, best) * (1.0 - 1e-9) {
                    best = c;
                }
            }
        }
        if best == v[2] {
            break;
        }
        v[2] = best;
    }
    v.map(|r| r.map(|x| x as f32))
}

/// The matrix with a cell's vectors as columns.
fn columns(v: &[V; 3]) -> [[f32; 3]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| v[j][i]))
}

fn combine(v: &[V; 3], f: V) -> V {
    std::array::from_fn(|k| f[0] * v[0][k] + f[1] * v[1][k] + f[2] * v[2][k])
}

fn times(m: &[[f32; 3]; 3], d: V) -> V {
    std::array::from_fn(|i| m[i][0] * d[0] + m[i][1] * d[1] + m[i][2] * d[2])
}

fn len2(d: V) -> f32 {
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
}

impl Frame {
    pub(crate) fn new(cell: Cell) -> Option<Self> {
        let inv = inverse(columns(&cell.vectors))?;
        let v = &cell.vectors;
        let square = |a: V, b: V| {
            let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            d * d <= 1e-10 * len2(a) * len2(b)
        };
        let skew = if square(v[0], v[1]) && square(v[0], v[2]) && square(v[1], v[2]) {
            None
        } else {
            let vectors = reduced(cell.vectors);
            Some(Skew {
                inv: inverse(columns(&vectors))?,
                // Half the lattice's shortest step: nothing nearer than that
                // has a nearer image.
                sure: vectors.map(len2).into_iter().fold(f32::MAX, f32::min) * 0.25,
                vectors,
            })
        };
        Some(Frame { cell, inv, skew })
    }

    /// How far apart each pair of opposite walls is.
    pub(crate) fn heights(&self) -> V {
        // A row of the inverse is the wall's normal over that distance.
        self.inv.map(|r| 1.0 / len2(r).sqrt())
    }

    pub(crate) fn fractional(&self, p: V) -> V {
        let d = std::array::from_fn::<f32, 3, _>(|k| p[k] - self.cell.origin[k]);
        times(&self.inv, d)
    }

    /// `f` cell vectors' worth of displacement.
    pub(crate) fn shift(&self, f: V) -> V {
        combine(&self.cell.vectors, f)
    }

    /// The shortest way from `a` to `b` through the walls.
    #[inline]
    fn nearest(&self, a: V, b: V) -> V {
        self.shortest(std::array::from_fn(|k| b[k] - a[k]))
    }

    /// The shortest displacement that whole cells away from `d` amount to.
    #[inline]
    pub(crate) fn shortest(&self, d: V) -> V {
        match &self.skew {
            None => less(d, self.shift(times(&self.inv, d).map(f32::round))),
            Some(skew) => skew.shortest(d),
        }
    }
}

fn less(d: V, s: V) -> V {
    std::array::from_fn(|k| d[k] - s[k])
}

impl Skew {
    // Kept out of line, so that upright cells' loops stay tight.
    #[inline(never)]
    fn shortest(&self, d: V) -> V {
        // In a skewed cell the rounded place may be next to the nearest.
        let whole = times(&self.inv, d).map(f32::round);
        let near = less(d, combine(&self.vectors, whole));
        if len2(near) <= self.sure {
            return near;
        }
        let mut best = near;
        for n in 0..27 {
            let step = [n % 3, n / 3 % 3, n / 9].map(|k| k as f32 - 1.0);
            let other = less(near, combine(&self.vectors, step));
            // By more than rounding, so a tie stays where it was.
            if len2(other) < len2(best) * (1.0 - 1e-5) {
                best = other;
            }
        }
        best
    }
}

fn inverse(m: [[f32; 3]; 3]) -> Option<[[f32; 3]; 3]> {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det.abs() < 1e-12 {
        return None;
    }
    let d = 1.0 / det;
    Some([
        [
            (m[1][1] * m[2][2] - m[1][2] * m[2][1]) * d,
            (m[0][2] * m[2][1] - m[0][1] * m[2][2]) * d,
            (m[0][1] * m[1][2] - m[0][2] * m[1][1]) * d,
        ],
        [
            (m[1][2] * m[2][0] - m[1][0] * m[2][2]) * d,
            (m[0][0] * m[2][2] - m[0][2] * m[2][0]) * d,
            (m[0][2] * m[1][0] - m[0][0] * m[1][2]) * d,
        ],
        [
            (m[1][0] * m[2][1] - m[1][1] * m[2][0]) * d,
            (m[0][1] * m[2][0] - m[0][0] * m[2][1]) * d,
            (m[0][0] * m[1][1] - m[0][1] * m[1][0]) * d,
        ],
    ])
}

/// Run `f` over the positions of every frame with that frame's cell, then
/// show the current frame again.
fn each_frame(s: &mut Structure, mut f: impl FnMut(&mut [V], &Frame)) -> Result<()> {
    let Some(base) = s.cell else {
        bail!("there is no cell")
    };
    if s.frames.is_empty() {
        let frame = Frame::new(base).ok_or_else(|| anyhow::anyhow!("the cell is flat"))?;
        let mut pos: Vec<V> = s.atoms.iter().map(|a| a.pos).collect();
        f(&mut pos, &frame);
        for (a, p) in s.atoms.iter_mut().zip(pos) {
            a.pos = p;
        }
        return Ok(());
    }
    for snap in Arc::make_mut(&mut s.frames).iter_mut() {
        if let Some(frame) = Frame::new(snap.cell.unwrap_or(base)) {
            f(&mut snap.pos, &frame);
        }
    }
    let at = s.frame;
    s.set_frame(at);
    Ok(())
}

/// Every atom moved by whole cells to lie inside it.
pub fn wrap(s: &mut Structure) -> Result<()> {
    each_frame(s, |pos, frame| {
        for p in pos.iter_mut() {
            let f = frame.fractional(*p);
            let s = frame.shift(f.map(|x| -x.floor()));
            *p = std::array::from_fn(|k| p[k] + s[k]);
        }
    })
}

/// The runs of atoms that belong together, each in an order where every
/// atom after the first is near one before it: a polymer's chains residue
/// by residue, and otherwise what `bonds` join.
fn molecules(s: &Structure, bonds: &[[u32; 2]]) -> Vec<Vec<(usize, usize)>> {
    let n = s.atoms.len();
    let mut neighbours: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &[a, b] in bonds {
        neighbours[a as usize].push(b as usize);
        neighbours[b as usize].push(a as usize);
    }
    // A polymer chain's atoms, residue after residue, are each placed after
    // the one before them, as a chain runs. The water and ligands a file
    // lists under the chain's letter are molecules of their own.
    let mut placed = vec![false; n];
    let mut out = Vec::new();
    if s.has_polymer() {
        let by_residue = s.atoms_by_residue();
        for chain in &s.chains {
            let atoms: Vec<usize> = chain
                .residues
                .iter()
                .filter(|&&r| !s.residues[r as usize].outside_polymer())
                .flat_map(|&r| by_residue.of(r as usize).iter().map(|&a| a as usize))
                .collect();
            let run: Vec<(usize, usize)> = atoms.windows(2).map(|w| (w[0], w[1])).collect();
            for &a in &atoms {
                placed[a] = true;
            }
            if !run.is_empty() {
                out.push(run);
            }
        }
    }
    // Everything else by its bonds, breadth first: what is bound to a
    // polymer from there, a sugar or a modified residue, then the rest from
    // each unplaced atom.
    let mut grow = |from: Vec<usize>, placed: &mut Vec<bool>| {
        let mut run = Vec::new();
        let mut queue = std::collections::VecDeque::from(from);
        while let Some(a) = queue.pop_front() {
            for &b in &neighbours[a] {
                if !placed[b] {
                    placed[b] = true;
                    run.push((a, b));
                    queue.push_back(b);
                }
            }
        }
        if !run.is_empty() {
            out.push(run);
        }
    };
    let polymer = (0..n).filter(|&a| placed[a]).collect();
    grow(polymer, &mut placed);
    for root in 0..n {
        if !placed[root] {
            placed[root] = true;
            grow(vec![root], &mut placed);
        }
    }
    out
}

/// Molecules cut by the walls put back together, each atom placed next to
/// the one it follows, wherever the first of them lies.
pub fn make_whole(s: &mut Structure) -> Result<()> {
    // Bonds worked out from distance miss those the walls cut, which are the
    // ones wanted here, so they are worked out again through the walls.
    let runs = match s.cell {
        Some(base) if s.bonds_inferred => {
            let (first, cell) = first_frame(s, base);
            let mut bonds = crate::bonds::infer_periodic(&first, &cell);
            bonds.extend(&s.bonds);
            molecules(s, &bonds)
        }
        _ => molecules(s, &s.bonds),
    };
    each_frame(s, |pos, frame| {
        for run in &runs {
            for &(from, to) in run {
                let d = frame.nearest(pos[from], pos[to]);
                pos[to] = std::array::from_fn(|k| pos[from][k] + d[k]);
            }
        }
    })?;
    if let (Some(base), true) = (s.cell, s.bonds_inferred) {
        s.bonds = crate::bonds::infer(&first_frame(s, base).0);
    }
    Ok(())
}

/// The atoms as the first frame has them, which bonds are worked out from,
/// and that frame's cell.
fn first_frame(s: &Structure, base: Cell) -> (Vec<crate::protein::Atom>, Cell) {
    let mut atoms = s.atoms.clone();
    let Some(first) = s.frames.first() else {
        return (atoms, base);
    };
    for (a, p) in atoms.iter_mut().zip(&first.pos) {
        a.pos = *p;
    }
    (atoms, first.cell.unwrap_or(base))
}

/// A trajectory followed through the walls: each atom goes on from where it
/// was in the frame before, by the shortest way, rather than jumping back
/// into the cell when it leaves.
pub fn unwrap_in_time(s: &mut Structure) -> Result<()> {
    if s.frames.len() < 2 {
        bail!("there is one frame");
    }
    let Some(base) = s.cell else {
        bail!("there is no cell")
    };
    let frames = Arc::make_mut(&mut s.frames);
    let mut last_raw = frames[0].pos.clone();
    for t in 1..frames.len() {
        let Some(frame) = Frame::new(frames[t].cell.unwrap_or(base)) else {
            continue;
        };
        let raw = frames[t].pos.clone();
        if raw.len() != last_raw.len() {
            break;
        }
        let before = frames[t - 1].pos.clone();
        for (i, p) in frames[t].pos.iter_mut().enumerate() {
            let d = frame.nearest(last_raw[i], raw[i]);
            *p = std::array::from_fn(|k| before[i][k] + d[k]);
        }
        last_raw = raw;
    }
    let at = s.frame;
    s.set_frame(at);
    Ok(())
}

/// The most a replicated structure may take up.
const MOST_BYTES: u64 = 8_000_000_000;

/// About how much memory `copies` of a structure's atoms take: their
/// positions and properties in every frame, and the atoms themselves.
fn replicated_bytes(s: &Structure, copies: usize) -> u64 {
    let props: usize = s.props.iter().map(|p| 4 * p.frames.len().max(1)).sum();
    let each = std::mem::size_of::<crate::protein::Atom>() + 12 * s.frames.len() + props;
    (s.atoms.len() as u64) * (copies as u64) * (each as u64)
}

/// The cell and everything in it repeated `n[0]` by `n[1]` by `n[2]`
/// times, its copies laid out along its own vectors, every frame alike.
/// The cell grows to hold them all.
pub fn replicate(s: &Structure, n: [usize; 3]) -> Result<Structure> {
    let Some(base) = s.cell else {
        bail!("there is no cell")
    };
    if n.iter().any(|&k| !(1..=1000).contains(&k)) || n.iter().product::<usize>() > 1000 {
        bail!("between 1 and 1000 copies, in all");
    }
    let copies = n.iter().product::<usize>();
    if s.chains.len() * copies > u16::MAX as usize {
        bail!("too many chains to copy");
    }
    // Every frame's positions are copied, so a long trajectory grows by its
    // length too: told before the memory is gone rather than after.
    let size = replicated_bytes(s, copies);
    if size > MOST_BYTES || s.atoms.len() * copies > u32::MAX as usize {
        bail!(
            "{copies} copies of {} atoms over {} frames would take about {:.0} GB of memory; \
             make fewer copies, or save the frame shown and copy that",
            s.atoms.len(),
            s.frame_count(),
            size as f64 / 1e9
        );
    }
    let images: Vec<[f32; 3]> = (0..n[0])
        .flat_map(|a| {
            (0..n[1]).flat_map(move |b| (0..n[2]).map(move |c| [a as f32, b as f32, c as f32]))
        })
        .collect();
    let count = s.atoms.len();
    let residues = s.residues.len();
    let shift = |cell: &Cell, f: [f32; 3]| -> V {
        let v = &cell.vectors;
        std::array::from_fn(|k| f[0] * v[0][k] + f[1] * v[1][k] + f[2] * v[2][k])
    };
    let grow = |cell: &Cell| Cell {
        origin: cell.origin,
        vectors: std::array::from_fn(|i| cell.vectors[i].map(|x| x * n[i] as f32)),
    };
    let copy_pos = |pos: &[V], cell: &Cell| -> Vec<V> {
        images
            .iter()
            .flat_map(|&f| {
                let d = shift(cell, f);
                pos.iter()
                    .map(move |p| [p[0] + d[0], p[1] + d[1], p[2] + d[2]])
            })
            .collect()
    };

    let mut out = s.clone();
    out.atoms = images
        .iter()
        .enumerate()
        .flat_map(|(k, &f)| {
            let d = shift(&base, f);
            s.atoms.iter().map(move |a| {
                let mut a = *a;
                a.pos = [a.pos[0] + d[0], a.pos[1] + d[1], a.pos[2] + d[2]];
                a.residue += (k * residues) as u32;
                a
            })
        })
        .collect();
    let offset = |x: Option<u32>, k: usize| x.map(|x| x + (k * count) as u32);
    out.residues = (0..images.len())
        .flat_map(|k| {
            s.residues.iter().map(move |r| {
                let mut r = r.clone();
                r.chain += (k * s.chains.len()) as u16;
                (r.ca, r.n, r.c, r.o) = (
                    offset(r.ca, k),
                    offset(r.n, k),
                    offset(r.c, k),
                    offset(r.o, k),
                );
                (r.nucleic, r.base) = (offset(r.nucleic, k), offset(r.base, k));
                if k > 0 {
                    // The file's name for a chain is the first copy's.
                    r.label = None;
                }
                r
            })
        })
        .collect();
    out.chains = (0..images.len())
        .flat_map(|k| {
            s.chains.iter().map(move |c| {
                let mut c = c.clone();
                if k > 0 {
                    c.id = format!("{}{}", c.id, k + 1);
                }
                c.residues = c
                    .residues
                    .iter()
                    .map(|r| r + (k * residues) as u32)
                    .collect();
                c
            })
        })
        .collect();
    // Each copy keeps its own bonds. One that reached through a wall of the
    // old cell, shorter that way than across it, joins the neighbouring copy
    // instead, and from the last copy wraps round the new cell as it wrapped
    // round the old.
    let frame = Frame::new(base);
    let through: Vec<[i64; 3]> = s
        .bonds
        .iter()
        .map(|&[a, b]| {
            let Some(frame) = &frame else {
                return [0; 3];
            };
            let (pa, pb) = (s.atoms[a as usize].pos, s.atoms[b as usize].pos);
            let direct: V = std::array::from_fn(|k| pb[k] - pa[k]);
            // The bond the short way round, and the whole cells that saves.
            let shortcut = frame.nearest(pa, pb);
            let saved = std::array::from_fn(|k| direct[k] - shortcut[k]);
            let m = times(&frame.inv, saved).map(|x| x.round() as i64);
            // A bond as long one way as the other, half a cell, stays put.
            if len2(shortcut) < len2(direct) * (1.0 - 1e-4) {
                m
            } else {
                [0; 3]
            }
        })
        .collect();
    let index = |f: [i64; 3]| -> usize {
        let w: [usize; 3] = std::array::from_fn(|i| f[i].rem_euclid(n[i] as i64) as usize);
        (w[0] * n[1] + w[1]) * n[2] + w[2]
    };
    let mut bonds: Vec<[u32; 2]> = images
        .iter()
        .enumerate()
        .flat_map(|(k, f)| {
            s.bonds.iter().zip(&through).map(move |(&[a, b], m)| {
                let other = index(std::array::from_fn(|i| f[i] as i64 - m[i]));
                [a + (k * count) as u32, b + (other * count) as u32]
            })
        })
        .collect();
    // Bonds worked out from distance are worked out again between copies, so
    // atoms that meet across a seam bond as they would anywhere else.
    if s.bonds_inferred && count > 0 {
        bonds.extend(
            crate::bonds::infer(&out.atoms)
                .into_iter()
                .filter(|&[x, y]| x as usize / count != y as usize / count),
        );
        for b in &mut bonds {
            b.sort_unstable();
        }
        bonds.sort_unstable();
        bonds.dedup();
    }
    out.bonds = bonds;
    out.frames = Arc::new(
        s.frames
            .iter()
            .map(|f| {
                let cell = f.cell.unwrap_or(base);
                let mut f = f.clone();
                f.pos = copy_pos(&f.pos, &cell);
                f.cell = Some(grow(&cell));
                f
            })
            .collect(),
    );
    out.cell = Some(grow(&base));
    let times = images.len();
    for p in &mut out.props {
        p.values = p.values.repeat(times);
        p.frames = Arc::new(p.frames.iter().map(|v| v.repeat(times)).collect());
    }
    out.forget_derived();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = "\
ITEM: TIMESTEP
0
ITEM: NUMBER OF ATOMS
2
ITEM: BOX BOUNDS pp pp pp
0.0 10.0
0.0 10.0
0.0 10.0
ITEM: ATOMS id type x y z c_pe
1 1 9.5 5.0 5.0 -1
2 1 5.0 5.0 5.0 -2
ITEM: TIMESTEP
1
ITEM: NUMBER OF ATOMS
2
ITEM: BOX BOUNDS pp pp pp
0.0 10.0
0.0 10.0
0.0 10.0
ITEM: ATOMS id type x y z c_pe
1 1 0.5 5.0 5.0 -1
2 1 5.0 5.0 5.0 -2
";

    fn dump() -> Structure {
        crate::formats::load_bytes("t.lammpstrj", DUMP.as_bytes().to_vec()).unwrap()
    }

    fn close(a: V, b: V) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-4)
    }

    #[test]
    fn an_atom_that_leaves_the_cell_goes_on_rather_than_jumping_back() {
        let mut s = dump();
        unwrap_in_time(&mut s).unwrap();
        assert!(
            close(s.frames[1].pos[0], [10.5, 5.0, 5.0]),
            "{:?}",
            s.frames[1].pos[0]
        );
        // And wrapped, it is back in the cell.
        wrap(&mut s).unwrap();
        assert!(close(s.frames[1].pos[0], [0.5, 5.0, 5.0]));
    }

    #[test]
    fn a_molecule_cut_by_a_wall_is_made_whole() {
        let mut s = dump();
        s.bonds = vec![[0, 1]];
        s.frames = Arc::new(s.frames[..1].to_vec());
        // Atom 2 one cell over from atom 1's neighbour.
        Arc::make_mut(&mut s.frames)[0].pos[1] = [0.2, 5.0, 5.0];
        s.set_frame(0);
        make_whole(&mut s).unwrap();
        assert!(
            close(s.atoms[1].pos, [10.2, 5.0, 5.0]),
            "{:?}",
            s.atoms[1].pos
        );
    }

    #[test]
    fn replicas_fill_a_bigger_cell_and_keep_their_properties() {
        let s = dump();
        let r = replicate(&s, [2, 1, 3]).unwrap();
        assert_eq!(r.atoms.len(), 12);
        assert_eq!(r.cell.unwrap().lengths(), [20.0, 10.0, 30.0]);
        assert_eq!(r.frames.len(), 2);
        assert!(r.frames.iter().all(|f| f.pos.len() == 12));
        assert_eq!(r.props[0].values.len(), 12);
        // The last copy is one cell along x and two along z.
        assert!(
            close(r.atoms[11].pos, [15.0, 5.0, 25.0]),
            "{:?}",
            r.atoms[11].pos
        );
        assert!(r
            .atoms
            .iter()
            .all(|a| (a.residue as usize) < r.residues.len()));
        assert!(replicate(&s, [0, 1, 1]).is_err());
    }

    /// Every pair closer than its covalent radii plus 0.4 Å, over all pairs,
    /// by the rule `bonds::infer` follows on its grid.
    fn bonded_pairs(s: &Structure) -> Vec<[u32; 2]> {
        let mut out = Vec::new();
        for (i, a) in s.atoms.iter().enumerate() {
            for (j, b) in s.atoms.iter().enumerate().skip(i + 1) {
                let (ra, rb) = (a.element.covalent(), b.element.covalent());
                if ra <= 0.0 || rb <= 0.0 || (a.element.is_metal() && b.element.is_metal()) {
                    continue;
                }
                let d = (0..3).map(|k| (a.pos[k] - b.pos[k]).powi(2)).sum::<f32>();
                if d < (ra + rb + 0.4).powi(2) && d > 0.4 * 0.4 {
                    out.push([i as u32, j as u32]);
                }
            }
        }
        out
    }

    fn sorted(bonds: &[[u32; 2]]) -> Vec<[u32; 2]> {
        let mut v: Vec<[u32; 2]> = bonds.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
        v.sort_unstable();
        v
    }

    #[test]
    fn replicated_rock_salt_bonds_across_the_seams_between_copies() {
        let s = crate::formats::load_bytes(
            "rocksalt.cif",
            include_bytes!("../samples/rocksalt.cif").to_vec(),
        )
        .unwrap();
        assert!(s.bonds_inferred);
        assert_eq!(s.atoms.len(), 8);
        let r = replicate(&s, [3, 3, 2]).unwrap();
        assert_eq!(r.atoms.len(), 144);
        // Sites 6 × 6 × 4 apart by half a cell, each joined to the next
        // along every axis: 5·6·4 + 6·5·4 + 6·6·3.
        assert_eq!(r.bonds.len(), 348);
        assert_eq!(sorted(&r.bonds), bonded_pairs(&r));
        // Once, each.
        let mut unique = sorted(&r.bonds);
        unique.dedup();
        assert_eq!(unique.len(), r.bonds.len());
    }

    #[test]
    fn a_bond_through_a_wall_joins_the_next_copy_and_wraps_round_the_last() {
        let mut s = dump();
        s.frames = Arc::new(s.frames[..1].to_vec());
        // Atom 2 sits 0.7 past atom 1's wall: the bond goes through it.
        Arc::make_mut(&mut s.frames)[0].pos[1] = [0.2, 5.0, 5.0];
        s.set_frame(0);
        s.bonds = vec![[0, 1]];
        let r = replicate(&s, [2, 1, 1]).unwrap();
        // Listed bonds are the file's: copied, never added to.
        assert_eq!(sorted(&r.bonds), vec![[0, 3], [1, 2]]);
        let cell = Frame::new(r.cell.unwrap()).unwrap();
        for &[a, b] in &r.bonds {
            let d = cell.nearest(r.atoms[a as usize].pos, r.atoms[b as usize].pos);
            assert!((d[0].abs() - 0.7).abs() < 1e-4 && d[1] == 0.0 && d[2] == 0.0);
        }
        // Atom 1 of the first copy, at 9.5, to atom 2 of the second, at
        // 10.2: straight across the seam, not through the new wall.
        assert!(close(r.atoms[3].pos, [10.2, 5.0, 5.0]));
    }

    /// Every chain's waters are listed under its letter, and are no part of
    /// it: they stay where they are.
    #[test]
    fn a_chains_water_is_not_strung_out_after_it() {
        let mut text = String::from(
            "CRYST1   30.000   30.000   30.000  90.00  90.00  90.00 P 1           1\n",
        );
        let mut line = |name: &str, res: &str, n: usize, p: V, e: &str| {
            text += &format!(
                "ATOM      1 {name} {res} A{n:>4}    {:>8.3}{:>8.3}{:>8.3}  1.00  0.00          {e:>2}\n",
                p[0], p[1], p[2]
            );
        };
        for i in 0..5 {
            // The last two through the wall and back in at the other side.
            line(
                " CA ",
                "GLY",
                i + 1,
                [(21.0 + 3.0 * i as f32) % 30.0, 5.0, 5.0],
                " C",
            );
        }
        let was: Vec<V> = (0..13 * 13 * 13)
            .map(|i| [i * 5 % 13, i / 13 % 13, i / 169].map(|k| 0.5 + 2.25 * k as f32))
            // Clear of the chain, which runs along y = z = 5.
            .filter(|p: &V| (p[1] - 5.0).abs().max((p[2] - 5.0).abs()) > 2.0)
            .collect();
        for (i, p) in was.iter().enumerate() {
            line(" O  ", "HOH", i + 10, *p, " O");
        }
        let mut s = crate::formats::load_bytes("a.pdb", text.into_bytes()).unwrap();
        make_whole(&mut s).unwrap();
        let chain: Vec<f32> = s.atoms[..5].iter().map(|a| a.pos[0]).collect();
        assert_eq!(chain, [21.0, 24.0, 27.0, 30.0, 33.0]);
        assert!(s.atoms[5..].iter().zip(&was).all(|(a, p)| close(a.pos, *p)));
    }

    #[test]
    fn a_water_the_wall_cuts_is_mended_and_bonded() {
        let gro = "w\n    3\n    1SOL     OW    1   0.010   0.500   0.500\n    1SOL    HW1    2   1.920   0.500   0.500\n    1SOL    HW2    3   0.030   0.590   0.500\n   2.00000   2.00000   2.00000\n";
        let mut s = crate::formats::load_bytes("a.gro", gro.as_bytes().to_vec()).unwrap();
        assert_eq!(s.bonds.len(), 1);
        make_whole(&mut s).unwrap();
        assert!(
            close(s.atoms[1].pos, [-0.8, 5.0, 5.0]),
            "{:?}",
            s.atoms[1].pos
        );
        assert_eq!(sorted(&s.bonds), vec![[0, 1], [0, 2]]);
    }

    /// Against every image there is, in cells from upright to nearly flat.
    #[test]
    fn the_nearest_image_is_the_nearest_however_skewed_the_cell() {
        for vectors in [
            [[10.0, 0.0, 0.0], [0.0, 12.0, 0.0], [0.0, 0.0, 9.0]],
            [[10.0, 0.0, 0.0], [5.0, 8.66, 0.0], [5.0, 2.89, 8.16]],
            [[10.0, 0.0, 0.0], [9.0, 4.0, 0.0], [0.0, 0.0, 10.0]],
            [[10.0, 0.0, 0.0], [-9.0, 4.0, 0.0], [8.0, -7.0, 5.0]],
        ] {
            let cell = Cell {
                origin: [0.0; 3],
                vectors,
            };
            let frame = Frame::new(cell).unwrap();
            for i in 0..1000 {
                let f = [i % 10, i / 10 % 10, i / 100].map(|k| k as f32 * 0.17 - 0.8);
                let d = cell.to_cartesian(f);
                let mut least = f32::MAX;
                for a in -5..=5 {
                    for b in -5..=5 {
                        for c in -5..=5 {
                            let s = cell.to_cartesian([a as f32, b as f32, c as f32]);
                            least = least.min(len2(std::array::from_fn(|k| d[k] + s[k])));
                        }
                    }
                }
                let got = frame.shortest(d);
                assert!(
                    (len2(got) - least).abs() < 1e-3 * (1.0 + least),
                    "{vectors:?} {f:?}"
                );
                // And whole cells from where it began.
                let away = frame.fractional(std::array::from_fn(|k| got[k] - d[k]));
                assert!(away.iter().all(|x| (x - x.round()).abs() < 1e-3));
            }
        }
    }

    #[test]
    fn copies_past_what_memory_holds_are_refused() {
        // 1000 atoms over 1000 frames, 10 × 10 × 10 times: twelve gigabytes.
        let mut s = dump();
        let atom = s.atoms[0];
        s.atoms = vec![atom; 1000];
        for p in &mut s.props {
            p.values = vec![0.0; 1000];
        }
        let one = crate::protein::Snapshot {
            step: None,
            pos: vec![[0.0; 3]; 1000],
            cell: s.cell,
        };
        s.frames = Arc::new(vec![one; 1000]);
        let e = replicate(&s, [10, 10, 10]).err().unwrap().to_string();
        assert!(e.contains("GB"), "{e}");
        assert!(replicate(&s, [2, 1, 1]).is_ok());
        assert!(replicate(&s, [usize::MAX, 2, 2]).is_err());
    }
}
