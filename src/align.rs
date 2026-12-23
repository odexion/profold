//! Structural superposition.
//!
//! Kabsch by way of Horn's quaternion form: build the 4x4 correlation matrix
//! from the matched alpha carbons and take the eigenvector of its largest
//! eigenvalue. That avoids needing a general SVD, and unlike the determinant
//! fix-up on a rotation matrix it can never fall into a reflection.

use std::collections::HashMap;

use anyhow::{bail, Result};
use rayon::prelude::*;

use crate::protein::Structure;
use crate::tmalign;

/// Reference colour, and the prediction laid over it.
pub const REFERENCE_TINT: [f32; 3] = [0.36, 0.46, 0.64];
pub const PREDICTION_TINT: [f32; 3] = [0.88, 0.49, 0.22];

// The fold plugin's own comparison, residue i against residue i.
#[cfg_attr(not(feature = "simplefold"), allow(dead_code))]
pub struct Fit {
    /// Root-mean-square deviation over the matched alpha carbons, in angstrom.
    pub rmsd: f32,
    pub matched: usize,
}

/// Move `prediction` onto `reference` and record how far apart they end up.
///
/// The prediction was folded from the reference's own sequence, so residue *i*
/// of one is residue *i* of the other and no sequence alignment is needed.
#[cfg_attr(not(feature = "simplefold"), allow(dead_code))]
pub fn superimpose(reference: &mut Structure, prediction: &mut Structure) -> Result<Fit> {
    let (ref_res, _) = reference.primary_chain();
    let pred_res: Vec<u32> = prediction
        .residues
        .iter()
        .enumerate()
        .filter(|(_, r)| r.ca.is_some())
        .map(|(i, _)| i as u32)
        .collect();

    let n = ref_res.len().min(pred_res.len());
    if n < 3 {
        bail!("not enough matched residues to superimpose");
    }

    let ca = |s: &Structure, ri: u32| s.atoms[s.residues[ri as usize].ca.unwrap() as usize].pos;
    let q: Vec<[f64; 3]> = ref_res[..n]
        .iter()
        .map(|&ri| ca(reference, ri).map(f64::from))
        .collect();
    let p: Vec<[f64; 3]> = pred_res[..n]
        .iter()
        .map(|&ri| ca(prediction, ri).map(f64::from))
        .collect();

    let (r, cp, cq) = kabsch(&p, &q);

    // Apply to every atom, not just the matched ones.
    for atom in &mut prediction.atoms {
        let v = [
            f64::from(atom.pos[0]) - cp[0],
            f64::from(atom.pos[1]) - cp[1],
            f64::from(atom.pos[2]) - cp[2],
        ];
        for i in 0..3 {
            atom.pos[i] = (r[i][0] * v[0] + r[i][1] * v[1] + r[i][2] * v[2] + cq[i]) as f32;
        }
    }

    // Per-residue deviation, recorded on both so either can be coloured by it.
    reference.deviation = vec![-1.0; reference.residues.len()];
    prediction.deviation = vec![-1.0; prediction.residues.len()];
    let mut total = 0.0f64;
    for k in 0..n {
        let a = ca(prediction, pred_res[k]);
        let b = ca(reference, ref_res[k]);
        let d = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
        total += f64::from(d) * f64::from(d);
        reference.deviation[ref_res[k] as usize] = d;
        prediction.deviation[pred_res[k] as usize] = d;
    }

    Ok(Fit {
        rmsd: (total / n as f64).sqrt() as f32,
        matched: n,
    })
}

/// The rotation that best lays points `p` over points `q`, after moving
/// each to its centroid; and the two centroids.
pub(crate) fn kabsch(p: &[[f64; 3]], q: &[[f64; 3]]) -> ([[f64; 3]; 3], [f64; 3], [f64; 3]) {
    let cp = centroid(p);
    let cq = centroid(q);

    // Correlation of the centred point sets.
    let mut s = [[0.0f64; 3]; 3];
    for (a, b) in p.iter().zip(q) {
        for i in 0..3 {
            for j in 0..3 {
                s[i][j] += (a[i] - cp[i]) * (b[j] - cq[j]);
            }
        }
    }

    let f = [
        [
            s[0][0] + s[1][1] + s[2][2],
            s[1][2] - s[2][1],
            s[2][0] - s[0][2],
            s[0][1] - s[1][0],
        ],
        [
            s[1][2] - s[2][1],
            s[0][0] - s[1][1] - s[2][2],
            s[0][1] + s[1][0],
            s[0][2] + s[2][0],
        ],
        [
            s[2][0] - s[0][2],
            s[0][1] + s[1][0],
            -s[0][0] + s[1][1] - s[2][2],
            s[1][2] + s[2][1],
        ],
        [
            s[0][1] - s[1][0],
            s[0][2] + s[2][0],
            s[1][2] + s[2][1],
            -s[0][0] - s[1][1] + s[2][2],
        ],
    ];

    let (values, vectors) = jacobi(f);
    let best = (0..4)
        .max_by(|a, b| values[*a].total_cmp(&values[*b]))
        .unwrap();
    let quat = [
        vectors[0][best],
        vectors[1][best],
        vectors[2][best],
        vectors[3][best],
    ];
    let r = rotation(quat);
    (r, cp, cq)
}

