//! One small file per format, read back and checked.

use super::*;

fn read(text: &str, format: Format) -> Structure {
    parse(text, format, "test".into(), Source::File).unwrap()
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3)
}

#[test]
fn names() {
    assert_eq!(Format::from_name("1crn.pdb.gz"), Some(Format::Pdb));
    assert_eq!(Format::from_name("data.melt"), Some(Format::LammpsData));
    assert_eq!(Format::from_name("dump.crack"), Some(Format::LammpsDump));
    assert_eq!(
        Format::from_name("traj.lammpstrj"),
        Some(Format::LammpsDump)
    );
    assert_eq!(Format::from_name("CONTCAR"), Some(Format::Poscar));
    assert_eq!(Format::from_name("XDATCAR"), Some(Format::Poscar));
    assert_eq!(Format::from_name("conf.gro"), Some(Format::Gro));
    assert_eq!(Format::from_name("notes.txt"), None);
}

const WATER_XYZ: &str = "3
water
O 0.000 0.000 0.000
H 0.957 0.000 0.000
H -0.240 0.927 0.000
3
water, later
O 0.000 0.000 0.100
H 0.957 0.000 0.100
H -0.240 0.927 0.100
";

#[test]
fn xyz_frames_and_bonds() {
    let s = read(WATER_XYZ, Format::Xyz);
    assert_eq!(s.atoms.len(), 3);
    assert_eq!(s.title, "water");
    assert_eq!(s.frame_count(), 2);
    assert_eq!(s.bonds.len(), 2);
    assert_eq!(s.atoms[0].element, Element::O);
    assert_eq!(Format::sniff(WATER_XYZ), Some(Format::Xyz));
}

#[test]
fn extended_xyz() {
    let text = "2
Lattice=\"4.0 0.0 0.0 0.0 4.0 0.0 0.0 0.0 4.0\" Properties=species:S:1:pos:R:3 pbc=\"T T T\"
Cu 0.0 0.0 0.0
Cu 2.0 2.0 0.0
";
    let s = read(text, Format::Xyz);
    assert_eq!(s.cell.unwrap().lengths(), [4.0, 4.0, 4.0]);
    assert_eq!(s.atoms[1].element, Element::from_symbol("Cu"));
    // Copper does not bond to copper.
    assert!(s.bonds.is_empty());
}

#[test]
fn gro() {
    let text = "Two waters t= 0.0
    6
    1SOL     OW    1   0.126   0.163   0.144
    1SOL    HW1    2   0.190   0.227   0.183
    1SOL    HW2    3   0.177   0.096   0.098
    2NA      NA    4   1.000   1.000   1.000
    3CL      CL    5   0.500   0.500   0.500
    4SOL     OW    6   0.300   0.300   0.300
   2.00000   2.00000   2.00000
";
    let s = read(text, Format::Gro);
    assert_eq!(s.title, "Two waters");
    assert_eq!(s.atoms.len(), 6);
    assert!(close(s.atoms[0].pos, [1.26, 1.63, 1.44]));
    assert_eq!(s.atoms[3].element, Element::from_symbol("Na"));
    assert_eq!(s.atoms[4].element, Element::from_symbol("Cl"));
    assert_eq!(s.cell.unwrap().lengths(), [20.0, 20.0, 20.0]);
    assert_eq!(s.bonds.len(), 2);
}

#[test]
fn pdb_models_become_frames() {
    let text = "\
CRYST1   10.000   10.000   10.000  90.00  90.00  90.00 P 1           1
MODEL        1
ATOM      1  N   ALA A   1       0.000   0.000   0.000  1.00  0.00           N
ATOM      2  CA  ALA A   1       1.458   0.000   0.000  1.00  0.00           C
ENDMDL
MODEL        2
ATOM      1  N   ALA A   1       0.100   0.000   0.000  1.00  0.00           N
ATOM      2  CA  ALA A   1       1.558   0.000   0.000  1.00  0.00           C
ENDMDL
END
";
    let s = read(text, Format::Pdb);
    assert_eq!(s.atoms.len(), 2);
    assert_eq!(s.frame_count(), 2);
    assert!(s.cell.is_some());
    assert_eq!(s.bonds, vec![[0, 1]]);
}

#[test]
fn pqr() {
    let text = "\
ATOM      1  N   ALA     1      -0.677  -1.230  -0.491 -0.3000 1.8240
ATOM      2  CA  ALA A   1      -0.001   0.064  -0.491  0.0337 1.9080
";
    let s = read(text, Format::Pqr);
    assert_eq!(s.atoms.len(), 2);
    assert!(close(s.atoms[1].pos, [-0.001, 0.064, -0.491]));
}

#[test]
fn mol2() {
    let text = "\
@<TRIPOS>MOLECULE
methanol
 6 5 1 0 0
SMALL
NO_CHARGES

@<TRIPOS>ATOM
      1 C1          0.0000    0.0000    0.0000 C.3     1  MOH1        0.0000
      2 O1          1.4300    0.0000    0.0000 O.3     1  MOH1        0.0000
      3 H1         -0.3600    1.0300    0.0000 H       1  MOH1        0.0000
      4 H2         -0.3600   -0.5100    0.8900 H       1  MOH1        0.0000
      5 H3         -0.3600   -0.5100   -0.8900 H       1  MOH1        0.0000
      6 H4          1.7500    0.9100    0.0000 H       1  MOH1        0.0000
@<TRIPOS>BOND
     1     1     2    1
     2     1     3    1
     3     1     4    1
     4     1     5    1
     5     2     6    1
";
    let s = read(text, Format::Mol2);
    assert_eq!(s.title, "methanol");
    assert_eq!(s.atoms.len(), 6);
    assert_eq!(s.bonds.len(), 5);
    assert_eq!(s.atoms[1].element, Element::O);
    assert_eq!(s.residues[0].name, "MOH");
}

#[test]
fn sdf_v2000() {
    let text = "\
water
  test

  3  2  0  0  0  0  0  0  0  0999 V2000
    0.0000    0.0000    0.0000 O   0  0  0  0  0  0  0  0  0  0  0  0
    0.9570    0.0000    0.0000 H   0  0  0  0  0  0  0  0  0  0  0  0
   -0.2400    0.9270    0.0000 H   0  0  0  0  0  0  0  0  0  0  0  0
  1  2  1  0
  1  3  1  0
M  END
$$$$
";
    let s = read(text, Format::Sdf);
    assert_eq!(s.title, "water");
    assert_eq!(s.atoms.len(), 3);
    assert_eq!(s.bonds, vec![[0, 1], [0, 2]]);
    assert_eq!(Format::sniff(text), Some(Format::Sdf));
}

#[test]
fn lammps_data() {
    let text = "LAMMPS data file

3 atoms
1 bonds
2 atom types

0.0 10.0 xlo xhi
0.0 10.0 ylo yhi
0.0 10.0 zlo zhi

Masses

1 15.9994
2 1.008

Atoms # full

3 1 2 0.41 0.957 0.0 0.0
1 1 1 -0.82 0.0 0.0 0.0
2 1 2 0.41 -0.24 0.927 0.0

Bonds

1 1 1 3
";
    let s = read(text, Format::LammpsData);
    assert_eq!(s.atoms.len(), 3);
    assert_eq!(s.atoms[0].element, Element::O);
    assert_eq!(s.atoms[2].element, Element::H);
    assert!(close(s.atoms[2].pos, [0.957, 0.0, 0.0]));
    assert_eq!(s.bonds, vec![[0, 2]]);
    assert_eq!(s.cell.unwrap().lengths(), [10.0, 10.0, 10.0]);
    assert_eq!(Format::sniff(text), Some(Format::LammpsData));
}

