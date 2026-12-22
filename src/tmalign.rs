//! Laying one chain over another by shape alone, for relatives whose
//! sequences no longer show it.
//!
//! Written from the published method, not from its code: Zhang & Skolnick,
//! "TM-align: a protein structure alignment algorithm based on the TM-score",
//! Nucleic Acids Res. 33, 2302 (2005), with the TM-score of Zhang & Skolnick,
//! Proteins 57, 702 (2004). Several first guesses at which residues pair
//! (sliding one chain along the other, matching secondary structure, laying
//! short pieces over each other) are each refined by turns: superpose the
//! pairs, then pair again by dynamic programming on how close residues came.
//! The guess that ends with the highest TM-score wins.

use rayon::prelude::*;

use crate::align::{kabsch, Transform};

type P3 = [f64; 3];
/// Residue `.0` of the fixed chain against residue `.1` of the moving one.
type Pairs = Vec<(usize, usize)>;

/// Fewer residues than this have no shape to go by.
pub const SHORTEST: usize = 5;

pub struct Fit {
    /// Moves the second chain onto the first.
    pub transform: Transform,
    /// The residues paired, in order, none too far apart to mean anything.
    pub pairs: Pairs,
    /// TM-score by the first chain's length, and by the second's.
    pub tm: [f64; 2],
    /// Of the pairs, superposed on their own as well as they can be.
    pub rmsd: f64,
}

/// The distance at which a pair counts half, so that a score means the same
/// at every length.
pub fn d0(length: usize) -> f64 {
    if length <= 21 {
        0.5
    } else {
        (1.24 * (length as f64 - 15.0).cbrt() - 1.8).max(0.5)
    }
}

fn dist2(a: &P3, b: &P3) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

/// What the search goes by; the same for every guess at one pair of chains.
struct Search {
    norm: f64,
    /// Half-score distance while searching, looser than the final one.
    d0: f64,
    /// Pairs this close steer the superposition.
    near: f64,
    /// Pairs farther than this are no pairs.
    far: f64,
}

impl Search {
    fn new(n: usize, m: usize) -> Self {
        let short = n.min(m);
        let base = if short <= 19 {
            0.168
        } else {
            1.24 * (short as f64 - 15.0).cbrt() - 1.8
        };
        let d0 = base + 0.8;
        Search {
            norm: short as f64,
            d0,
            near: d0.clamp(4.5, 8.0),
            far: 1.5 * (short as f64).powf(0.3) + 3.5,
        }
    }
}

/// The superposition of paired points `q` onto `p` with the highest
/// TM-score, and that score. Tried from pieces of the pairing at every
/// length and every `step`th place, each grown to the pairs it brings near.
fn best_superposition(
    p: &[P3],
    q: &[P3],
    norm: f64,
    d0: f64,
    near: f64,
    far: Option<f64>,
    step: usize,
) -> (f64, Transform) {
    let n = p.len();
    let mut starts = Vec::new();
    let mut len = n;
    let shortest = n.min(4);
    for k in 0..6 {
        let len_now = if k == 5 { shortest } else { len.max(shortest) };
        let last = n - len_now;
        starts.extend((0..last).step_by(step).chain([last]).map(|s| (s, len_now)));
        if len_now == shortest {
            break;
        }
        len /= 2;
    }
    let from = |&(start, len): &(usize, usize)| -> (f64, Transform) {
        let (mut a, mut b) = (Vec::with_capacity(n), Vec::with_capacity(n));
        let mut d = vec![0.0; n];
        let mut best = (-1.0, Transform::IDENTITY);
        let mut chosen: Vec<usize> = (start..start + len).collect();
        for round in 0..21 {
            a.clear();
            b.clear();
            a.extend(chosen.iter().map(|&k| p[k]));
            b.extend(chosen.iter().map(|&k| q[k]));
            let t = Transform::from(kabsch(&b, &a));
            let mut score = 0.0;
            for k in 0..n {
                d[k] = dist2(&p[k], &t.apply(q[k]));
                if far.is_none_or(|f| d[k] <= f * f) {
                    score += 1.0 / (1.0 + d[k] / (d0 * d0));
                }
            }
            score /= norm;
            if score > best.0 {
                best = (score, t);
            }
            let mut cut = if round == 0 { near } else { near + 1.0 };
            let next = loop {
                let next: Vec<usize> = (0..n).filter(|&k| d[k] < cut * cut).collect();
                if next.len() >= 3.min(n) {
                    break next;
                }
                cut += 0.5;
            };
            if next == chosen {
                break;
            }
            chosen = next;
        }
        best
    };
    // The first of equals, however the work was shared out.
    let first_best = |a: (f64, Transform), b: (f64, Transform)| if b.0 > a.0 { b } else { a };
    if starts.len() * n > 20_000 {
        let all: Vec<_> = starts.par_iter().map(from).collect();
        all.into_iter().reduce(first_best).unwrap()
    } else {
        starts.iter().map(from).reduce(first_best).unwrap()
    }
}

