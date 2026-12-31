//! Langue de l'interface. Tous les textes affichés viennent de `lang/fr.json`, `lang/en.json`, `lang/es.json`, `lang/it.json` et `lang/ja.json`.
//!
//! Dans le code, un texte s'écrit en français et sert de clé :
//! - `t!("Annuler")` : un texte simple ;
//! - `tf!("{n} chansons dans {}", nom)` : comme `format!`, avec les valeurs placées par la traduction ;
//! - `k!("Annuler")` : dans une constante, où la langue n'est pas connue ; `tr(CONSTANTE)` à l'affichage.
//!
//! Une clé « contexte|texte » distingue deux sens du même mot. Un texte absent du fichier s'affiche en
//! français. Les journaux de diagnostic, les données de la station et ce qui sert à relire un fichier
//! ne sont pas traduits.
//!
//! Les fichiers sont inclus dans le programme. Un dossier `lang` à côté de lui les remplace, texte par texte.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// Code enregistré dans les réglages, nom dans sa propre langue, textes d'origine.
pub const LANGS: [(&str, &str, &str); 5] = [
    ("fr", "Français", include_str!("../lang/fr.json")),
    ("en", "English", include_str!("../lang/en.json")),
    ("es", "Español", include_str!("../lang/es.json")),
    ("it", "Italiano", include_str!("../lang/it.json")),
    ("ja", "日本語", include_str!("../lang/ja.json")),
];

#[macro_export]
macro_rules! t {
    ($s:literal) => {
        $crate::i18n::tr($s)
    };
}

/// Marque un texte de constante, à traduire avec `tr` quand il est affiché.
#[macro_export]
macro_rules! k {
    ($s:literal) => {
        $s
    };
}

type Texts = HashMap<&'static str, &'static str>;

static NOW: AtomicUsize = AtomicUsize::new(0);

fn read(json: &str) -> Result<HashMap<String, String>, serde_json::Error> {
    serde_json::from_str(json.trim_start_matches('\u{feff}'))
}

fn tables() -> &'static [Texts; LANGS.len()] {
    static ALL: OnceLock<[Texts; LANGS.len()]> = OnceLock::new();
    ALL.get_or_init(|| {
        LANGS.map(|(code, _, json)| {
            let mut all = read(json).unwrap_or_default();
            if !cfg!(test) {
                let file = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("lang").join(format!("{code}.json"))));
                match file.and_then(|f| std::fs::read_to_string(f).ok()).map(|t| read(&t)) {
                    Some(Ok(own)) => all.extend(own),
                    Some(Err(e)) => crate::logger::log("ERROR", &format!("lang/{code}.json illisible, textes d'origine gardés : {e}")),
                    None => {}
                }
            }
            // Sur Mac, ces raccourcis se font avec la touche Pomme. « Ctrl » seul (cartoucheur) reste Ctrl.
            if cfg!(target_os = "macos") && !cfg!(test) {
                all.values_mut().filter(|v| v.contains("Ctrl")).for_each(|v| *v = v.replace("Ctrl+", "Cmd+").replace("Ctrl/", "Cmd/"));
            }
            // Gardés jusqu'à la fin du programme : un texte affiché est un simple `&'static str`.
            all.into_iter().map(|(k, v)| (&*k.leak(), &*v.leak())).collect()
        })
    })
}

/// Change la langue de tout ce qui sera affiché ensuite. Code inconnu : français.
pub fn set(code: &str) {
    NOW.store(LANGS.iter().position(|l| l.0 == code).unwrap_or(0), Ordering::Relaxed);
}

