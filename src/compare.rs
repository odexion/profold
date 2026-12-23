//! Where two structures laid over each other differ: which residues lie
//! apart, which are another amino acid, and which have no counterpart. All
//! of it from the pairs and distances the overlay is drawn from, so it says
//! what the window shows.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::align::{chain_name, traced, Overlay};
use crate::protein::Structure;

/// The most regions, and substitutions or unpaired stretches, a summary
/// names.
const REGIONS: usize = 10;
const NAMED: usize = 30;
/// Rows of the residue by residue list given at a time.
pub const PAGE: usize = 300;

/// One line of the alignment: a residue of each structure, or of one of
/// them where the other has none to put beside it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Row {
    /// Of the structure underneath, and of the one laid over it.
    under: Option<usize>,
    over: Option<usize>,
    /// Between their alpha carbons, in ångström, as superimposed.
    apart: f64,
    /// Whether the RMSD is over it.
    fitted: bool,
    /// Which pair of chains it is of.
    chains: usize,
}

impl Row {
    fn paired(&self) -> bool {
        self.under.is_some() && self.over.is_some()
    }

    fn alone(under: Option<usize>, over: Option<usize>, chains: usize) -> Row {
        Row {
            under,
            over,
            apart: 0.0,
            fitted: false,
            chains,
        }
    }
}

/// Two structures as they lie over each other, residue by residue.
pub struct Comparison<'a> {
    under: &'a Structure,
    over: &'a Structure,
    chains: Vec<(usize, usize)>,
    rows: Vec<Row>,
}

impl<'a> Comparison<'a> {
    /// Of `over` laid on `under`. `fit` is what paired them; a prediction
    /// laid on its own target has none, and is paired in order. `None` if
    /// the structures are no longer the ones that were compared, as when an
    /// assembly has been built of one.
    pub fn new(under: &'a Structure, over: &'a Structure, fit: Option<&Overlay>) -> Option<Self> {
        let whole = |s: &Structure| s.deviation.len() == s.residues.len();
        if !whole(under) || !whole(over) {
            return None;
        }
        let (chains, pairs) = match fit {
            Some(f) => {
                let fitted = f.fitted.iter().copied();
                let pairs: Vec<_> = f.pairs.iter().copied().zip(fitted).collect();
                (f.chains.clone(), pairs)
            }
            None => {
                let paired = |s: &Structure| -> Vec<usize> {
                    (0..s.residues.len())
                        .filter(|&r| s.deviation[r] >= 0.0)
                        .collect()
                };
                let (a, b) = (paired(under), paired(over));
                let chain = |s: &Structure, r: usize| s.residues[r].chain as usize;
                let chains = (chain(under, *a.first()?), chain(over, *b.first()?));
                let pairs = a.into_iter().zip(b).map(|p| (p, true)).collect();
                (vec![chains], pairs)
            }
        };
        let mut rows = Vec::new();
        for (k, &(ca, cb)) in chains.iter().enumerate() {
            if ca >= under.chains.len() || cb >= over.chains.len() {
                return None;
            }
            let (ra, rb) = (traced(under, ca), traced(over, cb));
            let place = |v: &[usize]| -> HashMap<usize, usize> {
                v.iter().enumerate().map(|(k, &r)| (r, k)).collect()
            };
            let (pa, pb) = (place(&ra), place(&rb));
            let (mut i, mut j) = (0, 0);
            for &((a, b), fitted) in &pairs {
                // Some are of the other pairs of chains.
                let (Some(&ia), Some(&jb)) = (pa.get(&a), pb.get(&b)) else {
                    continue;
                };
                rows.extend(ra.get(i..ia)?.iter().map(|&r| Row::alone(Some(r), None, k)));
                rows.extend(rb.get(j..jb)?.iter().map(|&r| Row::alone(None, Some(r), k)));
                rows.push(Row {
                    under: Some(a),
                    over: Some(b),
                    apart: f64::from(under.deviation[a]),
                    fitted,
                    chains: k,
                });
                (i, j) = (ia + 1, jb + 1);
            }
            rows.extend(ra[i..].iter().map(|&r| Row::alone(Some(r), None, k)));
            rows.extend(rb[j..].iter().map(|&r| Row::alone(None, Some(r), k)));
        }
        Some(Comparison {
            under,
            over,
            chains,
            rows,
        })
    }