/// A rigid motion: a turn about one point, which is carried to another.
#[derive(Clone, Copy, Debug)]
pub struct Transform {
    turn: [[f64; 3]; 3],
    from: [f64; 3],
    to: [f64; 3],
}

impl Transform {
    pub const IDENTITY: Self = Transform {
        turn: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        from: [0.0; 3],
        to: [0.0; 3],
    };

    pub fn apply(&self, p: [f64; 3]) -> [f64; 3] {
        let (r, c) = (&self.turn, &self.from);
        let v = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
        std::array::from_fn(|i| r[i][0] * v[0] + r[i][1] * v[1] + r[i][2] * v[2] + self.to[i])
    }
}

/// From what `kabsch` returns.
impl From<([[f64; 3]; 3], [f64; 3], [f64; 3])> for Transform {
    fn from((turn, from, to): ([[f64; 3]; 3], [f64; 3], [f64; 3])) -> Self {
        Transform { turn, from, to }
    }
}

/// How the residues of two structures are paired.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Method {
    /// By aligning their sequences, then letting go of outliers.
    #[default]
    Sequence,
    /// By the shape of their backbones alone, one chain over another.
    Structure,
}

impl Method {
    pub fn label(self) -> &'static str {
        match self {
            Method::Sequence => "sequence",
            Method::Structure => "structure",
        }
    }

    /// The fewest residues a chain can be aligned with.
    pub fn shortest(self) -> usize {
        match self {
            Method::Sequence => 3,
            Method::Structure => tmalign::SHORTEST,
        }
    }
}

/// How to lay one structure over another. A chain left out is chosen: by
/// sequence, every chain that has a counterpart; by structure, the pair of
/// chains most alike.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Options {
    pub method: Method,
    /// Chains by index, of the structure that stays and the one that moves.
    pub reference: Option<usize>,
    pub mobile: Option<usize>,
}

/// How well two unrelated structures were laid over each other.
#[derive(Clone, Debug)]
pub struct Overlay {
    /// What was asked for.
    pub options: Options,
    /// The chains paired, the reference's first.
    pub chains: Vec<(usize, usize)>,
    /// Over the matched pairs, in angstrom.
    pub rmsd: f32,
    /// The pairs the fit kept, once outliers were let go.
    pub matched: usize,
    /// The pairs the alignment found.
    pub aligned: usize,
    /// Of those, how many are the same residue.
    pub identical: usize,
    /// TM-score by the length of the reference's chain, and of the mobile
    /// one's. Only when aligned by structure.
    pub tm: Option<[f32; 2]>,
    /// The residues paired, the reference's first, in order along each pair
    /// of chains.
    pub pairs: Vec<(usize, usize)>,
    /// Which of those the fit kept, and the RMSD is over.
    pub fitted: Vec<bool>,
}

/// What a chain goes by: its letter, or its place where the file has none.
pub fn chain_name(s: &Structure, chain: usize) -> String {
    match s.chains.get(chain).map(|c| c.id.trim()) {
        Some(id) if !id.is_empty() => id.to_string(),
        _ => (chain + 1).to_string(),
    }
}

/// A chain's residues that have an alpha carbon, in order.
pub fn traced(s: &Structure, chain: usize) -> Vec<usize> {
    s.chains[chain]
        .residues
        .iter()
        .map(|&r| r as usize)
        .filter(|&r| s.residues[r].ca.is_some())
        .collect()
}

fn alpha(s: &Structure, r: usize) -> [f64; 3] {
    s.atoms[s.residues[r].ca.unwrap() as usize]
        .pos
        .map(f64::from)
}