#[test]
fn lammps_dump() {
    let text = "\
ITEM: TIMESTEP
0
ITEM: NUMBER OF ATOMS
2
ITEM: BOX BOUNDS pp pp pp
0.0 2.0
0.0 2.0
0.0 2.0
ITEM: ATOMS id type xs ys zs
2 2 0.5 0.5 0.5
1 1 0.0 0.0 0.0
ITEM: TIMESTEP
100
ITEM: NUMBER OF ATOMS
2
ITEM: BOX BOUNDS pp pp pp
0.0 2.0
0.0 2.0
0.0 2.0
ITEM: ATOMS id type xs ys zs
1 1 0.1 0.0 0.0
2 2 0.5 0.5 0.5
";
    let s = read(text, Format::LammpsDump);
    assert_eq!(s.atoms.len(), 2);
    assert_eq!(s.frame_count(), 2);
    assert!(close(s.atoms[1].pos, [1.0, 1.0, 1.0]));
    assert!(close(s.frames[1].pos[0], [0.2, 0.0, 0.0]));
    assert_eq!(
        s.frames.iter().map(|f| f.step).collect::<Vec<_>>(),
        vec![Some(0), Some(100)]
    );
    assert_eq!(s.kinds, vec!["1".to_string(), "2".to_string()]);
    assert!(!s.atoms[0].element.is_known());
    // Atoms of no element are drawn half their spacing across.
    assert!(s.unknown_radius < 1.6);
}

#[test]
fn poscar() {
    let text = "Si diamond
1.0
5.43 0.0 0.0
0.0 5.43 0.0
0.0 0.0 5.43
Si
2
Direct
0.00 0.00 0.00
0.25 0.25 0.25
";
    let s = read(text, Format::Poscar);
    assert_eq!(s.atoms.len(), 2);
    assert!(close(s.atoms[1].pos, [1.3575, 1.3575, 1.3575]));
    assert_eq!(s.atoms[0].element, Element::from_symbol("Si"));
    assert_eq!(s.bonds.len(), 1);
}

#[test]
fn small_molecule_cif_fills_the_cell() {
    // Rock salt: two sites and the face-centring operations.
    let text = "data_NaCl
_cell_length_a 5.64
_cell_length_b 5.64
_cell_length_c 5.64
_cell_angle_alpha 90
_cell_angle_beta 90
_cell_angle_gamma 90
_chemical_name_mineral 'Halite'
loop_
_symmetry_equiv_pos_as_xyz
x,y,z
x,y+1/2,z+1/2
x+1/2,y,z+1/2
x+1/2,y+1/2,z
loop_
_atom_site_label
_atom_site_type_symbol
_atom_site_fract_x
_atom_site_fract_y
_atom_site_fract_z
Na1 Na+ 0.0 0.0 0.0
Cl1 Cl- 0.5 0.5 0.5
";
    let s = read(text, Format::Cif);
    assert_eq!(s.title, "Halite");
    assert_eq!(s.atoms.len(), 8);
    assert_eq!(
        s.atoms
            .iter()
            .filter(|a| a.element == Element::from_symbol("Na"))
            .count(),
        4
    );
}

#[test]
fn cube() {
    let text = "title
comment
    2    0.000000    0.000000    0.000000
    2    1.000000    0.000000    0.000000
    2    0.000000    1.000000    0.000000
    2    0.000000    0.000000    1.000000
    8    8.000000    0.000000    0.000000    0.000000
    1    1.000000    1.808846    0.000000    0.000000
";
    let s = read(text, Format::Cube);
    assert_eq!(s.atoms.len(), 2);
    assert!(close(s.atoms[1].pos, [0.9572, 0.0, 0.0]));
}

#[test]
fn xsf() {
    let text = "CRYSTAL
PRIMVEC
 2.0 0.0 0.0
 0.0 2.0 0.0
 0.0 0.0 2.0
PRIMCOORD
 2 1
 Na 0.0 0.0 0.0
 17 1.0 1.0 1.0
";
    let s = read(text, Format::Xsf);
    assert_eq!(s.atoms.len(), 2);
    assert_eq!(s.atoms[1].element, Element::from_symbol("Cl"));
    assert!(s.cell.is_some());
}

#[test]
fn gzip() {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(WATER_XYZ.as_bytes()).unwrap();
    let text = decode(enc.finish().unwrap()).unwrap();
    assert_eq!(text, WATER_XYZ);
}

const SER: &str = "\
ATOM      1  N   SER A  42      11.104   6.134  -6.504  1.00 12.50           N
ATOM      2  CA  SER A  42      11.639   6.071  -5.147  1.00 13.25           C
ATOM      3  C   SER A  42       9.766   6.134  -4.244  1.00 14.00           C
ATOM      4  O   SER A  42       9.426   7.215  -3.746  1.00 15.75           O
ATOM      5  OG  SER A  42      12.866   5.322  -5.039  1.00 18.50           O
";

#[test]
fn atoms_keep_their_names_and_say_what_they_are() {
    let s = read(SER, Format::Pdb);
    assert_eq!(s.atoms[1].name(), "CA");
    assert_eq!(s.atoms[4].name(), "OG");
    let card = s.card(4, false).unwrap();
    assert_eq!(
        (card.title.as_str(), card.tag.as_str()),
        ("Serine", "SER 42")
    );
    assert_eq!(card.chain.as_deref(), Some("A"));
    assert_eq!(card.atom.as_deref(), Some("OG"));
    assert_eq!(card.element.map(|e| e.0), Some("O"));
    assert_eq!(card.b, Some(("B-factor", 18.5)));
    assert!(card.pos.is_some());
    // A residue picked off the ribbon is not one atom.
    let card = s.card(1, true).unwrap();
    assert_eq!(card.ss, Some(crate::protein::Ss::Coil));
    assert!(card.atom.is_none() && card.pos.is_none() && card.element.is_none());
}

#[test]
fn a_lone_molecule_names_its_atoms_by_number() {
    let s = read(WATER_XYZ, Format::Xyz);
    let card = s.card(0, false).unwrap();
    assert_eq!(card.tag, "atom 1");
    assert_eq!(card.element.map(|e| e.0), Some("O"));
}

#[test]
fn long_names_are_cut_at_four_bytes() {
    assert_eq!(&crate::protein::atom_name("HD21X"), b"HD21");
    assert_eq!(&crate::protein::atom_name(" C1'"), b"C1'\0");
}

#[test]
fn a_haem_pocket_holds_its_histidines() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/4hhb.pdb.gz");
    let s = load_bytes("4hhb.pdb.gz", std::fs::read(path).unwrap()).unwrap();
    let haems = s.copies("HEM");
    assert_eq!(haems.len(), 4);
    let site = s.site(haems[0], 5.0);
    let names: Vec<String> = site
        .iter()
        .map(|&r| format!("{}{}", s.residues[r].name, s.residues[r].seq))
        .collect();
    // The alpha chain's proximal and distal histidines hold the haem.
    assert!(names.contains(&"HIS87".to_string()), "{names:?}");
    assert!(names.contains(&"HIS58".to_string()), "{names:?}");
    assert!(site.iter().all(|&r| !s.residues[r].outside_polymer()));
    assert!(s.side_chain_centre(site[0]).is_some());
}

