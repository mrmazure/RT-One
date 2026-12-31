//! Points de mix exacts de MB Studio, lus dans sa base `MBSongs.dat`.
//!
//! L'export CSV ne donne que des durées coupées à la seconde et comptées depuis le point Début, qui
//! n'y figure pas. Sa colonne « Indice » est le numéro de la fiche dans `MBSongs.dat`, où les points
//! sont en secondes, avec leurs décimales, comptés depuis le début du fichier audio.

use crate::csv_io::decode_1252;
use crate::model::{Marks, Song};
use std::path::{Path, PathBuf};

const HEAD: usize = 472;
const REC: usize = 1036;
const FILE: std::ops::Range<usize> = 120..250;
const POINTS: usize = 912;

/// Ce que le CSV dit d'une chanson : le lien vers sa fiche, et de quoi la vérifier.
#[derive(Clone, Debug, Default)]
pub struct MbRow {
    pub index: Option<usize>,
    /// Nom du fichier audio, ou sa fin si un `;` l'a coupé en morceaux.
    pub file: String,
    pub cut: bool,
    /// Durée de Début à Next, de Début à la fin de l'intro, et d'Outro à Next (s, coupées à l'unité).
    pub dur: f64,
    pub intro: f64,
    pub outro: f64,
}

pub struct MbBase {
    pub path: PathBuf,
    bytes: Vec<u8>,
    /// Nom du fichier audio de chaque fiche, sous la forme de `key`.
    names: Vec<String>,
}

/// Nom comparable : les espaces insécables et les octets sans signification diffèrent d'un export à l'autre.
fn key(name: &str) -> String {
    let s: String = name.chars().filter(|c| !('\u{80}'..='\u{9f}').contains(c)).map(|c| if c == '\u{a0}' { ' ' } else { c }).collect();
    s.trim().to_lowercase()
}

pub struct MbRec {
    pub file: String,
    pub marks: Marks,
    /// Durée du fichier audio.
    pub length: f64,
}

impl MbBase {
    pub fn open(path: &Path) -> Result<MbBase, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        if bytes.len() < HEAD + REC || (bytes.len() - HEAD) % REC != 0 {
            return Err(t!("ce n'est pas une base de chansons MB Studio (MBSongs.dat)").into());
        }
        Ok(MbBase::new(path.to_path_buf(), bytes))
    }

    fn new(path: PathBuf, bytes: Vec<u8>) -> MbBase {
        let names = bytes[HEAD..].chunks_exact(REC).map(|r| key(&decode_1252(&r[FILE]))).collect();
        MbBase { path, bytes, names }
    }

    fn rec(&self, i: usize) -> Option<MbRec> {
        let at = i.checked_mul(REC)?.checked_add(HEAD)?;
        let r = self.bytes.get(at..at.checked_add(REC)?)?;
        let v = |k: usize| {
            let p = POINTS + k * 4;
            let x = f32::from_le_bytes([r[p], r[p + 1], r[p + 2], r[p + 3]]) as f64;
            if x.is_finite() && x > 0.0 { (x * 1000.0).round() / 1000.0 } else { 0.0 }
        };
        let mut m = Marks { start: v(0), intro: v(1), refrain_in: v(2), refrain_out: v(3), outro: v(4), end: v(5), fade_in: 0.0 };
        // Un refrain sans fin, ou une Outro après Next, ne veut rien dire.
        if m.refrain_out <= m.refrain_in {
            (m.refrain_in, m.refrain_out) = (0.0, 0.0);
        }
        if m.outro >= m.end {
            m.outro = 0.0;
        }
        if m.intro <= m.start {
            m.intro = 0.0;
        }
        Some(MbRec { file: decode_1252(&r[FILE]).trim().to_string(), marks: m, length: v(7) })
    }

    /// Fiche de cette ligne du CSV : même fichier audio et même durée, sinon elle a changé entre l'export
    /// et la copie de la base.
    pub fn find(&self, row: &MbRow) -> Option<MbRec> {
        let file = key(&row.file);
        let fits = |i: usize| {
            let name = self.names.get(i)?;
            if file.is_empty() || !(if row.cut { name.ends_with(&file) } else { *name == file }) {
                return None;
            }
            let r = self.rec(i)?;
            let len = r.marks.end - r.marks.start - row.dur;
            (r.marks.end > 0.0 && (-0.1..=1.1).contains(&len)).then_some(r)
        };
        let known = row.index.and_then(fits);
        if known.is_some() || !row.cut {
            return known;
        }
        // Ligne décalée dont le numéro est illisible : la fiche qui porte ce nom, si elle est la seule.
        let mut all = (0..self.names.len()).filter_map(fits);
        let first = all.next();
        first.filter(|_| all.next().is_none())
    }

    pub fn known(&self, rows: &[MbRow]) -> usize {
        rows.iter().filter(|r| self.find(r).is_some()).count()
    }
}