/// A chain in the running to be paired.
struct Candidate {
    chain: usize,
    residues: Vec<usize>,
    codes: Vec<char>,
}

/// The chain asked for, or every chain long enough to align.
fn candidates(s: &Structure, asked: Option<usize>, least: usize) -> Result<Vec<Candidate>> {
    if let Some(c) = asked.filter(|&c| c >= s.chains.len()) {
        bail!("{} has no chain {}", s.id, c + 1);
    }
    let out: Vec<Candidate> = (0..s.chains.len())
        .filter(|&c| asked.is_none_or(|a| a == c))
        .map(|chain| {
            let residues = traced(s, chain);
            let codes = residues.iter().map(|&r| s.residues[r].code).collect();
            Candidate {
                chain,
                residues,
                codes,
            }
        })
        .filter(|c| c.residues.len() >= least)
        .collect();
    if out.is_empty() {
        match asked {
            Some(c) => bail!(
                "chain {} of {} is too short to align: it needs {least} amino acids",
                chain_name(s, c),
                s.id
            ),
            None => bail!("{} has no protein chain of {least} amino acids", s.id),
        }
    }
    Ok(out)
}

/// For each chain, the first with the same sequence, so copies are aligned
/// only once.
fn originals(of: &[Candidate]) -> Vec<usize> {
    (0..of.len())
        .map(|i| (0..i).find(|&k| of[k].codes == of[i].codes).unwrap_or(i))
        .collect()
}

/// Every pair of an original of one side with an original of the other.
fn distinct(a: &[usize], b: &[usize]) -> Vec<(usize, usize)> {
    let own = |v: &[usize]| -> Vec<usize> { (0..v.len()).filter(|&i| v[i] == i).collect() };
    let (a, b) = (own(a), own(b));
    a.iter()
        .flat_map(|&i| b.iter().map(move |&j| (i, j)))
        .collect()
}