/// Working memory for `pair_up`, kept between calls.
#[derive(Default)]
struct Table {
    /// Best score ending in a pair, and ending in a gap, for the row above.
    paired: Vec<f64>,
    gapped: Vec<f64>,
    /// How each cell was reached: whether its pair came after a gap, and
    /// whether its gap came from the left, not above, and opened there.
    how: Vec<u8>,
}

const AFTER_GAP: u8 = 1;
const FROM_LEFT: u8 = 2;
const OPENED: u8 = 4;

/// The pairing, in order along both chains, with the highest total `score`.
/// A gap costs `open` however long it is; overhanging ends cost nothing.
fn pair_up(
    n: usize,
    m: usize,
    open: f64,
    table: &mut Table,
    mut score_row: impl FnMut(usize, &mut [f64]),
) -> Pairs {
    const NONE: f64 = f64::NEG_INFINITY;
    let w = m + 1;
    let Table {
        paired,
        gapped,
        how,
    } = table;
    paired.clear();
    paired.resize(w, NONE);
    gapped.clear();
    gapped.resize(w, 0.0);
    how.clear();
    how.resize((n + 1) * w, 0);
    let mut row = vec![0.0; m];
    let mut end = (0.0, 0, 0);
    for i in 1..=n {
        score_row(i - 1, &mut row);
        let (mut diag_p, mut diag_g) = (paired[0], gapped[0]);
        paired[0] = NONE;
        gapped[0] = 0.0;
        let (mut left_p, mut left_g) = (NONE, 0.0);
        let cells = row
            .iter()
            .zip(&mut paired[1..])
            .zip(&mut gapped[1..])
            .zip(&mut how[i * w + 1..(i + 1) * w]);
        // No branches: this is where the time goes on long chains.
        for (((score, up_p), up_g), how) in cells {
            let after_gap = diag_g > diag_p;
            let pair = if after_gap { diag_g } else { diag_p } + score;
            // A gap opened or carried on, from above or from the left.
            let (new_above, new_left) = (*up_p + open, left_p + open);
            let above_opened = new_above > *up_g;
            let above = if above_opened { new_above } else { *up_g };
            let left_opened = new_left > left_g;
            let left = if left_opened { new_left } else { left_g };
            let from_left = left > above;
            let gap = if from_left { left } else { above };
            let opened = (from_left & left_opened) | (!from_left & above_opened);
            *how = u8::from(after_gap) * AFTER_GAP
                + u8::from(from_left) * FROM_LEFT
                + u8::from(opened) * OPENED;
            (diag_p, diag_g) = (*up_p, *up_g);
            (*up_p, *up_g) = (pair, gap);
            (left_p, left_g) = (pair, gap);
        }
        // An alignment ends in a pair at the end of either chain.
        if paired[m] > end.0 {
            end = (paired[m], i, m);
        }
        if i == n {
            for (j, &score) in paired.iter().enumerate().skip(1) {
                if score > end.0 {
                    end = (score, n, j);
                }
            }
        }
    }
    let (_, mut i, mut j) = end;
    let mut pairs = Vec::new();
    let mut in_pair = true;
    while i > 0 && j > 0 {
        let h = how[i * w + j];
        if in_pair {
            pairs.push((i - 1, j - 1));
            in_pair = h & AFTER_GAP == 0;
            i -= 1;
            j -= 1;
        } else {
            in_pair = h & OPENED != 0;
            if h & FROM_LEFT != 0 {
                j -= 1;
            } else {
                i -= 1;
            }
        }
    }
    pairs.reverse();
    pairs
}

/// Helix, strand, turn or coil, from the distances between alpha carbons
/// up to four apart, by the paper's ideal values.
fn secondary(ca: &[P3]) -> Vec<u8> {
    let n = ca.len();
    let mut out = vec![b'c'; n];
    for i in 2..n.saturating_sub(2) {
        let d = |a: usize, b: usize| dist2(&ca[i + a - 2], &ca[i + b - 2]).sqrt();
        let seen = [d(0, 2), d(0, 3), d(0, 4), d(1, 3), d(1, 4), d(2, 4)];
        let like = |ideal: [f64; 6], within: f64| {
            seen.iter().zip(ideal).all(|(d, i)| (d - i).abs() < within)
        };
        out[i] = if like([5.45, 5.18, 6.37, 5.45, 5.18, 5.45], 2.1) {
            b'h'
        } else if like([6.1, 10.4, 13.0, 6.1, 10.4, 6.1], 1.42) {
            b'e'
        } else if seen[2] < 8.0 {
            b't'
        } else {
            b'c'
        };
    }
    out
}