/// Sans la fiche, le mieux que le CSV permette : en général 0,5 s perdue à l'arrondi et 0,3 s de Début.
pub fn rounded(row: &MbRow) -> Marks {
    let end = if row.dur > 0.0 { row.dur + 0.8 } else { 0.0 };
    Marks {
        intro: if row.intro > 0.0 { row.intro + 0.8 } else { 0.0 },
        outro: if row.outro > 0.0 && row.dur > row.outro { end - row.outro - 0.5 } else { 0.0 },
        end,
        ..Default::default()
    }
}

/// Points venus d'un CSV, arrondis, que personne n'a touchés depuis.
pub fn untouched(m: &Marks) -> bool {
    let is = |v: f64, f: f64| ((v - f).round() - (v - f)).abs() < 0.001;
    m.start == 0.0 && (is(m.end, 0.0) || is(m.end, 0.8)) && (is(m.intro, 0.0) || is(m.intro, 0.8)) && (is(m.outro, 0.0) || is(m.outro, 0.3))
}

/// Met les points exacts dans une chanson lue dans le CSV. Rend `false` s'il a fallu garder les arrondis.
pub fn place(s: &mut Song, row: &MbRow, base: Option<&MbBase>) -> bool {
    let Some(r) = base.and_then(|b| b.find(row)) else {
        s.marks = rounded(row);
        s.duration = s.marks.end;
        return false;
    };
    s.duration = r.length.max(r.marks.end);
    s.marks = r.marks;
    if row.cut {
        s.path = r.file;
    }
    true
}

/// La copie de `MBSongs.dat` qui correspond le mieux à ce CSV, parmi les endroits habituels.
pub fn locate(csv: &Path, rows: &[MbRow]) -> Option<MbBase> {
    let mut at: Vec<PathBuf> = csv.parent().map(|d| d.join("MBSongs.dat")).into_iter().collect();
    if let Some(a) = std::env::var_os("APPDATA") {
        at.push(PathBuf::from(a).join("MBRemoteRS\\Download\\MBSongs.dat"));
    }
    at.extend(["C:\\MBStudio\\MBSongs.dat", "C:\\MBStudioDemo\\MBSongs.dat"].map(PathBuf::from));
    let mut best: Option<(usize, MbBase)> = None;
    for b in at.iter().filter_map(|p| MbBase::open(p).ok()) {
        let n = b.known(rows);
        if n > best.as_ref().map_or(0, |x| x.0) {
            best = Some((n, b));
        }
    }
    best.map(|x| x.1)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Base d'une seule fiche, au rang 1.
    pub fn base(file: &str, p: [f32; 8]) -> MbBase {
        let mut bytes = vec![0u8; HEAD + REC * 2];
        let at = HEAD + REC;
        bytes[at..at + REC].fill(b' ');
        bytes[at + FILE.start..at + FILE.start + file.len()].copy_from_slice(file.as_bytes());
        for (k, v) in p.iter().enumerate() {
            bytes[at + POINTS + k * 4..at + POINTS + k * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        MbBase::new(PathBuf::new(), bytes)
    }

    #[test]
    fn points_exacts_ou_arrondis() {
        let b = base("A.mp3", [2.97, 8.85, 42.46, 60.35, 217.18, 219.52, 0.0, 223.09]);
        let row = MbRow { index: Some(1), file: "a.MP3".into(), cut: false, dur: 216.0, intro: 5.0, outro: 2.0 };
        let mut s = Song::default();
        assert!(place(&mut s, &row, Some(&b)));
        let m = &s.marks;
        assert_eq!([m.start, m.intro, m.refrain_in, m.refrain_out, m.outro, m.end, s.duration], [2.97, 8.85, 42.46, 60.35, 217.18, 219.52, 223.09]);
        assert!(!untouched(m));
        // Autre fichier à ce rang, autre durée, rang absent ou pas de base : arrondis, jamais d'autres points.
        for r in [MbRow { file: "B.mp3".into(), ..row.clone() }, MbRow { dur: 214.0, ..row.clone() }, MbRow { index: Some(9), ..row.clone() }, MbRow { index: None, ..row.clone() }] {
            assert!(!place(&mut s, &r, Some(&b)) && untouched(&s.marks));
            assert!((s.marks.end - r.dur - 0.8).abs() < 1e-9 && s.marks.refrain_in == 0.0);
        }
        // Ancien import, et chanson retouchée dans RT One.
        assert!(untouched(&Marks { intro: 5.0, outro: 214.0, end: 216.0, ..Default::default() }));
        assert!(!untouched(&Marks { intro: 5.0, outro: 214.0, end: 252.08, ..Default::default() }));
    }
}