/// Move `mobile` onto `reference`, chain over chain, and note on both how
/// far apart each pair of residues ends up.
pub fn overlay(
    reference: &mut Structure,
    mobile: &mut Structure,
    options: Options,
) -> Result<Overlay> {
    let least = options.method.shortest();
    let a = candidates(reference, options.reference, least)?;
    let b = candidates(mobile, options.mobile, least)?;
    let (transform, mut done) = match options.method {
        Method::Sequence => by_sequence(reference, mobile, &a, &b, options)?,
        Method::Structure => by_structure(reference, mobile, &a, &b, options)?,
    };
    done.identical = done
        .pairs
        .iter()
        .filter(|(a, b)| reference.residues[*a].code == mobile.residues[*b].code)
        .count();
    for atom in &mut mobile.atoms {
        atom.pos = transform.apply(atom.pos.map(f64::from)).map(|v| v as f32);
    }
    reference.deviation = vec![-1.0; reference.residues.len()];
    mobile.deviation = vec![-1.0; mobile.residues.len()];
    for &(a, b) in &done.pairs {
        let d = distance(alpha(reference, a), alpha(mobile, b)) as f32;
        reference.deviation[a] = d;
        mobile.deviation[b] = d;
    }
    Ok(done)
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Pair chains one to one, the best aligned first, and fit all their pairs
/// at once, as PyMOL's `align` does: pair residues by a sequence alignment,
/// superpose their alpha carbons, then drop the pairs that stay far apart
/// and fit again, so a moved domain or a mismatch does not drag the whole
/// off.
fn by_sequence(
    reference: &Structure,
    mobile: &Structure,
    a: &[Candidate],
    b: &[Candidate],
    options: Options,
) -> Result<(Transform, Overlay)> {
    let (oa, ob) = (originals(a), originals(b));
    let aligned: HashMap<(usize, usize), (i32, Vec<(usize, usize)>)> = distinct(&oa, &ob)
        .into_par_iter()
        .map(|(i, j)| ((i, j), align_sequences(&a[i].codes, &b[j].codes)))
        .collect();
    let of = |i: usize, j: usize| &aligned[&(oa[i], ob[j])];
    let mut order: Vec<(usize, usize)> = (0..a.len())
        .flat_map(|i| (0..b.len()).map(move |j| (i, j)))
        .collect();
    // A stable sort: copies keep the order of the file, A on A, B on B.
    order.sort_by_key(|&(i, j)| std::cmp::Reverse(of(i, j).0));
    let one = options.reference.is_some() || options.mobile.is_some();
    let (mut used_a, mut used_b) = (vec![false; a.len()], vec![false; b.len()]);
    let mut chosen: Vec<(usize, usize)> = Vec::new();
    for (i, j) in order {
        if used_a[i] || used_b[j] {
            continue;
        }
        // Past the best pair, only chains that are plainly relatives.
        if !chosen.is_empty() {
            let pairs = &of(i, j).1;
            let same = pairs
                .iter()
                .filter(|&&(x, y)| a[i].codes[x] == b[j].codes[y])
                .count();
            let short = a[i].codes.len().min(b[j].codes.len());
            if one || pairs.len() * 2 < short || same * 10 < pairs.len() * 3 {
                continue;
            }
        }
        (used_a[i], used_b[j]) = (true, true);
        chosen.push((i, j));
    }
    chosen.sort();
    let pairs: Vec<(usize, usize)> = chosen
        .iter()
        .flat_map(|&(i, j)| {
            let on = move |&(x, y): &(usize, usize)| (a[i].residues[x], b[j].residues[y]);
            of(i, j).1.iter().map(on)
        })
        .collect();
    if pairs.len() < 3 {
        bail!("sequence identity is too low for superposition; align by structure instead");
    }

    let points: Vec<([f64; 3], [f64; 3])> = pairs
        .iter()
        .map(|&(a, b)| (alpha(reference, a), alpha(mobile, b)))
        .collect();
    let mut kept: Vec<usize> = (0..pairs.len()).collect();
    let mut fit = Transform::IDENTITY;
    for _ in 0..5 {
        let (q, p): (Vec<_>, Vec<_>) = kept.iter().map(|&k| points[k]).unzip();
        fit = kabsch(&p, &q).into();
        let d: Vec<f64> = kept
            .iter()
            .map(|&k| distance(fit.apply(points[k].1), points[k].0))
            .collect();
        let rmsd = (d.iter().map(|d| d * d).sum::<f64>() / d.len() as f64).sqrt();
        // Twice the deviation, or 2 Å for a fit already close.
        let cut = (2.0 * rmsd).max(2.0);
        let next: Vec<_> = kept
            .iter()
            .zip(&d)
            .filter(|(_, d)| **d <= cut)
            .map(|(k, _)| *k)
            .collect();
        if next.len() == kept.len() || next.len() < 3 {
            break;
        }
        kept = next;
    }
    let total: f64 = kept
        .iter()
        .map(|&k| distance(fit.apply(points[k].1), points[k].0).powi(2))
        .sum();
    let mut fitted = vec![false; pairs.len()];
    for &k in &kept {
        fitted[k] = true;
    }
    let done = Overlay {
        options,
        chains: chosen
            .iter()
            .map(|&(i, j)| (a[i].chain, b[j].chain))
            .collect(),
        rmsd: (total / kept.len() as f64).sqrt() as f32,
        matched: kept.len(),
        aligned: pairs.len(),
        identical: 0,
        tm: None,
        pairs,
        fitted,
    };
    Ok((fit, done))
}

/// The pair of chains with the highest TM-score, the mean of the two each
/// gives by its own length, laid over each other by shape.
fn by_structure(
    reference: &Structure,
    mobile: &Structure,
    a: &[Candidate],
    b: &[Candidate],
    options: Options,
) -> Result<(Transform, Overlay)> {
    let points = |s: &Structure, of: &[Candidate]| -> Vec<Vec<[f64; 3]>> {
        of.iter()
            .map(|c| c.residues.iter().map(|&r| alpha(s, r)).collect())
            .collect()
    };
    let (pa, pb) = (points(reference, a), points(mobile, b));
    let tries: Vec<(usize, usize, tmalign::Fit)> = distinct(&originals(a), &originals(b))
        .into_par_iter()
        .filter_map(|(i, j)| Some((i, j, tmalign::align(&pa[i], &pb[j])?)))
        .collect();
    let Some((i, j, fit)) = tries.into_iter().reduce(|best, next| {
        // The first of equals, so the choice does not hang on rounding.
        if next.2.tm[0] + next.2.tm[1] > best.2.tm[0] + best.2.tm[1] + 1e-9 {
            next
        } else {
            best
        }
    }) else {
        bail!("the chains have no shape in common to superimpose");
    };
    let done = Overlay {
        options,
        chains: vec![(a[i].chain, b[j].chain)],
        rmsd: fit.rmsd as f32,
        matched: fit.pairs.len(),
        aligned: fit.pairs.len(),
        identical: 0,
        tm: Some(fit.tm.map(|t| t as f32)),
        pairs: fit
            .pairs
            .iter()
            .map(|&(x, y)| (a[i].residues[x], b[j].residues[y]))
            .collect(),
        fitted: vec![true; fit.pairs.len()],
    };
    Ok((fit.transform, done))
}

/// How alike two residues are, by one-letter code: a match scores best,
/// residues of a kind (hydrophobic, aromatic, acidic, basic, small polar)
/// a little, anything else counts against.
fn likeness(a: char, b: char) -> i32 {
    if a == b {
        return if a == 'X' { 0 } else { 5 };
    }
    const KINDS: [&str; 6] = ["AVLIMC", "FWYH", "DE", "KR", "STNQ", "GP"];
    if KINDS.iter().any(|k| k.contains(a) && k.contains(b)) {
        1
    } else {
        -2
    }
}

/// A global alignment of two sequences, Gotoh's: Needleman and Wunsch with
/// a gap costing more to open than to grow, and nothing for overhanging
/// ends, so a domain finds its place in a longer chain. Returns the score and
/// the pairs.
pub fn align_sequences(a: &[char], b: &[char]) -> (i32, Vec<(usize, usize)>) {
    const OPEN: i32 = -10;
    const EXTEND: i32 = -1;
    const NONE: i32 = i32::MIN / 4;
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return (0, Vec::new());
    }
    // Best scores ending in a match, a gap in b, a gap in a.
    let w = m + 1;
    let mut h = vec![NONE; (n + 1) * w];
    let mut e = vec![NONE; (n + 1) * w];
    let mut f = vec![NONE; (n + 1) * w];
    // Free end gaps: any start along either edge costs nothing.
    for i in 0..=n {
        h[i * w] = 0;
    }
    for j in 0..=m {
        h[j] = 0;
    }
    for i in 1..=n {
        for j in 1..=m {
            let k = i * w + j;
            e[k] = (h[k - w] + OPEN).max(e[k - w] + EXTEND);
            f[k] = (h[k - 1] + OPEN).max(f[k - 1] + EXTEND);
            let diag = h[k - w - 1] + likeness(a[i - 1], b[j - 1]);
            h[k] = diag.max(e[k]).max(f[k]);
        }
    }
    // Start the trace from the best score on the last row or column.
    let mut best = (h[n * w + m], n, m);
    for i in 0..=n {
        if h[i * w + m] > best.0 {
            best = (h[i * w + m], i, m);
        }
    }
    for j in 0..=m {
        if h[n * w + j] > best.0 {
            best = (h[n * w + j], n, j);
        }
    }
    let (score, mut i, mut j) = best;
    let mut pairs = Vec::new();
    // 0 in a match, 1 in a gap in b, 2 in a gap in a.
    let mut state = 0;
    while i > 0 && j > 0 {
        let k = i * w + j;
        match state {
            0 => {
                if h[k] == e[k] {
                    state = 1;
                } else if h[k] == f[k] {
                    state = 2;
                } else {
                    pairs.push((i - 1, j - 1));
                    i -= 1;
                    j -= 1;
                }
            }
            1 => {
                if e[k] != e[k - w] + EXTEND {
                    state = 0;
                }
                i -= 1;
            }
            _ => {
                if f[k] != f[k - 1] + EXTEND {
                    state = 0;
                }
                j -= 1;
            }
        }
    }
    pairs.reverse();
    (score, pairs)
}