    fn pairs(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter().filter(|r| r.paired())
    }

    /// Past this, in ångström, a pair lies further apart than the rest:
    /// twice the median distance, and never less than 1 Å, since two crystals
    /// of one protein often differ by some tenths.
    fn cutoff(&self) -> f64 {
        let mut all: Vec<f64> = self.pairs().map(|r| r.apart).collect();
        (2.0 * median(&mut all)).max(1.0)
    }

    /// Runs of pairs next to each other in both chains, each past the
    /// cutoff; first the one that adds most to the sum of the squares.
    fn regions(&self) -> Vec<&[Row]> {
        let cutoff = self.cutoff();
        let mut out: Vec<&[Row]> = self
            .rows
            .chunk_by(|a, b| {
                let far = |r: &Row| r.paired() && r.apart > cutoff;
                far(a) && far(b) && a.chains == b.chains
            })
            .filter(|run| run[0].paired() && run[0].apart > cutoff)
            .collect();
        out.sort_by(|a, b| squares(b).total_cmp(&squares(a)));
        out
    }

    fn substitutions(&self) -> Vec<&Row> {
        self.pairs()
            .filter(|r| match (r.under, r.over) {
                (Some(a), Some(b)) => self.under.residues[a].code != self.over.residues[b].code,
                _ => false,
            })
            .collect()
    }

    /// Runs of residues without a counterpart, of the structure underneath
    /// or of the one laid over it.
    fn unpaired(&self, of_over: bool) -> Vec<Value> {
        let s = if of_over { self.over } else { self.under };
        let mine = |r: &Row| if of_over { r.over } else { r.under };
        let mut out = Vec::new();
        for k in 0..self.chains.len() {
            // Only its own residues, so that a gap facing a gap is one run.
            let own: Vec<&Row> = self
                .rows
                .iter()
                .filter(|r| r.chains == k && mine(r).is_some())
                .collect();
            let mut at = 0;
            for run in own.chunk_by(|a, b| a.paired() == b.paired()) {
                let (start, end) = (at == 0, at + run.len() == own.len());
                at += run.len();
                if run[0].paired() {
                    continue;
                }
                out.push(json!({
                    "from": mine(run[0]).map(|r| name(s, r)),
                    "to": mine(run[run.len() - 1]).map(|r| name(s, r)),
                    "residues": run.len(),
                    "where": match (start, end) {
                        (true, _) => "start of the chain",
                        (_, true) => "end of the chain",
                        _ => "within the chain",
                    },
                }));
            }
        }
        out
    }

    /// How a row is written: the two residues, how far apart, and whether
    /// the RMSD is over them.
    fn line(&self, r: &Row) -> Value {
        json!([
            r.under.map(|a| name(self.under, a)),
            r.over.map(|b| name(self.over, b)),
            r.paired().then(|| hundredths(r.apart)),
            r.fitted,
        ])
    }