fn tr_in(lang: usize, key: &'static str) -> &'static str {
    match tables()[lang].get(key) {
        Some(t) => t,
        None => key.split_once('|').filter(|(c, _)| !c.contains(' ')).map_or(key, |(_, t)| t),
    }
}

/// Le texte dans la langue choisie.
pub fn tr(key: &'static str) -> &'static str {
    tr_in(NOW.load(Ordering::Relaxed), key)
}

/// Le texte dans chaque langue : pour relire un fichier exporté dans une autre.
pub fn every(key: &'static str) -> impl Iterator<Item = &'static str> {
    (0..LANGS.len()).map(move |l| tr_in(l, key))
}

/// Place les valeurs dans un texte. `{}` prend la suivante, `{1}` la deuxième, `{nom}` celle de ce nom.
fn place(text: &str, vals: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut seen: Vec<&str> = vec![];
    let mut rest = text;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        let Some(end) = tail.find('}').filter(|_| tail.starts_with('{')) else {
            out.push_str(&tail[..1]);
            rest = &tail[1..];
            continue;
        };
        let hole = &tail[1..end];
        let nth = seen.iter().filter(|s| **s == hole).count();
        seen.push(hole);
        let same = || vals.iter().filter(|v| v.0 == hole);
        let val = same().nth(nth).or_else(|| same().last()).or_else(|| vals.get(hole.parse::<usize>().ok()?));
        match val {
            Some(v) => out.push_str(&v.1),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out + rest
}

/// Utilisé par `tf!`.
pub fn fill(key: &'static str, vals: &[(&str, String)]) -> String {
    place(tr(key), vals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Textes des macros dans le code, tels que le programme les voit.
    fn keys() -> BTreeSet<(String, bool)> {
        let mut out = BTreeSet::new();
        for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap().flatten() {
            if f.path().file_name().is_some_and(|n| n == "i18n.rs") || f.path().extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let src = std::fs::read_to_string(f.path()).unwrap();
            for (mac, filled) in [("t!(", false), ("tf!(", true), ("k!(", false)] {
                for (i, _) in src.match_indices(mac) {
                    if src[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    if let Some(s) = src[i + mac.len()..].trim_start().strip_prefix('"') {
                        out.insert((literal(s), filled));
                    }
                }
            }
        }
        out
    }

    fn literal(s: &str) -> String {
        let (mut out, mut c) = (String::new(), s.chars().peekable());
        while let Some(x) = c.next() {
            match x {
                '"' => break,
                '\\' => match c.next().unwrap() {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let hex: String = c.by_ref().skip(1).take_while(|x| *x != '}').collect();
                        out.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap());
                    }
                    '\n' | '\r' => while c.next_if(|x| x.is_whitespace()).is_some() {},
                    x => out.push(x),
                },
                x => out.push(x),
            }
        }
        out
    }

    fn holes(s: &str) -> Vec<String> {
        let s = s.replace("{{", "").replace("}}", "");
        let mut v: Vec<String> = s.split('{').skip(1).filter_map(|p| p.split_once('}')).map(|p| if p.0.parse::<usize>().is_ok() { String::new() } else { p.0.to_string() }).collect();
        v.sort();
        v
    }

    /// Chaque texte du code est dans chaque fichier de langue, avec les mêmes valeurs à placer.
    #[test]
    fn textes_complets() {
        let keys = keys();
        assert!(keys.len() > 1000, "{} textes trouvés", keys.len());
        for (code, _, json) in LANGS {
            let all = read(json).unwrap();
            let missing: Vec<_> = keys.iter().filter(|(k, _)| !all.contains_key(k)).map(|k| &k.0).collect();
            assert!(missing.is_empty(), "lang/{code}.json, à ajouter : {missing:#?}");
            let used: BTreeSet<&str> = keys.iter().map(|k| k.0.as_str()).collect();
            let unused: Vec<_> = all.keys().filter(|k| !used.contains(k.as_str())).collect();
            assert!(unused.is_empty(), "lang/{code}.json, plus utilisés : {unused:#?}");
            let bad: Vec<_> = keys.iter().filter(|(k, filled)| *filled && holes(k) != holes(&all[k])).map(|k| &k.0).collect();
            assert!(bad.is_empty(), "lang/{code}.json, valeurs entre accolades différentes : {bad:#?}");
        }
    }

    /// `RTONE_TEXTES=dossier` : écrit, par langue, ce qui manque et ce qui ne sert plus.
    #[test]
    #[ignore]
    fn liste_des_manques() {
        let dir = std::env::var("RTONE_TEXTES").unwrap();
        let keys = keys();
        for (code, _, json) in LANGS {
            let all = read(json).unwrap();
            let used: BTreeSet<&str> = keys.iter().map(|k| k.0.as_str()).collect();
            let missing: BTreeSet<_> = used.iter().filter(|k| !all.contains_key(**k)).collect();
            let unused: Vec<_> = all.keys().filter(|k| !used.contains(k.as_str())).collect();
            std::fs::write(format!("{dir}/{code}.txt"), serde_json::to_string_pretty(&serde_json::json!({ "missing": missing, "unused": unused })).unwrap()).unwrap();
        }
    }

    #[test]
    fn valeurs_placees() {
        let v = |l: &[(&'static str, &str)]| l.iter().map(|(k, v)| (*k, v.to_string())).collect::<Vec<_>>();
        assert_eq!(place("{} sur {} : {nom}", &v(&[("", "1"), ("", "2"), ("nom", "x")])), "1 sur 2 : x");
        assert_eq!(place("{nom} : {1} puis {0}", &v(&[("", "a"), ("", "b"), ("nom", "x")])), "x : b puis a");
        assert_eq!(place("{v:.1} {{ok}} } {rien}", &v(&[("v:.1", "2.5")])), "2.5 {ok} } {rien}");
        let (n, nom) = (3, "Max");
        assert_eq!(rt_macros::tf!("{n:02} — {} — {nom}", nom.len() + 1), "03 — 4 — Max");
    }

    #[test]
    fn anglais_et_retour() {
        assert_eq!(every("Annuler").collect::<Vec<_>>(), ["Annuler", "Cancel", "Cancelar", "Annulla", "キャンセル"]);
        assert_eq!(tr_in(1, "texte jamais écrit"), "texte jamais écrit");
        assert_eq!(tr_in(1, "menu|Rien"), "Rien");
    }
}