struct Aligner<'a> {
    x: &'a [P3],
    y: &'a [P3],
    by: Search,
}

impl Aligner<'_> {
    fn split(&self, pairs: &[(usize, usize)]) -> (Vec<P3>, Vec<P3>) {
        pairs.iter().map(|&(i, j)| (self.x[i], self.y[j])).unzip()
    }

    /// A pairing's TM-score as the search counts it, tried from few places.
    fn score(&self, pairs: &[(usize, usize)]) -> (f64, Transform) {
        if pairs.len() < 3 {
            return (0.0, Transform::IDENTITY);
        }
        let (p, q) = self.split(pairs);
        let s = &self.by;
        best_superposition(&p, &q, s.norm, s.d0, s.near, Some(s.far), 40)
    }

    /// A pairing's score at a glance: superposed whole, then twice more on
    /// what came near.
    fn glance(&self, pairs: &[(usize, usize)]) -> f64 {
        let (p, q) = self.split(pairs);
        let n = p.len();
        if n < 3 {
            return 0.0;
        }
        let (mut a, mut b) = (p.clone(), q.clone());
        let mut best = 0.0f64;
        for round in 0..3 {
            let t = Transform::from(kabsch(&b, &a));
            let d: Vec<f64> = (0..n).map(|k| dist2(&p[k], &t.apply(q[k]))).collect();
            let d02 = self.by.d0 * self.by.d0;
            best = best.max(d.iter().map(|d| 1.0 / (1.0 + d / d02)).sum());
            let mut cut = if round == 0 {
                self.by.near
            } else {
                self.by.near + 1.0
            };
            loop {
                a.clear();
                b.clear();
                for k in 0..n {
                    if d[k] <= cut * cut {
                        a.push(p[k]);
                        b.push(q[k]);
                    }
                }
                if a.len() >= 3 {
                    break;
                }
                cut += 0.5;
            }
            if a.len() == n {
                break;
            }
        }
        best
    }

    /// Pair by closeness once the second chain is moved by `t`; `same`
    /// adds to a score where the secondary structure agrees.
    fn pair_near(
        &self,
        t: &Transform,
        d0: f64,
        open: f64,
        same: Option<(&[u8], &[u8])>,
        table: &mut Table,
    ) -> Pairs {
        let moved: Vec<P3> = self.y.iter().map(|&c| t.apply(c)).collect();
        let d02 = d0 * d0;
        pair_up(self.x.len(), self.y.len(), open, table, |i, row| {
            let a = &self.x[i];
            for (r, b) in row.iter_mut().zip(&moved) {
                *r = 1.0 / (1.0 + dist2(a, b) / d02);
            }
            if let Some((sx, sy)) = same {
                for (r, s) in row.iter_mut().zip(sy) {
                    if *s == sx[i] {
                        *r += 0.5;
                    }
                }
            }
        })
    }

    /// Superpose and pair by turns until the score settles.
    fn refine(&self, first: Pairs, rounds: usize) -> (f64, Pairs, Transform) {
        let (tm, t) = self.score(&first);
        let mut best = (tm, first, t);
        let mut table = Table::default();
        for open in [-0.6, 0.0] {
            let mut t = best.2;
            let mut last = -1.0;
            for _ in 0..rounds {
                let pairs = self.pair_near(&t, self.by.d0, open, None, &mut table);
                let (tm, next) = self.score(&pairs);
                if tm > best.0 {
                    best = (tm, pairs, next);
                }
                if (tm - last).abs() < 1e-6 {
                    break;
                }
                last = tm;
                t = next;
            }
        }
        best
    }

    /// One chain slid along the other without gaps, where it scores best.
    fn threaded(&self) -> Pairs {
        let (n, m) = (self.x.len() as isize, self.y.len() as isize);
        let least = (n.min(m) / 2).max(5).min(n.min(m));
        let slides: Vec<isize> = (least - m..=n - least).collect();
        let at = |s: isize| -> Pairs {
            (0..m)
                .filter(|j| (0..n).contains(&(j + s)))
                .map(|j| ((j + s) as usize, j as usize))
                .collect()
        };
        let scores: Vec<f64> = slides.par_iter().map(|&s| self.glance(&at(s))).collect();
        at(slides[first_max(&scores)])
    }

    /// Pieces of one chain laid over pieces of the other, and the rest
    /// paired by where that puts it; the best of all places for the pieces.
    fn pieces(&self) -> Pairs {
        let (n, m) = (self.x.len(), self.y.len());
        let short = n.min(m);
        let jump = |len: usize| {
            let j = match len {
                251.. => 45,
                201.. => 35,
                151.. => 25,
                _ => 15,
            };
            j.min(len / 3).max(1)
        };
        // Half-score distance looser still: a piece places the rest roughly.
        let d0 = self.by.d0.max(1.5) + 1.5;
        let mut places = Vec::new();
        for size in [20.min(short / 3).max(5), 100.min(short / 2).max(5)] {
            for i in (0..=n - size).step_by(jump(n)) {
                for j in (0..=m - size).step_by(jump(m)) {
                    places.push((i, j, size));
                }
            }
        }
        places.dedup();
        let lay = |&(i, j, size): &(usize, usize, usize), table: &mut Table| {
            let t = Transform::from(kabsch(&self.y[j..j + size], &self.x[i..i + size]));
            self.pair_near(&t, d0, 0.0, None, table)
        };
        let scores: Vec<f64> = places
            .par_iter()
            .map_init(Table::default, |table, at| self.glance(&lay(at, table)))
            .collect();
        lay(&places[first_max(&scores)], &mut Table::default())
    }
}

