//! Fichier retrouvé d'après la date et l'heure : « tophoraire_{HH}h.mp3 » donne « tophoraire_14h.mp3 » à 14 h.
//! Fichier identique dans RT One et dans RT Link (`one/src`).

use chrono::{Datelike, Days, Duration, Months, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Quel fichier prendre si plusieurs correspondent.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Among {
    /// Le dernier modifié.
    #[default]
    Newest,
    /// Le premier, puis le dernier, par ordre alphabétique.
    First,
    Last,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct Dated {
    /// Chemin complet ; balises, `*` et `?` dans le nom comme dans les dossiers.
    pub path: String,
    /// Date fixe (AAAA-MM-JJ) ; sinon celle du passage, décalée de `days`.
    pub date: Option<String>,
    pub days: i32,
    /// Heure fixe (secondes depuis minuit) ; sinon celle du passage, décalée de `mins`.
    pub time: Option<u32>,
    pub mins: i32,
    pub among: Among,
    /// Fichier absent : essayer aussi les jours d'avant, jusqu'à `back`.
    pub back: u32,
    /// Fichier joué si rien n'est trouvé.
    pub spare: String,
}

/// Balises proposées, et ce qu'elles donnent.
pub const DATE_TAGS: [(&str, &str); 16] = [
    ("{DD}", k!("Jour du mois, 2 chiffres")),
    ("{MM}", k!("Mois, 2 chiffres")),
    ("{YY}", k!("Année, 2 chiffres")),
    ("{YYYY}", k!("Année, 4 chiffres")),
    ("{DATE}", k!("Date complète, avec des tirets")),
    ("{D}", k!("Jour du mois, sans zéro")),
    ("{M}", k!("Mois, sans zéro")),
    ("{JOUR}", k!("Jour de la semaine en français")),
    ("{MOIS}", k!("Mois en français")),
    ("{DAY}", k!("Jour de la semaine en anglais")),
    ("{MONTH}", k!("Mois en anglais")),
    ("{JJJ}", k!("Jour de la semaine en français, 3 lettres")),
    ("{DDD}", k!("Jour de la semaine en anglais, 3 lettres")),
    ("{N}", k!("Jour de la semaine en chiffre, lundi = 1")),
    ("{WW}", k!("Numéro de la semaine, 2 chiffres")),
    ("{DOY}", k!("Jour de l'année, 3 chiffres")),
];
pub const TIME_TAGS: [(&str, &str); 9] = [
    ("{HH}", k!("Heure de 00 à 23, 2 chiffres")),
    ("{mm}", k!("Minutes, 2 chiffres (en minuscules)")),
    ("{SS}", k!("Secondes, 2 chiffres")),
    ("{H}", k!("Heure de 0 à 23, sans zéro")),
    ("{m}", k!("Minutes, sans zéro (en minuscules)")),
    ("{HH12}", k!("Heure de 01 à 12, 2 chiffres")),
    ("{H12}", k!("Heure de 1 à 12, sans zéro")),
    ("{AMPM}", k!("AM ou PM")),
    ("{HH+1}", k!("Heure suivante (+ ou - un nombre marche avec toutes les balises)")),
];

const JOURS: [&str; 7] = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"];
const DAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
const MOIS: [&str; 12] = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];
const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];