    /// What differs, in a few hundred words however large the two are.
    pub fn summary(&self) -> Value {
        let mut apart: Vec<f64> = self.pairs().map(|r| r.apart).collect();
        if apart.is_empty() {
            return json!({ "pairs": 0 });
        }
        let n = apart.len();
        let middle = median(&mut apart);
        let within = |lo: f64, hi: f64| apart.iter().filter(|&&d| d > lo && d <= hi).count();
        let regions = self.regions();
        let total = squares(&self.rows);
        let traced_in = |of_over: bool| {
            let mine = |r: &&Row| (if of_over { r.over } else { r.under }).is_some();
            self.rows.iter().filter(mine).count()
        };
        let changed = self.substitutions();
        let (alone_under, alone_over) = (self.unpaired(false), self.unpaired(true));
        let left = |of_over: bool| -> Vec<String> {
            let (s, used): (_, Vec<usize>) = if of_over {
                (self.over, self.chains.iter().map(|c| c.1).collect())
            } else {
                (self.under, self.chains.iter().map(|c| c.0).collect())
            };
            (0..s.chains.len())
                .filter(|c| !used.contains(c) && !traced(s, *c).is_empty())
                .take(NAMED)
                .map(|c| chain_name(s, c))
                .collect()
        };
        json!({
            "about": "Distances are between paired alpha carbons, in Å, as superimposed. \
                      onto is the structure underneath, laid_over the one moved onto it.",
            "residues_in_paired_chains": { "onto": traced_in(false), "laid_over": traced_in(true) },
            "pairs": n,
            "pairs_outside_rmsd": self.pairs().filter(|r| !r.fitted).count(),
            "rms_distance_of_all_pairs": hundredths((total / n as f64).sqrt()),
            "distance": {
                "median": hundredths(middle),
                "max": hundredths(apart.iter().copied().fold(0.0, f64::max)),
            },
            "pairs_by_distance": {
                "up_to_1": within(-1.0, 1.0), "1_to_2": within(1.0, 2.0),
                "2_to_4": within(2.0, 4.0), "over_4": within(4.0, f64::INFINITY),
            },
            "regions_apart": {
                "over": hundredths(self.cutoff()),
                "count": regions.len(),
                "largest": regions.iter().take(REGIONS).map(|run| {
                    let last = run[run.len() - 1];
                    let ends = |s, a: Option<usize>, b: Option<usize>| {
                        [a.map(|r| name(s, r)), b.map(|r| name(s, r))]
                    };
                    let mean = run.iter().map(|r| r.apart).sum::<f64>() / run.len() as f64;
                    let furthest = run.iter().max_by(|a, b| a.apart.total_cmp(&b.apart));
                    json!({
                        "onto": ends(self.under, run[0].under, last.under),
                        "laid_over": ends(self.over, run[0].over, last.over),
                        "pairs": run.len(),
                        "mean": hundredths(mean),
                        "furthest": furthest.map(|r| self.line(r)),
                    })
                }).collect::<Vec<_>>(),
            },
            "substitutions": {
                "count": changed.len(),
                "listed": changed.iter().take(NAMED).map(|r| self.line(r)).collect::<Vec<_>>(),
                "left_out": changed.len().saturating_sub(NAMED),
            },
            "unpaired": {
                "onto": alone_under.iter().take(NAMED).collect::<Vec<_>>(),
                "laid_over": alone_over.iter().take(NAMED).collect::<Vec<_>>(),
                "left_out": alone_under.len().saturating_sub(NAMED)
                    + alone_over.len().saturating_sub(NAMED),
                "chains_without_a_partner": { "onto": left(false), "laid_over": left(true) },
            },
            "rows_are": ["onto", "laid_over", "distance", "in_rmsd"],
        })
    }

    /// The alignment itself, `PAGE` rows from row `from`, which counts from
    /// 1: every residue of the paired chains, once.
    pub fn page(&self, from: usize) -> Value {
        let start = from.saturating_sub(1).min(self.rows.len());
        let end = (start + PAGE).min(self.rows.len());
        json!({
            "rows_are": ["onto", "laid_over", "distance", "in_rmsd"],
            "rows": self.rows[start..end].iter().map(|r| self.line(r)).collect::<Vec<_>>(),
            "from": start + 1,
            "of": self.rows.len(),
            "next": (end < self.rows.len()).then_some(end + 1),
        })
    }
}

/// `A VAL 1`: chain, residue, number.
pub fn name(s: &Structure, r: usize) -> String {
    let res = &s.residues[r];
    let chain = chain_name(s, res.chain as usize);
    format!("{chain} {} {}", res.name.trim(), res.number())
}