/// The first three nucleotides of the Dickerson dodecamer, 1BNA.
const CGC: &str = "ATOM      1  O5'  DC A   1      18.935  34.195  25.617  1.00 64.35           O  \nATOM      2  C5'  DC A   1      19.130  33.921  24.219  1.00 44.69           C  \nATOM      3  C4'  DC A   1      19.961  32.668  24.100  1.00 31.28           C  \nATOM      4  O4'  DC A   1      19.360  31.583  24.852  1.00 37.45           O  \nATOM      5  C3'  DC A   1      20.172  32.122  22.694  1.00 46.72           C  \nATOM      6  O3'  DC A   1      21.350  31.325  22.681  1.00 48.89           O  \nATOM      7  C2'  DC A   1      18.948  31.223  22.647  1.00 30.88           C  \nATOM      8  C1'  DC A   1      19.231  30.482  23.944  1.00 36.58           C  \nATOM      9  N1   DC A   1      18.070  29.661  24.380  1.00 40.51           N  \nATOM     10  C2   DC A   1      18.224  28.454  25.015  1.00 16.62           C  \nATOM     11  O2   DC A   1      19.360  28.014  25.214  1.00 27.75           O  \nATOM     12  N3   DC A   1      17.143  27.761  25.377  1.00 20.55           N  \nATOM     13  C4   DC A   1      15.917  28.226  25.120  1.00 34.72           C  \nATOM     14  N4   DC A   1      14.828  27.477  25.444  1.00 40.31           N  \nATOM     15  C5   DC A   1      15.719  29.442  24.471  1.00 30.78           C  \nATOM     16  C6   DC A   1      16.843  30.171  24.101  1.00 25.90           C  \nATOM     17  P    DG A   2      22.409  31.286  21.483  1.00 58.85           P  \nATOM     18  OP1  DG A   2      23.536  32.157  21.851  1.00 57.82           O  \nATOM     19  OP2  DG A   2      21.822  31.459  20.139  1.00 78.33           O  \nATOM     20  O5'  DG A   2      22.840  29.751  21.498  1.00 40.36           O  \nATOM     21  C5'  DG A   2      23.543  29.175  22.594  1.00 47.19           C  \nATOM     22  C4'  DG A   2      23.494  27.709  22.279  1.00 47.81           C  \nATOM     23  O4'  DG A   2      22.193  27.252  22.674  1.00 38.76           O  \nATOM     24  C3'  DG A   2      23.693  27.325  20.807  1.00 28.58           C  \nATOM     25  O3'  DG A   2      24.723  26.320  20.653  1.00 40.44           O  \nATOM     26  C2'  DG A   2      22.273  26.885  20.416  1.00 21.14           C  \nATOM     27  C1'  DG A   2      21.721  26.304  21.716  1.00 33.95           C  \nATOM     28  N9   DG A   2      20.237  26.470  21.780  1.00 34.00           N  \nATOM     29  C8   DG A   2      19.526  27.584  21.429  1.00 36.47           C  \nATOM     30  N7   DG A   2      18.207  27.455  21.636  1.00 32.37           N  \nATOM     31  C5   DG A   2      18.083  26.212  22.142  1.00 15.06           C  \nATOM     32  C6   DG A   2      16.904  25.525  22.545  1.00 11.88           C  \nATOM     33  O6   DG A   2      15.739  25.916  22.518  1.00 21.30           O  \nATOM     34  N1   DG A   2      17.197  24.279  23.037  1.00 15.44           N  \nATOM     35  C2   DG A   2      18.434  23.717  23.155  1.00  9.63           C  \nATOM     36  N2   DG A   2      18.508  22.456  23.668  1.00 16.69           N  \nATOM     37  N3   DG A   2      19.537  24.360  22.770  1.00 30.98           N  \nATOM     38  C4   DG A   2      19.290  25.594  22.274  1.00 18.56           C  \nATOM     39  P    DC A   3      25.064  25.621  19.252  1.00 44.67           P  \nATOM     40  OP1  DC A   3      26.506  25.316  19.220  1.00 53.89           O  \nATOM     41  OP2  DC A   3      24.559  26.412  18.115  1.00 57.79           O  \nATOM     42  O5'  DC A   3      24.260  24.246  19.327  1.00 35.42           O  \nATOM     43  C5'  DC A   3      24.584  23.285  20.335  1.00 45.75           C  \nATOM     44  C4'  DC A   3      23.523  22.233  20.245  1.00 43.02           C  \nATOM     45  O4'  DC A   3      22.256  22.844  20.453  1.00 36.85           O  \nATOM     46  C3'  DC A   3      23.424  21.557  18.903  1.00 40.14           C  \nATOM     47  O3'  DC A   3      24.121  20.309  18.928  1.00 49.62           O  \nATOM     48  C2'  DC A   3      21.930  21.406  18.661  1.00 53.79           C  \nATOM     49  C1'  DC A   3      21.278  21.966  19.909  1.00 22.18           C  \nATOM     50  N1   DC A   3      20.196  22.889  19.521  1.00 25.44           N  \nATOM     51  C2   DC A   3      18.909  22.584  19.816  1.00 19.81           C  \nATOM     52  O2   DC A   3      18.685  21.512  20.382  1.00 29.92           O  \nATOM     53  N3   DC A   3      17.935  23.447  19.502  1.00 21.59           N  \nATOM     54  C4   DC A   3      18.217  24.603  18.897  1.00 14.01           C  \nATOM     55  N4   DC A   3      17.221  25.499  18.629  1.00 26.88           N  \nATOM     56  C5   DC A   3      19.526  24.945  18.571  1.00 27.59           C  \nATOM     57  C6   DC A   3      20.537  24.048  18.899  1.00 27.05           C  \n";

#[test]
fn a_dna_strand_is_traced_and_its_bases_are_no_ligands() {
    let s = read(CGC, Format::Pdb);
    assert_eq!(s.residues.len(), 3);
    assert!(s.has_polymer(), "a strand alone is a polymer");
    // The first has no phosphorus, and is traced through its C4'.
    let traced: Vec<&str> = s
        .residues
        .iter()
        .map(|r| s.atoms[r.nucleic.unwrap() as usize].name())
        .collect();
    assert_eq!(traced, ["C4'", "P", "P"]);
    assert!(s.ligands().is_empty());
    assert!(s.residues.iter().all(|r| !r.outside_polymer()));
}

#[test]
fn each_base_ends_at_the_atom_that_pairs() {
    let s = read(CGC, Format::Pdb);
    // A pyrimidine pairs through N3, a purine through N1.
    let tips: Vec<&str> = s
        .residues
        .iter()
        .map(|r| s.atoms[r.base.unwrap() as usize].name())
        .collect();
    assert_eq!(tips, ["N3", "N1", "N3"]);
    assert_eq!(s.atoms[s.residues[1].base.unwrap() as usize].residue, 1);
}