/// Valeur d'une balise. Seules `m` et `M` se distinguent par la casse : minutes et mois.
fn value(tag: &str, at: NaiveDateTime) -> Option<String> {
    let tag = tag.trim();
    let (name, shift) = match tag.find(['+', '-']) {
        Some(i) => (tag[..i].trim_end(), tag[i..].replace(' ', "").parse::<i32>().ok().filter(|n| n.abs() <= 9999)?),
        None => (tag, 0),
    };
    let key = match name {
        "m" => "MIN1".to_string(),
        "mm" => "MIN".to_string(),
        n => n.to_uppercase(),
    };
    let n = shift as i64;
    let months = |k: i64| {
        let m = Months::new(k.unsigned_abs() as u32);
        if k < 0 { at.checked_sub_months(m) } else { at.checked_add_months(m) }
    };
    let t = match key.as_str() {
        "HH" | "H" | "HH12" | "H12" | "AMPM" => at.checked_add_signed(Duration::hours(n)),
        "MIN" | "MIN1" => at.checked_add_signed(Duration::minutes(n)),
        "SS" | "S" => at.checked_add_signed(Duration::seconds(n)),
        "MM" | "M" | "MOIS" | "MONTH" => months(n),
        "YYYY" | "AAAA" | "YY" | "AA" => months(n * 12),
        "WW" | "W" | "GGGG" => at.checked_add_signed(Duration::weeks(n)),
        _ => at.checked_add_signed(Duration::days(n)),
    }?;
    let (wd, mo) = (t.weekday().num_days_from_monday() as usize, t.month0() as usize);
    let h12 = t.hour12().1;
    Some(match key.as_str() {
        "DD" | "JJ" => format!("{:02}", t.day()),
        "D" | "J" => t.day().to_string(),
        "MM" => format!("{:02}", t.month()),
        "M" => t.month().to_string(),
        "YYYY" | "AAAA" => format!("{:04}", t.year()),
        "YY" | "AA" => format!("{:02}", t.year().rem_euclid(100)),
        "DATE" => t.format("%Y-%m-%d").to_string(),
        "JOUR" => JOURS[wd].into(),
        "DAY" => DAYS[wd].into(),
        "JJJ" => JOURS[wd][..3].into(),
        "DDD" => DAYS[wd][..3].into(),
        "MOIS" => MOIS[mo].into(),
        "MONTH" => MONTHS[mo].into(),
        "N" => (wd + 1).to_string(),
        "WW" => format!("{:02}", t.iso_week().week()),
        "W" => t.iso_week().week().to_string(),
        // L'année à laquelle appartient cette semaine : elle diffère autour du 1er janvier.
        "GGGG" => format!("{:04}", t.iso_week().year()),
        "DOY" => format!("{:03}", t.ordinal()),
        "HH" => format!("{:02}", t.hour()),
        "H" => t.hour().to_string(),
        "HH12" => format!("{h12:02}"),
        "H12" => h12.to_string(),
        "AMPM" => if t.hour() < 12 { "AM" } else { "PM" }.into(),
        "MIN" => format!("{:02}", t.minute()),
        "MIN1" => t.minute().to_string(),
        "SS" => format!("{:02}", t.second()),
        "S" => t.second().to_string(),
        _ => return None,
    })
}

/// Remplace les balises. `Err` : la première qui n'existe pas, ou qui n'est pas fermée.
pub fn expand(text: &str, at: NaiveDateTime) -> Result<String, String> {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('}') else { return Err(rest[i..].into()) };
        let tag = &rest[i..=i + j];
        out.push_str(&value(&tag[1..tag.len() - 1], at).ok_or(tag)?);
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

const SEP: [char; 2] = ['/', '\\'];

/// Dossier d'avant la première balise, et le reste du chemin.
fn split(path: &str) -> Option<(&str, &str)> {
    let path = path.trim();
    let first = path.find(['{', '*', '?']).unwrap_or(path.len());
    let cut = path[..first].rfind(SEP)?;
    Some((&path[..=cut], &path[cut + 1..]))
}

/// Dossier d'où partent les recherches : aucun fichier n'est pris ailleurs.
pub fn root(path: &str) -> &str {
    split(path).map_or("", |x| x.0)
}

/// Retrouve ici un dossier venu d'un autre ordinateur. Posé par RT One au départ ; RT Link n'en a pas.
pub static ELSEWHERE: std::sync::OnceLock<fn(&str) -> Option<String>> = std::sync::OnceLock::new();

/// Le même chemin, avec le dossier d'ici.
fn moved(path: &str) -> Option<String> {
    let (root, rest) = split(path)?;
    let here = ELSEWHERE.get()?(root)?;
    Some(format!("{here}{}{rest}", std::path::MAIN_SEPARATOR))
}

/// Minuscules et sans accents : « Février » et « fevrier » se valent.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' => out.push('a'),
            'ç' => out.push('c'),
            'é' | 'è' | 'ê' | 'ë' => out.push('e'),
            'î' | 'ï' | 'í' | 'ì' => out.push('i'),
            'ñ' => out.push('n'),
            'ô' | 'ö' | 'ó' | 'ò' | 'õ' => out.push('o'),
            'ù' | 'û' | 'ü' | 'ú' => out.push('u'),
            'ÿ' => out.push('y'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            // Accents écrits à part, comme sur Mac.
            '\u{300}'..='\u{36f}' => {}
            c => out.push(c),
        }
    }
    out
}