fn squares(rows: &[Row]) -> f64 {
    rows.iter().map(|r| r.apart * r.apart).sum()
}

fn hundredths(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Sorts `v`. The mean of the middle two where there is no middle one.
fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => 0.0,
        n if n % 2 == 1 => v[n / 2],
        n => (v[n / 2 - 1] + v[n / 2]) / 2.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::align::{overlay, Method, Options};

    fn sample(name: &str) -> Structure {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("samples")
            .join(name);
        crate::formats::load_bytes(name, std::fs::read(path).unwrap()).unwrap()
    }

    fn laid(method: Method, a: &Structure, b: &Structure) -> (Structure, Structure, Overlay) {
        let (mut a, mut b) = (a.clone(), b.clone());
        let options = Options {
            method,
            ..Default::default()
        };
        let fit = overlay(&mut a, &mut b, options).unwrap();
        (a, b, fit)
    }

    fn apart(a: &Structure, i: usize, b: &Structure, j: usize) -> f64 {
        let at = |s: &Structure, r: usize| s.atoms[s.residues[r].ca.unwrap() as usize].pos;
        let (p, q) = (at(a, i), at(b, j));
        let sq = |k: usize| (f64::from(p[k]) - f64::from(q[k])).powi(2);
        (0..3).map(sq).sum::<f64>().sqrt()
    }

    /// A loop pulled out, a residue changed and an end cut off are what is
    /// found, and nothing else.
    #[test]
    fn what_was_changed_is_what_differs() {
        let native = sample("1ubq.pdb.gz");
        let mut other = native.clone();
        for a in &mut other.atoms {
            let seq = other.residues[a.residue as usize].seq;
            if (45..=49).contains(&seq) {
                a.pos[0] += 4.0;
            }
            a.pos = [-a.pos[1] + 9.0, a.pos[0], a.pos[2] - 4.0];
        }
        other.residues[62].code = 'A';
        other.residues[62].name = "ALA".into();
        // Gone from the trace: the last four, and one inside.
        for r in (72..76).chain([19]) {
            other.residues[r].ca = None;
        }
        let (a, b, fit) = laid(Method::Sequence, &native, &other);
        let c = Comparison::new(&a, &b, Some(&fit)).unwrap();
        let v = c.summary();
        assert_eq!(v["pairs"], 71);
        assert_eq!(v["residues_in_paired_chains"]["onto"], 76);
        assert_eq!(v["residues_in_paired_chains"]["laid_over"], 71);
        assert_eq!(v["regions_apart"]["count"], 1, "{v}");
        let loop_ = &v["regions_apart"]["largest"][0];
        assert_eq!(loop_["onto"], json!(["A PHE 45", "A GLN 49"]));
        assert_eq!(loop_["pairs"], 5);
        // The pairs pulled out were let go of, and the rest lie as they did.
        assert_eq!(v["pairs_outside_rmsd"], 71 - fit.matched);
        assert_eq!(fit.matched, 66);
        assert_eq!(loop_["mean"], 4.0);
        assert_eq!(v["substitutions"]["count"], 1);
        let changed = &v["substitutions"]["listed"][0];
        assert_eq!(changed[0], "A LYS 63");
        assert_eq!(changed[1], "A ALA 63");
        assert_eq!(v["unpaired"]["laid_over"], json!([]));
        assert_eq!(
            v["unpaired"]["onto"],
            json!([
                { "from": "A SER 20", "to": "A SER 20", "residues": 1, "where": "within the chain" },
                { "from": "A LEU 73", "to": "A GLY 76", "residues": 4, "where": "end of the chain" },
            ])
        );
    }

    /// Written out in full: distances from the atoms as they lie, the RMSD
    /// from the rows it is said to be over, every residue in one row.
    #[test]
    fn the_rows_are_the_whole_alignment_and_give_its_rmsd() {
        let s = sample("4hhb.pdb.gz");
        for method in [Method::Sequence, Method::Structure] {
            // Alpha chains only, against beta chains only where by shape.
            let (a, b, fit) = laid(method, &s, &s);
            let c = Comparison::new(&a, &b, Some(&fit)).unwrap();
            let traced_all: usize = fit.chains.iter().map(|c| traced(&a, c.0).len()).sum();
            let mut under: Vec<usize> = c.rows.iter().filter_map(|r| r.under).collect();
            under.dedup();
            assert_eq!(under.len(), traced_all);
        }
        let options = Options {
            method: Method::Sequence,
            reference: Some(0),
            mobile: Some(1),
        };
        for method in [Method::Sequence, Method::Structure] {
            let (mut a, mut b) = (s.clone(), s.clone());
            let fit = overlay(&mut a, &mut b, Options { method, ..options }).unwrap();
            let c = Comparison::new(&a, &b, Some(&fit)).unwrap();
            let mut squares = Vec::new();
            let mut different = 0;
            for r in c.pairs() {
                let (i, j) = (r.under.unwrap(), r.over.unwrap());
                assert!((r.apart - apart(&a, i, &b, j)).abs() < 1e-4);
                if r.fitted {
                    squares.push(r.apart * r.apart);
                }
                different += usize::from(a.residues[i].name != b.residues[j].name);
            }
            assert_eq!(squares.len(), fit.matched);
            let rms = (squares.iter().sum::<f64>() / squares.len() as f64).sqrt();
            let rmsd = f64::from(fit.rmsd);
            match method {
                Method::Sequence => assert!((rms - rmsd).abs() < 1e-4, "{rms}"),
                // Laid for the best TM-score, and its RMSD, as TM-align's,
                // is the least the pairs can have.
                Method::Structure => assert!(rms >= rmsd - 1e-6 && rms < 1.1 * rmsd, "{rms}"),
            }
            assert_eq!(c.substitutions().len(), different);
            assert_eq!(different, fit.aligned - fit.identical);
            let mut seen = [Vec::new(), Vec::new()];
            for r in &c.rows {
                seen[0].extend(r.under);
                seen[1].extend(r.over);
            }
            assert_eq!(seen[0], traced(&a, 0));
            assert_eq!(seen[1], traced(&b, 1));
            // Every pair past the cutoff is in one region, and no other is.
            let far = c.pairs().filter(|r| r.apart > c.cutoff()).count();
            assert_eq!(c.regions().iter().map(|r| r.len()).sum::<usize>(), far);
        }
    }

    #[test]
    fn a_long_alignment_comes_in_pages() {
        let s = sample("4hhb.pdb.gz");
        let (a, b, fit) = laid(Method::Sequence, &s, &s);
        let c = Comparison::new(&a, &b, Some(&fit)).unwrap();
        let (mut from, mut rows) = (1, Vec::new());
        loop {
            let page = c.page(from);
            rows.extend(page["rows"].as_array().unwrap().clone());
            match page["next"].as_u64() {
                Some(n) => from = n as usize,
                None => break,
            }
        }
        assert_eq!(rows.len(), 574);
        assert_eq!(rows[0], json!(["A VAL 1", "A VAL 1", 0.0, true]));
        assert_eq!(c.page(9999)["rows"], json!([]));
        assert!(c.summary().to_string().len() < 6000);
    }

    /// One laid on its own target, which has no alignment to go by; and one
    /// that has since been built into something else.
    #[test]
    fn a_prediction_is_compared_with_its_target() {
        let native = sample("1crn.pdb.gz");
        let mut folded = native.clone();
        for a in &mut folded.atoms {
            a.pos[2] += 7.0;
        }
        let mut target = native.clone();
        crate::align::superimpose(&mut target, &mut folded).unwrap();
        let c = Comparison::new(&target, &folded, None).unwrap();
        assert_eq!(c.summary()["pairs"], 46);
        assert_eq!(c.summary()["regions_apart"]["count"], 0);
        target.deviation.clear();
        assert!(Comparison::new(&target, &folded, None).is_none());
    }
}