/// The three nucleotides, copied 1,700 times 40 Å apart on a grid in each of
/// four chains: 20,400 nucleotides, more than 7BHO has.
fn many_nucleotides() -> String {
    let mut text = String::new();
    for (c, chain) in ["A", "B", "C", "D"].iter().enumerate() {
        for copy in 0..1700 {
            let shift = [
                (copy % 12) as f32 * 40.0,
                (copy / 12 % 12) as f32 * 40.0,
                (copy / 144 + 15 * c) as f32 * 40.0,
            ];
            for line in CGC.lines() {
                let seq: i32 = line[22..26].trim().parse().unwrap();
                let x: Vec<f32> = (0..3)
                    .map(|k| line[30 + 8 * k..38 + 8 * k].trim().parse::<f32>().unwrap() + shift[k])
                    .collect();
                text += &format!(
                    "{}{chain}{:4}{}{:8.3}{:8.3}{:8.3}{}\n",
                    &line[..21],
                    seq + 3 * copy as i32,
                    &line[26..30],
                    x[0],
                    x[1],
                    x[2],
                    &line[54..]
                );
            }
        }
    }
    text
}

/// 7BHO, a DNA origami of 14,450 nucleotides, froze the app: every base was
/// looked for among all the atoms, while building the cartoon and again on
/// each move of the pointer. Thousands of nucleotides draw and pick at once.
#[test]
fn a_large_dna_cartoon_builds_and_picks_at_once() {
    use crate::render::{build_scene, pick, Appearance, Camera, Coloring, Palette, Repr, Style};
    let s = read(&many_nucleotides(), Format::Pdb);
    assert_eq!(
        s.residues.iter().filter(|r| r.base.is_some()).count(),
        20400
    );
    let t = std::time::Instant::now();
    let scene = build_scene(
        &s,
        Repr::Cartoon,
        Coloring::Chain,
        1.0,
        Style::Soft,
        Palette::Spectrum,
        false,
        false,
        &Appearance::default(),
    );
    assert!(!scene.capsules.is_empty());
    let cam = Camera::frame(&s);
    for x in [100.0, 200.0, 300.0] {
        pick(
            &s,
            Repr::Cartoon,
            &Appearance::default(),
            &cam,
            400,
            400,
            x,
            200.0,
        );
    }
    // Searching every atom for every base took over ten seconds here.
    assert!(
        t.elapsed() < std::time::Duration::from_secs(3),
        "{:?}",
        t.elapsed()
    );
}

/// Building a biological assembly copies residue after residue, and each
/// residue's atoms were once looked for among all the atoms: a large entry's
/// assembly took minutes.
#[test]
fn a_large_assembly_builds_at_once() {
    use crate::assembly::{build, Assembly, Part, IDENTITY};
    let s = read(&many_nucleotides(), Format::Pdb);
    let mut moved = IDENTITY;
    moved[0][3] = 1000.0;
    let chains: Vec<String> = s.chains.iter().map(|c| c.id.clone()).collect();
    let a = Assembly {
        id: "1".into(),
        name: String::new(),
        parts: vec![Part {
            chains,
            labels: vec![],
            ops: vec![IDENTITY, moved],
        }],
    };
    let t = std::time::Instant::now();
    let built = build(&s, &a);
    assert!(
        t.elapsed() < std::time::Duration::from_secs(3),
        "{:?}",
        t.elapsed()
    );
    // Each copy has every atom, in file order.
    let n = s.atoms.len();
    assert_eq!(built.atoms.len(), 2 * n);
    assert_eq!(built.residues.len(), 2 * s.residues.len());
    assert!((0..n).all(
        |i| built.atoms[i].pos == s.atoms[i].pos && built.atoms[i].name() == s.atoms[i].name()
    ));
    assert!((0..n).all(|i| built.atoms[n + i].pos[0] == s.atoms[i].pos[0] + 1000.0));
}

/// The atoms of each residue in one pass are those found one residue at a
/// time, in file order, even where a residue's atoms are not side by side.
#[test]
fn atoms_by_residue_are_each_residues_atoms() {
    let mut s = read(CGC, Format::Pdb);
    // The last atom of the first residue handed to the third.
    s.atoms[15].residue = 2;
    let by = s.atoms_by_residue();
    for r in 0..s.residues.len() + 2 {
        let one: Vec<u32> = s.residue_atoms(r).into_iter().map(|i| i as u32).collect();
        assert_eq!(by.of(r), &one[..], "residue {r}");
    }
    assert_eq!(*by.of(2).last().unwrap(), 56);
    assert!(by.of(2).contains(&15));
}

#[test]
fn a_free_nucleotide_stays_a_ligand() {
    // One residue on its own, linked to nothing.
    let one: String = CGC
        .lines()
        .filter(|l| l.get(22..26).is_some_and(|n| n.trim() == "2"))
        .map(|l| format!("{}\n", l.replacen("ATOM  ", "HETATM", 1)))
        .collect();
    let s = read(&one, Format::Pdb);
    assert!(s.residues[0].nucleic.is_none());
}

#[test]
fn a_helix_sits_where_helices_do_on_the_ramachandran_plot() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/1crn.pdb.gz");
    let s = load_bytes("1crn.pdb.gz", std::fs::read(path).unwrap()).unwrap();
    let t = s.torsions();
    // The ends have no neighbour to measure across.
    assert!(t[0].is_none() && t[45].is_none());
    let helix: Vec<(f32, f32)> = (0..s.residues.len())
        .filter(|&r| s.residues[r].ss == crate::protein::Ss::Helix)
        .filter_map(|r| t[r])
        .collect();
    assert!(helix.len() > 10);
    let (phi, psi) = helix
        .iter()
        .fold((0.0, 0.0), |(a, b), (p, q)| (a + p, b + q));
    let (phi, psi) = (phi / helix.len() as f32, psi / helix.len() as f32);
    assert!(
        (-80.0..-45.0).contains(&phi) && (-60.0..-25.0).contains(&psi),
        "{phi} {psi}"
    );
}

#[test]
fn predicted_aligned_error_is_read_as_alphafold_writes_it() {
    let text = r#"[{"predicted_aligned_error":[[0,1,4],[1,0,2.5],[5,3,0]],"max_predicted_aligned_error":31.75}]"#;
    let pae = crate::protein::Pae::from_json(text).unwrap();
    assert_eq!((pae.n, pae.max), (3, 31.75));
    assert_eq!(pae.at(1, 2), 2.5);
    assert_eq!(pae.at(2, 0), 5.0);
    assert!(
        crate::protein::Pae::from_json(r#"[{"predicted_aligned_error":[[0,1],[1]]}]"#).is_err()
    );
}

#[test]
fn force_field_names_are_amino_acids() {
    for (name, code) in [
        ("HSD", 'H'),
        ("HIE", 'H'),
        ("CYX", 'C'),
        ("ASH", 'D'),
        ("GLH", 'E'),
        ("LYN", 'K'),
    ] {
        assert_eq!(crate::protein::three_to_one(name), code, "{name}");
    }
}

#[test]
fn cards_name_what_lies_beside_a_polymer() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/4hhb.pdb.gz");
    let s = load_bytes("4hhb.pdb.gz", std::fs::read(path).unwrap()).unwrap();
    let first = |name: &str| {
        s.atoms
            .iter()
            .position(|a| s.residues[a.residue as usize].name == name)
            .unwrap()
    };
    let haem = s.card(first("HEM"), false).unwrap();
    assert_eq!(
        (haem.title.as_str(), haem.class.map(|c| c.1)),
        ("Heme", Some("ligand"))
    );
    assert!(haem.ss.is_none());
    let water = s.card(first("HOH"), false).unwrap();
    assert_eq!(
        (water.title.as_str(), water.class.map(|c| c.1)),
        ("Water", Some("solvent"))
    );
}