/// `*` : n'importe quelle suite ; `?` : un signe.
fn matches(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < n.len() {
        if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            (i, j) = (i + 1, j + 1);
        } else if let Some((s, k)) = star {
            (i, j, star) = (s + 1, k + 1, Some((s, k + 1)));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

const MAX: usize = 5000;

/// Le nom écrit sans extension accepte toutes celles des sons.
fn search(path: &str, at: NaiveDateTime, among: Among) -> Option<PathBuf> {
    let (root, rest) = split(path)?;
    if !Path::new(root).is_absolute() {
        return None;
    }
    let rest = expand(rest, at).ok()?;
    let parts: Vec<&str> = rest.split(SEP).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.iter().any(|p| p.trim() == "..") || root.split(SEP).any(|p| p.trim() == "..") {
        return None;
    }
    let mut now = vec![PathBuf::from(root)];
    for (k, part) in parts.iter().enumerate() {
        let last = k + 1 == parts.len();
        let bare = last && !crate::app::is_audio(Path::new(part));
        let wild = part.contains(['*', '?']);
        let want = fold(part);
        let mut next = vec![];
        for dir in now {
            // Nom complet : inutile de lire tout le dossier.
            let exact = dir.join(part);
            if !wild && !bare && if last { exact.is_file() } else { exact.is_dir() } {
                next.push(exact);
                continue;
            }
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with('.') || next.len() >= MAX {
                    continue;
                }
                let p = e.path();
                let named = matches(&want, &fold(&name)) || (bare && p.file_stem().is_some_and(|s| matches(&want, &fold(&s.to_string_lossy()))));
                if named && if last { crate::app::is_audio(&p) && p.is_file() } else { p.is_dir() } {
                    next.push(p);
                }
            }
        }
        now = next;
    }
    let key = |p: &PathBuf| fold(&p.to_string_lossy());
    match among {
        Among::Newest => now.into_iter().max_by_key(|p| (std::fs::metadata(p).and_then(|m| m.modified()).ok(), key(p))),
        Among::First => now.into_iter().min_by_key(key),
        Among::Last => now.into_iter().max_by_key(key),
    }
}

/// Dernier élément d'un chemin.
pub fn last_part(path: &str) -> &str {
    path.trim().trim_end_matches(SEP).rsplit(SEP).next().unwrap_or("")
}

impl Dated {
    /// Date et heure cherchées, pour un passage à `now`.
    pub fn moment(&self, now: NaiveDateTime) -> NaiveDateTime {
        let fixed = self.date.as_deref().and_then(|d| NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok());
        // Une heure décalée peut changer de jour ; une heure fixe reste dans le sien.
        let base = if self.time.is_some() { now } else { now + Duration::minutes(self.mins.clamp(-600_000, 600_000) as i64) };
        let day = fixed.unwrap_or_else(|| base.date() + Duration::days(self.days.clamp(-40_000, 40_000) as i64));
        let time = self.time.and_then(|t| NaiveTime::from_num_seconds_from_midnight_opt(t % 86400, 0)).unwrap_or(base.time());
        day.and_time(time)
    }

    /// Chemin cherché, balises remplacées. `Err` : une balise qui n'existe pas.
    pub fn wanted(&self, now: NaiveDateTime) -> Result<String, String> {
        expand(self.path.trim(), self.moment(now))
    }

    /// Fichier à jouer pour un passage à `now`. Lit le disque.
    pub fn find(&self, now: NaiveDateTime) -> Option<String> {
        let at = self.moment(now);
        let local = |p: &str| if Path::new(root(p)).is_dir() { None } else { moved(p) }.unwrap_or_else(|| p.trim().to_string());
        let path = local(&self.path);
        let found = (0..=self.back.min(366)).find_map(|b| search(&path, at.checked_sub_days(Days::new(b as u64))?, self.among));
        let spare = || Some(PathBuf::from(local(&self.spare))).filter(|p| p.is_absolute() && crate::app::is_audio(p) && p.is_file());
        found.or_else(spare).map(|p| p.to_string_lossy().to_string())
    }

    /// `file` peut-il venir de cette recherche ?
    pub fn allows(&self, file: &str) -> bool {
        let clean = |s: &str| s.replace('\\', "/").to_lowercase();
        let under = |path: &str| {
            let r = clean(root(path));
            !r.is_empty() && clean(file).starts_with(&r) && !file.split(SEP).any(|p| p.trim() == "..")
        };
        file == self.spare.trim() || under(&self.path) || moved(&self.path).is_some_and(|p| under(&p)) || moved(&self.spare).is_some_and(|p| p == file)
    }

    pub fn lack(&self) -> Option<&'static str> {
        let at = NaiveDate::default().and_time(NaiveTime::default());
        if self.path.trim().is_empty() {
            Some(t!("Indiquez le fichier à chercher."))
        } else if expand(&self.path, at).is_err() {
            Some(t!("Une balise n'existe pas, ou il lui manque une accolade."))
        } else if split(&self.path).is_none_or(|(r, rest)| r.trim_matches(SEP).is_empty() && cfg!(windows) || rest.is_empty()) {
            Some(t!("Indiquez aussi le dossier, par exemple D:\\Sons\\top_{HH}h.mp3"))
        } else if self.date.as_deref().is_some_and(|d| NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").is_err()) {
            Some(t!("Choisissez la date."))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[test]
    fn balises() {
        let t = le("2026-02-03 14:05:09");
        let x = |s: &str| expand(s, t).unwrap();
        assert_eq!(x("tophoraire_{HH}h.mp3"), "tophoraire_14h.mp3");
        assert_eq!(x("{DD}{MM}{YY} {JJ}/{MM}/{AAAA} {D}-{M} {DATE}"), "030226 03/02/2026 3-2 2026-02-03");
        assert_eq!(x("{mm} {MM} {m} {M} {min} {ss} {s}"), "05 02 5 2 05 09 9");
        assert_eq!(x("{hh} {H} {HH12}{AMPM} {H12}"), "14 14 02PM 2");
        assert_eq!(x("{JOUR} {JJJ} {DAY} {DDD} {MOIS} {MONTH} {N} {WW} {DOY}"), "mardi mar tuesday tue février february 2 06 034");
        // Décalages, avec changement de jour, de mois et d'année.
        assert_eq!(x("{HH}h-{HH+1}h {DD-3} {MM-2} {YYYY-1} {mm + 55}"), "14h-15h 31 12 2025 00");
        assert_eq!(expand("{HH+1}", le("2026-02-03 23:30:00")).unwrap(), "00");
        // La semaine 1 de 2027 commence le 4 janvier : le 1er appartient à 2026.
        assert_eq!(expand("{GGGG}-{WW}", le("2027-01-01 08:00:00")).unwrap(), "2026-53");
        for (bad, tag) in [("a{XX}.mp3", "{XX}"), ("a{HH", "{HH"), ("{}", "{}"), ("{HH+}", "{HH+}")] {
            assert_eq!(expand(bad, t).unwrap_err(), tag);
        }
        // Toutes celles qui sont proposées existent.
        DATE_TAGS.iter().chain(&TIME_TAGS).for_each(|(tag, _)| assert!(expand(tag, t).is_ok(), "{tag}"));
    }

    #[test]
    fn moments() {
        let now = le("2026-12-31 23:30:00");
        let w = Dated::default();
        assert_eq!(w.moment(now), now);
        assert_eq!(Dated { days: -1, ..w.clone() }.moment(now), le("2026-12-30 23:30:00"));
        assert_eq!(Dated { mins: 60, ..w.clone() }.moment(now), le("2027-01-01 00:30:00"));
        assert_eq!(Dated { date: Some("2020-02-29".into()), ..w.clone() }.moment(now), le("2020-02-29 23:30:00"));
        assert_eq!(Dated { time: Some(8 * 3600), days: 1, mins: 500, ..w }.moment(now), le("2027-01-01 08:00:00"));
    }

    #[test]
    fn jokers() {
        for (p, n, ok) in [("a*c", "abbc", true), ("a*c", "abcd", false), ("*", "", true), ("a?c", "abc", true), ("a?c", "ac", false), ("*b*b", "abab", true), ("a**", "a", true)] {
            assert_eq!(matches(p, n), ok, "{p} {n}");
        }
    }

    #[test]
    fn recherche() {
        let d = std::env::temp_dir().join(format!("rtone-balises-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("2026/02 Février")).unwrap();
        for f in ["top_14h.mp3", "top_15h.WAV", "flash 03-02-2026 politique.mp3", "flash 03-02-2026 sport.mp3", "flash 01-02-2026.mp3", "secours.mp3", "top_16h.txt", "2026/02 Février/Journal_mardi.mp3"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        let sep = std::path::MAIN_SEPARATOR;
        let w = |p: &str| Dated { path: format!("{}{sep}{p}", d.display()), ..Default::default() };
        let nom = |w: &Dated, t: &str| w.find(le(t)).map(|f| last_part(&f).to_string());
        let t = "2026-02-03 14:59:59";
        assert_eq!(nom(&w("top_{HH}h.mp3"), t).as_deref(), Some("top_14h.mp3"));
        // Sans extension, et sans tenir compte des majuscules.
        assert_eq!(nom(&w("TOP_{HH+1}h"), t).as_deref(), Some("top_15h.WAV"));
        // Un fichier qui n'est pas un son n'est jamais pris.
        assert_eq!(nom(&w("top_{HH+2}h.*"), t), None);
        assert_eq!(nom(&Dated { among: Among::First, ..w("flash {DD}-{MM}-{YYYY}*") }, t).as_deref(), Some("flash 03-02-2026 politique.mp3"));
        assert_eq!(nom(&Dated { among: Among::Last, ..w("flash {DD}-{MM}-{YYYY}*") }, t).as_deref(), Some("flash 03-02-2026 sport.mp3"));
        // Balises et accents dans les dossiers.
        for p in ["{YYYY}/{MM} fevrier/journal_{JOUR}.mp3", "{YYYY}/{MM} {MOIS}/journal_{JOUR}"] {
            assert_eq!(nom(&w(p), t).map(|n| n.to_lowercase()).as_deref(), Some("journal_mardi.mp3"), "{p}");
        }
        // Absent ce jour-là : un des jours d'avant, sinon le secours.
        let hier = Dated { back: 1, ..w("flash {DD}-{MM}-{YYYY}.mp3") };
        assert_eq!((nom(&hier, t), nom(&hier, "2026-02-02 08:00:00").as_deref()), (None, Some("flash 01-02-2026.mp3")));
        let aide = Dated { spare: d.join("secours.mp3").to_string_lossy().into(), ..hier };
        assert_eq!(nom(&aide, t).as_deref(), Some("secours.mp3"));
        // Jamais hors du dossier.
        assert_eq!(nom(&w("2026/../top_{HH}h.mp3"), t), None);
        assert!(aide.allows(&aide.spare) && aide.allows(&d.join("top_14h.mp3").to_string_lossy()) && !aide.allows("//pirate/x.mp3"));
        assert_eq!(nom(&Dated { path: "top_{HH}h.mp3".into(), ..Default::default() }, t), None);
        // Base venue d'un autre ordinateur : le dossier d'ici prend la place du sien.
        let _ = ELSEWHERE.set(|p| p.contains("tops-ailleurs").then(|| std::env::temp_dir().join(format!("rtone-date-ici-{}", std::process::id())).to_string_lossy().into_owned()));
        let ici = std::env::temp_dir().join(format!("rtone-date-ici-{}", std::process::id()));
        std::fs::create_dir_all(&ici).unwrap();
        std::fs::write(ici.join("top_14h.mp3"), "x").unwrap();
        for p in ["Q:\\Radio\\tops-ailleurs\\", "/Volumes/DD/tops-ailleurs/", "/media/dd/tops-ailleurs/"] {
            let w = Dated { path: format!("{p}top_{{HH}}h.mp3"), ..Default::default() };
            let f = w.find(le(t)).expect(p);
            assert!(f.ends_with("top_14h.mp3") && w.allows(&f) && !w.allows("//pirate/x.mp3"), "{p}");
            let w = Dated { path: "/rien/x_{HH}.mp3".into(), spare: format!("{p}top_14h.mp3"), ..Default::default() };
            assert!(w.find(le(t)).is_some_and(|f| w.allows(&f)), "secours {p}");
        }
        std::fs::remove_dir_all(ici).unwrap();
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn manques() {
        let w = |p: &str| Dated { path: p.into(), ..Default::default() };
        assert!(w("").lack().is_some() && w("D:\\a_{XY}.mp3").lack().is_some() && w("top_{HH}.mp3").lack().is_some());
        assert!(w("D:\\Sons\\a_{HH}.mp3").lack().is_none() && w("D:\\{YYYY}\\a.mp3").lack().is_none());
        assert_eq!((root("D:\\Sons\\{YYYY}\\a.mp3"), root("/a/b/top_{HH}.mp3"), root("x.mp3")), ("D:\\Sons\\", "/a/b/", ""));
    }
}