fn centroid(v: &[[f64; 3]]) -> [f64; 3] {
    let mut c = [0.0; 3];
    for p in v {
        for i in 0..3 {
            c[i] += p[i];
        }
    }
    for x in &mut c {
        *x /= v.len() as f64;
    }
    c
}

fn rotation(q: [f64; 4]) -> [[f64; 3]; 3] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    let (w, x, y, z) = (q[0] / n, q[1] / n, q[2] / n, q[3] / n);
    [
        [
            w * w + x * x - y * y - z * z,
            2.0 * (x * y - w * z),
            2.0 * (x * z + w * y),
        ],
        [
            2.0 * (x * y + w * z),
            w * w - x * x + y * y - z * z,
            2.0 * (y * z - w * x),
        ],
        [
            2.0 * (x * z - w * y),
            2.0 * (y * z + w * x),
            w * w - x * x - y * y + z * z,
        ],
    ]
}

/// Cyclic Jacobi for a symmetric 4x4. Returns the eigenvalues and, as columns,
/// their eigenvectors.
fn jacobi(mut a: [[f64; 4]; 4]) -> ([f64; 4], [[f64; 4]; 4]) {
    let mut v = [[0.0f64; 4]; 4];
    for (i, row) in v.iter_mut().enumerate() {
        row[i] = 1.0;
    }

    for _ in 0..64 {
        let off = (0..4)
            .flat_map(|i| (i + 1..4).map(move |j| (i, j)))
            .map(|(i, j)| a[i][j] * a[i][j])
            .sum::<f64>();
        if off < 1e-24 {
            break;
        }
        for p in 0..3 {
            for q in p + 1..4 {
                if a[p][q].abs() < 1e-30 {
                    continue;
                }
                let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;

                for k in 0..4 {
                    let (akp, akq) = (a[k][p], a[k][q]);
                    a[k][p] = c * akp - s * akq;
                    a[k][q] = s * akp + c * akq;
                }
                for k in 0..4 {
                    let (apk, aqk) = (a[p][k], a[q][k]);
                    a[p][k] = c * apk - s * aqk;
                    a[q][k] = s * apk + c * aqk;
                }
                for k in 0..4 {
                    let (vkp, vkq) = (v[k][p], v[k][q]);
                    v[k][p] = c * vkp - s * vkq;
                    v[k][q] = s * vkp + c * vkq;
                }
            }
        }
    }

    ([a[0][0], a[1][1], a[2][2], a[3][3]], v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str) -> Structure {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("samples")
            .join(name);
        crate::formats::load_bytes(name, std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn sequences_align_round_an_insertion() {
        let a: Vec<char> = "MKTAYIAKQRQISFVKSHFSRQ".chars().collect();
        let b: Vec<char> = "MKTAYIAKQGGGRQISFVKSHFSRQ".chars().collect();
        let (_, pairs) = align_sequences(&a, &b);
        assert_eq!(pairs.len(), a.len());
        assert!(pairs.iter().all(|&(i, j)| a[i] == b[j]));
        // A fragment finds its place in the longer chain.
        let frag: Vec<char> = "ISFVKSH".chars().collect();
        let (_, pairs) = align_sequences(&frag, &a);
        assert_eq!(pairs.first(), Some(&(0, 11)));
        assert_eq!(pairs.len(), frag.len());
    }

    /// The same structure, turned a quarter about z and shifted.
    fn moved(s: &Structure) -> Structure {
        let mut s = s.clone();
        for a in &mut s.atoms {
            let [x, y, z] = a.pos;
            a.pos = [-y + 20.0, x - 5.0, z + 3.0];
        }
        s
    }

    fn by(method: Method, reference: Option<usize>, mobile: Option<usize>) -> Options {
        Options {
            method,
            reference,
            mobile,
        }
    }

    /// Every pair joins the chains said to be paired, going forward in both.
    fn stays_in_its_chains(r: &Structure, m: &Structure, fit: &Overlay) {
        let mut last: HashMap<(u16, u16), (usize, usize)> = HashMap::new();
        for &(a, b) in &fit.pairs {
            let on = (r.residues[a].chain, m.residues[b].chain);
            assert!(fit.chains.contains(&(on.0 as usize, on.1 as usize)));
            if let Some((x, y)) = last.insert(on, (a, b)) {
                assert!(a > x && b > y, "{a} {b} after {x} {y}");
            }
        }
    }

    #[test]
    fn a_structure_moved_away_comes_back_onto_itself() {
        let reference = sample("4hhb.pdb.gz");
        for method in [Method::Sequence, Method::Structure] {
            let (mut r, mut m) = (reference.clone(), moved(&reference));
            let fit = overlay(&mut r, &mut m, by(method, None, None)).unwrap();
            assert!(fit.rmsd < 0.01, "{}", fit.rmsd);
            assert_eq!(fit.identical, fit.aligned);
            stays_in_its_chains(&r, &m, &fit);
            let far = reference
                .atoms
                .iter()
                .zip(&m.atoms)
                .map(|(a, b)| distance(a.pos.map(f64::from), b.pos.map(f64::from)))
                .fold(0.0, f64::max);
            assert!(far < 0.01, "{far}");
            match method {
                Method::Sequence => {
                    assert_eq!(fit.chains, [(0, 0), (1, 1), (2, 2), (3, 3)]);
                    assert_eq!(fit.aligned, 574);
                }
                Method::Structure => {
                    assert_eq!(fit.chains.len(), 1);
                    let tm = fit.tm.unwrap();
                    assert!(tm.iter().all(|t| (t - 1.0).abs() < 1e-5), "{tm:?}");
                }
            }
        }
    }

    #[test]
    fn haemoglobin_alpha_lies_on_beta() {
        // Alpha and beta chains are 43% identical and fold the same way.
        let s = sample("4hhb.pdb.gz");
        for method in [Method::Sequence, Method::Structure] {
            let (mut r, mut m) = (s.clone(), s.clone());
            let fit = overlay(&mut r, &mut m, by(method, Some(0), Some(1))).unwrap();
            assert_eq!(fit.chains, [(0, 1)]);
            stays_in_its_chains(&r, &m, &fit);
            assert!(fit.aligned > 120, "{}", fit.aligned);
            assert!(fit.rmsd < 2.0, "{}", fit.rmsd);
            assert!(fit.identical * 100 / fit.aligned > 35);
        }
    }

    #[test]
    fn by_structure_agrees_with_us_align() {
        // What US-align (version 20261019) says of the bundled samples with
        // `-chain1 A -chain2 B -ter 2 -mol prot -outfmt 2`: TM-score by the
        // first chain's length and the second's, RMSD and aligned length.
        let known = [
            ("4hhb.pdb.gz", 0, 1, [0.9042, 0.8756], 1.41, 139),
            ("9sv9.pdb.gz", 0, 1, [0.9970, 0.9944], 0.43, 381),
        ];
        for (file, a, b, tm, rmsd, aligned) in known {
            let s = sample(file);
            let on = by(Method::Structure, Some(a), Some(b));
            let fit = overlay(&mut s.clone(), &mut s.clone(), on).unwrap();
            let ours = fit.tm.unwrap();
            assert!((0..2).all(|k| (ours[k] - tm[k]).abs() < 1e-4), "{ours:?}");
            assert!((fit.rmsd - rmsd).abs() < 0.006, "{}", fit.rmsd);
            assert_eq!(fit.aligned, aligned);
        }
    }

    #[test]
    fn shape_alone_pairs_chains_whose_sequences_say_nothing() {
        // The beta chain with every residue made another: by shape, nothing
        // has changed.
        let s = sample("4hhb.pdb.gz");
        let mut masked = s.clone();
        for r in masked.residues.iter_mut().filter(|r| r.ca.is_some()) {
            r.code = if r.code == 'W' { 'Y' } else { 'W' };
        }
        let on = by(Method::Structure, Some(0), Some(1));
        let plain = overlay(&mut s.clone(), &mut s.clone(), on).unwrap();
        let fit = overlay(&mut s.clone(), &mut masked, on).unwrap();
        assert_eq!(fit.pairs, plain.pairs);
        assert_eq!(fit.tm, plain.tm);
        assert!(fit.identical * 20 < fit.aligned, "{}", fit.identical);
    }

    #[test]
    fn the_chain_asked_for_is_the_chain_paired() {
        let s = sample("4hhb.pdb.gz");
        for method in [Method::Sequence, Method::Structure] {
            // Alpha C finds an alpha chain, and not a beta one.
            let fit = overlay(&mut s.clone(), &mut s.clone(), by(method, None, Some(2))).unwrap();
            assert_eq!(fit.chains, [(0, 2)]);
            let fit = overlay(&mut s.clone(), &mut s.clone(), by(method, Some(3), None)).unwrap();
            assert_eq!(fit.chains, [(3, 1)]);
        }
        let missing = overlay(
            &mut s.clone(),
            &mut s.clone(),
            by(Method::Structure, Some(9), None),
        );
        assert!(missing.is_err());
    }

    #[test]
    fn a_chain_too_short_is_refused() {
        let s = sample("1crn.pdb.gz");
        let mut stub = s.clone();
        for r in stub.residues.iter_mut().skip(2) {
            r.ca = None;
        }
        for method in [Method::Sequence, Method::Structure] {
            let on = by(method, None, None);
            assert!(overlay(&mut s.clone(), &mut stub.clone(), on).is_err());
            assert!(overlay(&mut stub.clone(), &mut s.clone(), on).is_err());
        }
    }
}