#[test]
fn cards_for_nucleic_acids_and_ions() {
    // 1BNA's first three nucleotides, the last made a methylcytidine,
    // and an ion.
    let pdb = format!(
        "{}HETATM   58 MG    MG A 101      10.000  10.000  10.000  1.00 20.00          MG\n",
        CGC.replace(" DC A   3", "5MC A   3")
    );
    let s = read(&pdb, Format::Pdb);
    let g = s.card(16, false).unwrap();
    assert_eq!(
        (g.title.as_str(), g.class.map(|c| c.1)),
        ("Deoxyguanosine", Some("purine"))
    );
    // A nucleic acid's strand has no helix or strand of a protein's kind.
    assert!(g.ss.is_none());
    let m = s.card(38, false).unwrap();
    assert_eq!(m.title, "Modified cytidine");
    let mg = s.card(57, false).unwrap();
    assert_eq!(
        (mg.title.as_str(), mg.class.map(|c| c.1)),
        ("Magnesium", Some("ion"))
    );
    // The ion's one atom is not named twice.
    assert!(mg.atom.is_none());
}

#[test]
fn a_simulation_names_its_atoms_by_type() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/lj-melt.lammpstrj.gz");
    let s = load_bytes("lj-melt.lammpstrj.gz", std::fs::read(path).unwrap()).unwrap();
    let card = s.card(0, false).unwrap();
    assert_eq!(card.title, "Type 1");
    assert_eq!(card.kind, Some((0, "1".to_string())));
    assert!(card.element.is_none());
}

/// `PROFOLD_LOAD=<file> cargo test --release time_load -- --ignored --nocapture`
#[test]
#[ignore]
fn time_load() {
    let path = std::env::var("PROFOLD_LOAD").expect("PROFOLD_LOAD");
    let t = std::time::Instant::now();
    let s = super::load_path(std::path::Path::new(&path)).unwrap();
    println!(
        "{} atoms, {} frames in {:?}",
        s.atoms.len(),
        s.frames.len(),
        t.elapsed()
    );
}

#[test]
fn a_dumps_other_columns_are_kept_frame_by_frame_in_id_order() {
    let text = "\
ITEM: TIMESTEP
0
ITEM: NUMBER OF ATOMS
2
ITEM: BOX BOUNDS pp pp pp
0.0 2.0
0.0 2.0
0.0 2.0
ITEM: ATOMS id type x y z c_pe vx ix
2 2 0.5 0.5 0.5 -3.5 0.2 1
1 1 0.0 0.0 0.0 -4.0 0.1 0
ITEM: TIMESTEP
100
ITEM: NUMBER OF ATOMS
2
ITEM: BOX BOUNDS pp pp pp
0.0 2.0
0.0 2.0
0.0 2.0
ITEM: ATOMS id type x y z c_pe vx ix
1 1 0.1 0.0 0.0 -2.0 0.3 0
2 2 0.5 0.5 0.5 -1.0 0.4 1
";
    let mut s = read(text, Format::LammpsDump);
    let names: Vec<&str> = s.props.iter().map(|p| p.name.as_str()).collect();
    // Image flags say where an atom is, not something about it.
    assert_eq!(names, ["c_pe", "vx"]);
    let pe = s.prop("C_PE").unwrap();
    assert_eq!(s.props[pe].values, vec![-4.0, -3.5]);
    s.set_frame(1);
    assert_eq!(s.props[pe].values, vec![-2.0, -1.0]);
    // The span runs across every frame.
    let (lo, hi) = s.prop_span(pe).unwrap();
    assert!(lo <= -3.9 && hi >= -1.1, "{lo} {hi}");
}

#[test]
fn an_extended_xyzs_numeric_columns_are_kept() {
    let text = "2
Properties=species:S:1:pos:R:3:forces:R:3:charge:R:1:fixed:L:1
Cu 0.0 0.0 0.0 0.1 0.2 0.3 -0.5 T
Cu 2.0 2.0 0.0 0.4 0.5 0.6 0.5 F
2
Properties=species:S:1:pos:R:3:forces:R:3:charge:R:1:fixed:L:1
Cu 0.1 0.0 0.0 0.0 0.0 0.0 -0.25 T
Cu 2.0 2.1 0.0 0.0 0.0 0.0 0.25 F
";
    let mut s = read(text, Format::Xyz);
    let names: Vec<&str> = s.props.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["forces_x", "forces_y", "forces_z", "charge", "fixed"]
    );
    let q = s.prop("charge").unwrap();
    assert_eq!(s.props[q].values, vec![-0.5, 0.5]);
    assert_eq!(s.props[s.prop("fixed").unwrap()].values, vec![1.0, 0.0]);
    s.set_frame(1);
    assert_eq!(s.props[q].values, vec![-0.25, 0.25]);
}

// -- what the readers and writers once got wrong --------------------------

fn sample(name: &str) -> Structure {
    let s = crate::samples::SAMPLES
        .iter()
        .find(|s| s.file.starts_with(name))
        .unwrap();
    load_bytes(s.file, s.bytes.to_vec()).unwrap()
}

/// A PDB atom line; `name` with its spaces, `number` with its insertion code.
fn pdb_line(name: &str, alt: char, res: &str, number: &str, x: f32, element: &str) -> String {
    let (number, ins) = match number.char_indices().last() {
        Some((i, c)) if i > 0 && number.len() < 4 && c.is_ascii_alphabetic() => (&number[..i], c),
        _ => (number, ' '),
    };
    format!(
        "ATOM      1 {name:<4}{alt}{res:<3} A{number:>4}{ins}   {x:>8.3}{:>8.3}{:>8.3}  1.00 10.00          {element:>2}\n",
        0.0, 0.0
    )
}

fn numbers(s: &Structure) -> Vec<String> {
    s.residues.iter().map(|r| r.number()).collect()
}

#[test]
fn an_sd_record_may_leave_its_title_blank() {
    let body = "     RDKit          3D\n\n  2  1  0  0  0  0  0  0  0  0999 V2000\n    0.0000    0.0000    0.0000 C   0  0\n    1.4000    0.0000    0.0000 O   0  0\n  1  2  1  0\nM  END\n$$$$\n";
    let s = read(&format!("\n{body}"), Format::Sdf);
    assert_eq!((s.atoms.len(), s.bonds.len()), (2, 1));
    // After another record too, where it is a second pose of the molecule.
    let s = read(&format!("x\n{body}\n{body}"), Format::Sdf);
    assert_eq!((s.atoms.len(), s.frame_count()), (2, 2));
}

