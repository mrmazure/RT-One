//! Titres, artistes et albums comparés par les règles Day part : « Beyoncé » et « BEYONCE  » ne font qu'un.

/// Texte à comparer : sans casse, accents ni espaces en trop.
pub fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for w in crate::tags::fold(&crate::width::narrow(s)).split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// Artiste principal : « David Guetta feat. Sia » compte comme « David Guetta ». « Simon & Garfunkel » reste un seul nom.
pub fn main_artist(s: &str) -> String {
    let mut p = plain(s);
    let mut at = 0;
    let mut cut = None;
    for w in p.split(' ') {
        let bare = w.trim_start_matches(['(', '[']).trim_end_matches('.');
        // Il faut un nom avant, et un invité après : « Little Feat » est un groupe.
        if at > 0 && matches!(bare, "feat" | "ft" | "featuring") && at + w.len() < p.len() {
            cut = Some(at);
            break;
        }
        at += w.len() + 1;
    }
    if let Some(at) = cut {
        let n = p[..at].trim_end_matches([' ', ',', ';', '-', '(', '[']).len();
        if n > 0 {
            p.truncate(n);
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artiste_principal() {
        for s in ["David Guetta", " david  GUETTA ", "David Guetta feat. Sia", "David Guetta ft Sia", "David Guetta (feat. Sia & Kid Cudi)", "David Guetta, featuring Sia"] {
            assert_eq!(main_artist(s), "david guetta", "{s}");
        }
        assert_eq!(main_artist("Beyoncé"), main_artist("Beyonce\u{301} "));
        assert_eq!(main_artist("Little Feat"), "little feat");
        assert_eq!(main_artist("Feat. Inconnu"), "feat. inconnu");
        assert_eq!(main_artist("Simon & Garfunkel"), "simon & garfunkel");
        assert_eq!(main_artist("Daft Punk"), "daft punk");
        assert_eq!(main_artist("  "), "");
        assert_eq!(plain("Été  indien "), "ete indien");
    }
}