fn first_max(scores: &[f64]) -> usize {
    (0..scores.len()).fold(0, |b, k| if scores[k] > scores[b] { k } else { b })
}

/// Lay chain `y` over chain `x`, both as alpha carbons in order. `None` when
/// either is too short.
pub fn align(x: &[P3], y: &[P3]) -> Option<Fit> {
    if x.len() < SHORTEST || y.len() < SHORTEST {
        return None;
    }
    let al = Aligner {
        x,
        y,
        by: Search::new(x.len(), y.len()),
    };
    let (sx, sy) = (secondary(x), secondary(y));

    let by_structure = || {
        pair_up(x.len(), y.len(), -1.0, &mut Table::default(), |i, row| {
            for (r, s) in row.iter_mut().zip(&sy) {
                *r = f64::from(*s == sx[i]);
            }
        })
    };
    let (threaded, (structured, pieces)) = rayon::join(
        || al.refine(al.threaded(), 30),
        || {
            rayon::join(
                || al.refine(by_structure(), 30),
                || al.refine(al.pieces(), 30),
            )
        },
    );
    let better = |a: (f64, Pairs, Transform), b: (f64, Pairs, Transform)| {
        if b.0 > a.0 {
            b
        } else {
            a
        }
    };
    let mut best = better(better(threaded, structured), pieces);
    // Once more with both at hand: where the best so far puts the residues,
    // and their secondary structure.
    let mixed = al.pair_near(
        &best.2,
        al.by.d0,
        -1.0,
        Some((&sx, &sy)),
        &mut Table::default(),
    );
    best = better(best, al.refine(mixed, 30));
    if best.1.len() < 3 {
        return None;
    }

    // The pairing is settled. Superpose it as well as it goes, let go of the
    // pairs that stay far apart, and score what is left by either length.
    let (p, q) = al.split(&best.1);
    let s = &al.by;
    let (_, t) = best_superposition(&p, &q, s.norm, s.d0, s.near, Some(s.far), 1);
    let pairs: Pairs = best
        .1
        .into_iter()
        .filter(|&(i, j)| dist2(&x[i], &t.apply(y[j])) <= s.far * s.far)
        .collect();
    if pairs.len() < 3 {
        return None;
    }
    let (p, q) = al.split(&pairs);
    let by_length = |len: usize| {
        let d = d0(len);
        best_superposition(&p, &q, len as f64, d, d.clamp(4.5, 8.0), None, 1)
    };
    let ((tm_x, transform), (tm_y, _)) = rayon::join(|| by_length(x.len()), || by_length(y.len()));
    let own = Transform::from(kabsch(&q, &p));
    let rmsd = (p
        .iter()
        .zip(&q)
        .map(|(p, q)| dist2(p, &own.apply(*q)))
        .sum::<f64>()
        / p.len() as f64)
        .sqrt();
    Some(Fit {
        transform,
        pairs,
        tm: [tm_x, tm_y],
        rmsd,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small, repeatable source of numbers in 0..1.
    fn noise(seed: &mut u64) -> f64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f64 / (1u64 << 53) as f64
    }

    /// The best total over every pairing there is, tried one by one: a pair
    /// follows the last with a gap between, costing `open` for each side
    /// skipped in turn, or none.
    fn best_of_all(score: &[Vec<f64>], open: f64) -> f64 {
        fn from(score: &[Vec<f64>], open: f64, i: usize, j: usize) -> f64 {
            let mut best = 0.0f64;
            for (x, row) in score.iter().enumerate().skip(i + 1) {
                for y in j + 1..row.len() {
                    let gap = if (x, y) == (i + 1, j + 1) { 0.0 } else { open };
                    best = best.max(gap + from(score, open, x, y));
                }
            }
            score[i][j] + best
        }
        let mut best = 0.0f64;
        for i in 0..score.len() {
            for j in 0..score[0].len() {
                best = best.max(from(score, open, i, j));
            }
        }
        best
    }

    #[test]
    fn pairing_finds_the_best_of_every_pairing() {
        let mut seed = 7;
        let mut table = Table::default();
        for (n, m) in [(1, 1), (4, 6), (6, 4), (5, 5), (6, 6), (2, 7)] {
            for open in [-1.0, -0.6, 0.0] {
                let score: Vec<Vec<f64>> = (0..n)
                    .map(|_| (0..m).map(|_| noise(&mut seed)).collect())
                    .collect();
                let pairs = pair_up(n, m, open, &mut table, |i, row| {
                    row.copy_from_slice(&score[i])
                });
                let mut total: f64 = pairs.iter().map(|&(i, j)| score[i][j]).sum();
                for w in pairs.windows(2) {
                    assert!(w[1].0 > w[0].0 && w[1].1 > w[0].1);
                    if w[1] != (w[0].0 + 1, w[0].1 + 1) {
                        total += open;
                    }
                }
                let best = best_of_all(&score, open);
                assert!(
                    (total - best).abs() < 1e-9,
                    "{n}x{m} {open}: {total} {best}"
                );
            }
        }
    }

    #[test]
    fn half_score_distances_are_the_published_ones() {
        // 1.24 (L - 15)^(1/3) - 1.8, and never under half an angstrom.
        assert!((d0(100) - 3.6521).abs() < 1e-3, "{}", d0(100));
        assert!((d0(300) - 6.3602).abs() < 1e-3, "{}", d0(300));
        assert_eq!(d0(21), 0.5);
        assert_eq!(d0(5), 0.5);
    }

    /// A walk that turns as a helix does, then strays.
    fn chain(n: usize) -> Vec<P3> {
        let mut seed = 99;
        let mut at = [0.0; 3];
        (0..n)
            .map(|i| {
                let turn = i as f64 * 100f64.to_radians();
                if i % 23 > 15 {
                    let step: P3 = std::array::from_fn(|_| noise(&mut seed) - 0.5);
                    let len = dist2(&step, &[0.0; 3]).sqrt();
                    at = std::array::from_fn(|k| at[k] + step[k] / len * 3.0);
                } else {
                    at[2] += 1.5;
                }
                [at[0] + 2.3 * turn.cos(), at[1] + 2.3 * turn.sin(), at[2]]
            })
            .collect()
    }

    #[test]
    fn half_a_chain_scores_by_either_length() {
        // A chain against its own middle: every residue of the piece pairs
        // exactly, so it scores one by its length, and its share by the
        // whole's.
        let whole = chain(120);
        let piece: Vec<P3> = whole[30..90]
            .iter()
            .map(|p| [-p[1] + 4.0, p[0] - 9.0, p[2] + 50.0])
            .collect();
        let fit = align(&whole, &piece).unwrap();
        let expected: Pairs = (0..60).map(|k| (k + 30, k)).collect();
        assert_eq!(fit.pairs, expected);
        assert!(fit.rmsd < 1e-6);
        assert!((fit.tm[0] - 0.5).abs() < 1e-6, "{:?}", fit.tm);
        assert!((fit.tm[1] - 1.0).abs() < 1e-6, "{:?}", fit.tm);
    }

    #[test]
    fn short_chains_are_refused_and_the_shortest_aligned() {
        let c = chain(40);
        assert!(align(&c, &c[..SHORTEST - 1]).is_none());
        assert!(align(&c[..SHORTEST - 1], &c).is_none());
        for n in SHORTEST..30 {
            let fit = align(&c[..n], &c[..n]).unwrap();
            assert_eq!(fit.pairs.len(), n);
            assert!(
                fit.tm.iter().all(|t| (t - 1.0).abs() < 1e-6),
                "{:?}",
                fit.tm
            );
        }
        // Points all in one place have no turn to find, and must not hang.
        align(&[[1.0; 3]; 12], &[[2.0; 3]; 12]);
    }
}