#[test]
fn one_conformer_is_kept_whatever_its_letter() {
    let mut pdb = pdb_line(" CA ", ' ', "GLY", "1", 0.0, "C");
    for (alt, x) in [('B', 3.8), ('C', 4.0)] {
        pdb += &pdb_line(" CA ", alt, "SER", "2", x, "C");
    }
    for (alt, x) in [('1', 7.6), ('2', 7.8)] {
        pdb += &pdb_line(" CA ", alt, "ALA", "3", x, "C");
    }
    let s = read(&pdb, Format::Pdb);
    let x: Vec<f32> = s.atoms.iter().map(|a| a.pos[0]).collect();
    assert_eq!(x, [0.0, 3.8, 7.6]);

    let cif = "data_x\nloop_\n_atom_site.group_PDB\n_atom_site.id\n_atom_site.type_symbol\n_atom_site.label_atom_id\n_atom_site.label_alt_id\n_atom_site.label_comp_id\n_atom_site.label_asym_id\n_atom_site.label_seq_id\n_atom_site.Cartn_x\n_atom_site.Cartn_y\n_atom_site.Cartn_z\n\
        ATOM 1 C CA . GLY A 1 0 0 0\nATOM 2 C CA B SER A 2 3.8 0 0\nATOM 3 C CA C SER A 2 4.0 1 0\n";
    let s = read(cif, Format::Cif);
    assert_eq!(s.atoms.len(), 2);
    assert_eq!(s.atoms[1].pos[0], 3.8);
}

#[test]
fn residue_numbers_go_out_as_they_came_in() {
    let kept = ["-2", "-1", "52", "52A", "52B", "9999"];
    let mut pdb: String = kept
        .iter()
        .enumerate()
        .map(|(i, n)| pdb_line(" CA ", ' ', "SER", n, i as f32 * 3.8, "C"))
        .collect();
    // Hybrid-36, past what four digits hold.
    for (i, n) in ["A000", "A001", "a000"].iter().enumerate() {
        pdb += &pdb_line(" O  ", ' ', "HOH", n, 50.0 + i as f32 * 5.0, "O");
    }
    let s = read(&pdb, Format::Pdb);
    let want = [
        "-2", "-1", "52", "52A", "52B", "9999", "10000", "10001", "1223056",
    ];
    assert_eq!(numbers(&s), want);
    let back = read(&write::pdb(&s, |_| true).unwrap(), Format::Pdb);
    assert_eq!(numbers(&back), want);
    let back = read(&write::mmcif(&s, |_| true), Format::Cif);
    assert_eq!(numbers(&back), want);
}

#[test]
fn a_pdb_that_would_read_back_wrong_is_refused() {
    let s = read("2\n\nC 12345.678 0 1\nC 1 2 3\n", Format::Xyz);
    let e = write::pdb(&s, |_| true).unwrap_err().to_string();
    assert!(e.contains("mmCIF"), "{e}");
    // Nine figures below nought, seven above: what eight columns hold.
    let s = read("2\n\nC 9999.999 -999.999 1\nC 1 2 3\n", Format::Xyz);
    let back = read(&write::pdb(&s, |_| true).unwrap(), Format::Pdb);
    assert_eq!(back.atoms[0].pos, s.atoms[0].pos);
    let mut s = read(&pdb_line(" CA ", ' ', "GLY", "1", 0.0, "C"), Format::Pdb);
    s.residues[0].seq = -1000;
    assert!(write::pdb(&s, |_| true).is_err());
}

#[test]
fn mmcif_keeps_the_cell_and_a_nameless_chain() {
    let s = sample("4hhb");
    let back = read(&write::mmcif(&s, |_| true), Format::Cif);
    let (a, b) = (s.cell.unwrap().vectors, back.cell.unwrap().vectors);
    assert!((0..3).all(|k| close(a[k], b[k])), "{a:?} {b:?}");
    let s = sample("caffeine");
    let back = read(&write::mmcif(&s, |_| true), Format::Cif);
    assert_eq!(back.chains[0].id, s.chains[0].id);
    assert_eq!(back.residues[0].name, s.residues[0].name);
}

const NPT: &str =
    "sys\n1.0\n5 0 0\n0 5 0\n0 0 5\nH\n2\nDirect configuration=     1\n0 0 0\n0.5 0.5 0.5\n\
    sys\n1.0\n6 0 0\n0 6 0\n0 0 6\nH\n2\nDirect configuration=     2\n0 0 0\n0.4 0.4 0.4\n";

#[test]
fn an_xdatcar_whose_cell_changes_has_one_per_frame() {
    // Whatever its title, one that could be an element's symbol too.
    for text in [NPT.to_string(), NPT.replace("sys", "H")] {
        let mut s = read(&text, Format::Poscar);
        assert_eq!(s.frame_count(), 2);
        assert!(close(s.frames[0].pos[1], [2.5; 3]));
        assert!(close(s.frames[1].pos[1], [2.4; 3]), "{:?}", s.frames[1].pos);
        s.set_frame(1);
        assert_eq!(s.cell.unwrap().lengths(), [6.0; 3]);
    }
}

#[test]
fn a_contcars_velocities_are_no_frame_and_three_scales_are_one_each() {
    let text = "sys\n1.0\n5 0 0\n0 5 0\n0 0 5\nH\n2\nDirect\n0 0 0\n0.5 0.5 0.5\nCartesian\n0.01 0.02 0.03\n0.04 0.05 0.06\n";
    let s = read(text, Format::Poscar);
    assert_eq!((s.atoms.len(), s.frame_count()), (2, 1));
    let text = "sys\n2.0 3.0 4.0\n1 0 0\n0 1 0\n0 0 1\nH\n1\nDirect\n0.5 0.5 0.5\n";
    let s = read(text, Format::Poscar);
    assert_eq!(s.cell.unwrap().lengths(), [2.0, 3.0, 4.0]);
    assert!(close(s.atoms[0].pos, [1.0, 1.5, 2.0]));
}

/// 4HHB's way of listing an assembly: the polymer and its ligand, one chain
/// to the authors, in rows of their own.
#[test]
fn an_assembly_copies_each_atom_once() {
    let site = "data_x\n_cell.length_a 30\n_cell.length_b 40\n_cell.length_c 50\n_cell.angle_alpha 90\n_cell.angle_beta 90\n_cell.angle_gamma 90\n#\nloop_\n_atom_site.group_PDB\n_atom_site.id\n_atom_site.type_symbol\n_atom_site.label_atom_id\n_atom_site.label_alt_id\n_atom_site.label_comp_id\n_atom_site.label_asym_id\n_atom_site.label_seq_id\n_atom_site.Cartn_x\n_atom_site.Cartn_y\n_atom_site.Cartn_z\n_atom_site.auth_asym_id\n_atom_site.auth_seq_id\nATOM 1 C CA . GLY A 1 0 0 0 A 1\nHETATM 2 O O . HOH B . 9 0 0 A 101\n#\n";
    let rest = |gen: &str| {
        format!("{site}loop_\n_pdbx_struct_assembly.id\n_pdbx_struct_assembly.details\n1 x\n#\nloop_\n_pdbx_struct_assembly_gen.assembly_id\n_pdbx_struct_assembly_gen.oper_expression\n_pdbx_struct_assembly_gen.asym_id_list\n{gen}#\nloop_\n_pdbx_struct_oper_list.id\n_pdbx_struct_oper_list.matrix[1][1]\n_pdbx_struct_oper_list.matrix[1][2]\n_pdbx_struct_oper_list.matrix[1][3]\n_pdbx_struct_oper_list.vector[1]\n_pdbx_struct_oper_list.matrix[2][1]\n_pdbx_struct_oper_list.matrix[2][2]\n_pdbx_struct_oper_list.matrix[2][3]\n_pdbx_struct_oper_list.vector[2]\n_pdbx_struct_oper_list.matrix[3][1]\n_pdbx_struct_oper_list.matrix[3][2]\n_pdbx_struct_oper_list.matrix[3][3]\n_pdbx_struct_oper_list.vector[3]\n1 1 0 0 0 0 1 0 0 0 0 1 0\n2 1 0 0 20 0 1 0 0 0 0 1 0\n#\n")
    };
    let built = |gen: &str| {
        let s = read(&rest(gen), Format::Cif);
        let b = crate::assembly::build(&s, &s.assemblies[0]);
        let mut x: Vec<f32> = b.atoms.iter().map(|a| a.pos[0]).collect();
        x.sort_by(f32::total_cmp);
        x
    };
    assert_eq!(built("1 1 A\n1 1 B\n"), [0.0, 9.0]);
    assert_eq!(built("1 1,2 A\n1 1,2 B\n"), [0.0, 9.0, 20.0, 29.0]);
    // Each with operations of its own.
    assert_eq!(built("1 1,2 A\n1 1 B\n"), [0.0, 9.0, 20.0]);
    let s = read(&rest("1 1 A\n"), Format::Cif);
    assert_eq!(s.cell.unwrap().lengths(), [30.0, 40.0, 50.0]);
    // Written out and read again, it builds the same.
    let s = read(&rest("1 1,2 A\n1 1 B\n"), Format::Cif);
    let back = read(&write::mmcif(&s, |_| true), Format::Cif);
    let again = crate::assembly::build(&back, &back.assemblies[0]);
    assert_eq!(again.atoms.len(), 3);
}

#[test]
fn a_rainbow_runs_on_through_an_assemblys_copies() {
    let s = sample("1ubq");
    let mut moved = crate::assembly::IDENTITY;
    moved[0][3] = 50.0;
    let a = crate::assembly::Assembly {
        id: "1".into(),
        name: String::new(),
        parts: vec![crate::assembly::Part {
            chains: vec!["A".into()],
            labels: vec![],
            ops: vec![crate::assembly::IDENTITY, moved],
        }],
    };
    // Coloured before it is built, which is when places are worked out.
    s.along(0);
    let built = crate::assembly::build(&s, &a);
    let second = s.residues.len();
    assert!(
        (built.along(second) - 0.5).abs() < 0.01,
        "{}",
        built.along(second)
    );
    assert!((built.mass_kda() / s.mass_kda() - 2.0).abs() < 0.01);
}

#[test]
fn lammps_atom_styles_have_their_own_columns() {
    let read_as = |style: &str, row: &str| {
        let text = format!("LAMMPS data\n\n1 atoms\n1 atom types\n\n0 10 xlo xhi\n0 10 ylo yhi\n0 10 zlo zhi\n\nMasses\n\n1 12.011\n\nAtoms # {style}\n\n{row}\n");
        read(&text, Format::LammpsData).atoms[0].pos
    };
    for (style, row) in [
        ("atomic", "1 1 1 2 3 0 0 0"),
        ("charge", "1 1 0.5 1 2 3 0 0 0"),
        ("charge/kk", "1 1 0.5 1 2 3 0 0 0"),
        ("dipole", "1 1 0.5 1 2 3 0.1 0.2 0.3 0 0 0"),
        ("dipole", "1 1 0.5 1 2 3 0.1 0.2 0.3"),
        ("full", "1 1 1 0.5 1 2 3 0 0 0"),
        ("sphere", "1 1 0.5 1.5 1 2 3 0 0 0"),
        ("ellipsoid", "1 1 1 1.5 1 2 3 0 0 0"),
        ("bpm/sphere", "1 1 1 0.5 1.5 1 2 3 0 0 0"),
        ("rheo/thermal", "1 1 0 1.5 0.5 1 2 3 0 0 0"),
        ("electron", "1 1 0.5 1 1.5 1 2 3 0 0 0"),
    ] {
        assert_eq!(read_as(style, row), [1.0, 2.0, 3.0], "{style}: {row}");
    }
}

#[test]
fn a_lammps_box_may_be_set_any_way_round() {
    let text = "ITEM: TIMESTEP\n0\nITEM: NUMBER OF ATOMS\n1\nITEM: BOX BOUNDS abc origin pp pp pp\n10 0 0 1\n2 9 0 2\n1 1 8 3\nITEM: ATOMS id type x y z\n1 1 3 3 3\n";
    let c = read(text, Format::LammpsDump).cell.unwrap();
    assert_eq!(c.origin, [1.0, 2.0, 3.0]);
    assert_eq!(
        c.vectors,
        [[10.0, 0.0, 0.0], [2.0, 9.0, 0.0], [1.0, 1.0, 8.0]]
    );
}

#[test]
fn mol2_molecules_of_one_size_are_frames_only_if_they_are_the_same() {
    let m = |a: &str, b: &str| {
        format!("@<TRIPOS>MOLECULE\nm\n2 1\nSMALL\nNO_CHARGES\n@<TRIPOS>ATOM\n1 X1 0 0 0 {a}\n2 X2 1.4 0 0 {b}\n@<TRIPOS>BOND\n1 1 2 1\n")
    };
    let s = read(&(m("C.3", "O.3") + &m("N.3", "S.3")), Format::Mol2);
    assert_eq!(s.frame_count(), 1);
    assert_eq!(s.notes.len(), 1);
    let s = read(&(m("C.3", "O.3") + &m("C.3", "O.3")), Format::Mol2);
    assert_eq!(s.frame_count(), 2);
}

#[test]
fn cube_values_with_no_e_and_orbitals_on_two_lines() {
    let cube = |atoms: &str, orbitals: &str, values: &str| {
        let text = format!("t\nc\n {atoms} 0 0 0\n 2 1 0 0\n 2 0 1 0\n 2 0 0 1\n 1 1.0 0 0 0\n{orbitals}{values}\n");
        read(&text, Format::Cube).volume.unwrap().data.to_vec()
    };
    // Fortran drops the E when the exponent has three figures.
    let v = cube("1", "", "1e-1 2e-1 3e-1 4e-1 5e-1 6e-1\n7e-1 0.12345-100");
    assert_eq!(v[..2], [0.1, 0.2]);
    assert_eq!((v.len(), v[7]), (8, 0.0));
    let values: String = (100..124).map(|i| format!("{i} ")).collect();
    let one = cube("-1", " 3 1 2 3\n", &values);
    let two = cube("-1", " 3 1 2\n 3\n", &values);
    assert_eq!(one[..3], [100.0, 103.0, 106.0]);
    assert_eq!(one, two);
}

#[test]
fn elements_are_told_by_the_column_where_the_file_leaves_them_out() {
    let text = "HETATM    1 FE   HEM A   1       0.000   0.000   0.000  1.00  0.00\n\
                HETATM    2 CL1  LIG A   2       9.000   0.000   0.000  1.00  0.00\n\
                HETATM    3 BR   LIG A   2      19.000   0.000   0.000  1.00  0.00\n\
                HETATM    4 SE   MSE A   3      29.000   0.000   0.000  1.00  0.00\n\
                HETATM    5 ZN    ZN A   4      39.000   0.000   0.000  1.00  0.00\n\
                ATOM      6  CA  ALA A   5      49.000   0.000   0.000  1.00  0.00\n\
                HETATM    7  CA  LIG A   6      59.000   0.000   0.000  1.00  0.00\n\
                HETATM    8 CA    CA A   7      69.000   0.000   0.000  1.00  0.00\n";
    let s = read(text, Format::Pdb);
    let e: Vec<&str> = s.atoms.iter().map(|a| a.element.symbol()).collect();
    assert_eq!(e, ["Fe", "Cl", "Br", "Se", "Zn", "C", "C", "Ca"]);
}

#[test]
fn a_bare_flag_in_extended_xyz_costs_nothing() {
    let text = "1\nflag Lattice=\"5 0 0 0 5 0 0 0 5\" Properties=species:S:1:pos:R:3\nH 0 0 0\n";
    assert_eq!(read(text, Format::Xyz).cell.unwrap().lengths(), [5.0; 3]);
}

#[test]
fn a_crystal_says_what_it_leaves_out() {
    let alloy = "data_a\n_cell_length_a 4\n_cell_length_b 4\n_cell_length_c 4\n_cell_angle_alpha 90\n_cell_angle_beta 90\n_cell_angle_gamma 90\nloop_\n_atom_site_label\n_atom_site_type_symbol\n_atom_site_fract_x\n_atom_site_fract_y\n_atom_site_fract_z\n_atom_site_occupancy\nFe1 Fe 0 0 0 0.5\nNi1 Ni 0 0 0 0.5\n";
    let s = read(alloy, Format::Cif);
    assert_eq!(s.notes.len(), 1, "{:?}", s.notes);
    let named = alloy.replace(
        "loop_\n_atom_site_label",
        "_symmetry_space_group_name_H-M 'F m -3 m'\nloop_\n_atom_site_label",
    );
    let s = read(&named, Format::Cif);
    assert!(
        s.notes.iter().any(|n| n.contains("F m -3 m")),
        "{:?}",
        s.notes
    );
    assert!(sample("rocksalt").notes.is_empty());
}

#[test]
fn an_atom_nowhere_is_refused_and_ends_a_trajectory() {
    for bad in ["inf", "nan", "1e38"] {
        let text = format!("3\n\nC 0 0 0\nC {bad} 0 0\nC 1 1 1\n");
        let e = load_bytes("a.xyz", text.clone().into_bytes());
        assert!(e.is_err(), "{bad}");
        let after = format!(
            "3\n\nC 0 0 0\nC 1 0 0\nC 1 1 1\n{0}{0}",
            "3\n\nC 0 0 0\nC 2 0 0\nC 1 1 1\n"
        );
        let s = load_bytes("a.xyz", (after + &text).into_bytes()).unwrap();
        assert_eq!((s.frame_count(), s.notes.len()), (3, 1));
    }
}

#[test]
fn a_trajectory_whose_atoms_change_says_where_it_stopped() {
    let text = "1\n\nC 0 0 0\n1\n\nC 1 0 0\n2\n\nC 0 0 0\nC 1 0 0\n";
    let s = read(text, Format::Xyz);
    assert_eq!(s.frame_count(), 2);
    assert_eq!(s.notes.len(), 1);
    let frame = |t: usize, n: usize| {
        let rows: String = (1..=n).map(|i| format!("{i} 1 {i} 0 0\n")).collect();
        format!("ITEM: TIMESTEP\n{t}\nITEM: NUMBER OF ATOMS\n{n}\nITEM: BOX BOUNDS pp pp pp\n0 9\n0 9\n0 9\nITEM: ATOMS id type x y z\n{rows}")
    };
    let s = read(
        &(frame(0, 2) + &frame(1, 2) + &frame(2, 3)),
        Format::LammpsDump,
    );
    assert_eq!(s.frame_count(), 2);
    assert_eq!(s.notes.len(), 1);
}

/// A count far past what the file holds is an error, or what is there.
#[test]
fn counts_are_not_taken_at_their_word() {
    let files = [
        ("a.xyz", "1\n\nC 0 0 0\n99999999999999\n\nC 0 0 0\n"),
        ("a.gro", "x\n 99999999999\n"),
        ("a.dump", "ITEM: TIMESTEP\n0\nITEM: NUMBER OF ATOMS\n99999999999999\nITEM: BOX BOUNDS pp pp pp\n0 1\n0 1\n0 1\nITEM: ATOMS id type x y z\n1 1 0 0 0\n"),
        ("a.cube", "t\nc\n 1 0 0 0\n 99999 1 0 0\n 99999 0 1 0\n 99999 0 0 1\n 1 1.0 0 0 0\n1 2 3\n"),
        ("a.cube", "t\nc\n 1 0 0 0\n 9999999999 1 0 0\n 9999999999 0 1 0\n 9999999999 0 0 1\n 1 1.0 0 0 0\n1 2 3\n"),
        ("POSCAR", "s\n1\n5 0 0\n0 5 0\n0 0 5\nH\n99999999999999\nDirect\n0 0 0\n"),
        ("POSCAR", "s\n1\n5 0 0\n0 5 0\n0 0 5\nH H\n9223372036854775807 9223372036854775807\nDirect\n0 0 0\n"),
        ("a.dx", "object 1 class gridpositions counts 99999999 99999999 99999999\norigin 0 0 0\ndelta 1 0 0\ndelta 0 1 0\ndelta 0 0 1\n1 2 3\n"),
        ("a.xsf", "CRYSTAL\nPRIMVEC\n5 0 0\n0 5 0\n0 0 5\nPRIMCOORD\n99999999999999 1\n1 0 0 0\n"),
    ];
    for (name, text) in files {
        if let Ok(s) = load_bytes(name, text.as_bytes().to_vec()) {
            assert!(s.atoms.len() < 10, "{name}");
        }
    }
}

#[test]
fn nucleic_acids_weigh_what_they_do() {
    let strand = |phosphate: bool| -> f32 {
        let mut text = String::new();
        for i in 0..10 {
            for (name, e) in [(" P  ", "P"), (" C4'", "C"), (" N1 ", "N")] {
                if i > 0 || e != "P" || phosphate {
                    text += &pdb_line(name, ' ', " DA", &(i + 1).to_string(), i as f32 * 6.0, e);
                }
            }
        }
        read(&text, Format::Pdb).mass_kda()
    };
    // Ten of C10H12N5O5P, 313.21 Da, and a water: 3150.1 Da; without the
    // phosphate the chain would begin with, HPO3 less.
    assert!((strand(true) - 3.150).abs() < 0.002, "{}", strand(true));
    assert!((strand(false) - 3.070).abs() < 0.002, "{}", strand(false));
    // Ubiquitin is 8.565 kDa, and haemoglobin with its haems 64.5.
    let light = sample("1ubq").mass_kda();
    assert!((light - 8.565).abs() < 0.01, "{light}");
    let heavy = sample("4hhb").mass_kda();
    assert!((heavy - 64.4).abs() < 0.3, "{heavy}");
}
