//! Journal de diagnostic quotidien (un fichier par jour dans `<data_dir>/logs/`)
//! et journal dédié aux erreurs/alertes (`rt-one-errors-AAAA-MM-JJ.log`).
//!
//! Permet de tracer toutes les actions du moteur audio, des transitions, des voice tracks,
//! de la programmation et de la normalisation, ainsi que de consulter toutes les erreurs
//! (chansons introuvables, détecteur de silence, alertes absence de signal, etc.) depuis
//! Configuration > Log.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

const MAX_MEMORY_ERRORS: usize = 2000;

#[derive(Clone, Debug)]
pub struct ErrorEntry {
    pub date: String,
    pub time: String,
    pub category: String,
    pub message: String,
}

static ENABLED: AtomicBool = AtomicBool::new(true);
/// Mesures détaillées du son (« AUDIO_DIAG ») : des milliers de lignes par heure, pour une recherche de panne seulement.
static DIAG: AtomicBool = AtomicBool::new(false);
/// Journaux du jour gardés ouverts : général et erreurs.
static FILES: Mutex<[Option<(PathBuf, fs::File)>; 2]> = Mutex::new([None, None]);
static ERRORS: OnceLock<Mutex<Vec<ErrorEntry>>> = OnceLock::new();
static LOADED_TODAY: AtomicBool = AtomicBool::new(false);

fn errors_buf() -> &'static Mutex<Vec<ErrorEntry>> {
    ERRORS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Cache les mots de passe des adresses : `icecast://source:secret@serveur` devient `icecast://source:***@serveur`.
pub fn hide_passwords(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let url = &tail[..tail.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>')).unwrap_or(tail.len())];
        // Le dernier « @ » : un mot de passe peut lui-même en contenir un.
        let (host, query) = url.split_at(url.find('?').unwrap_or(url.len()));
        match (host.find(':'), host.rfind('@')) {
            (Some(a), Some(b)) if a < b => {
                out.push_str(&host[..=a]);
                out.push_str("***");
                out.push_str(&host[b..]);
            }
            _ => out.push_str(host),
        }
        // « ?token=... » vaut un mot de passe.
        for (i, part) in query.split_inclusive(['?', '&']).enumerate() {
            let cut = part.find('=').map_or(0, |c| c + 1);
            let name = part[..cut].to_lowercase();
            let secret = i > 0 && ["token", "key", "pass", "pwd", "secret", "auth", "sig"].iter().any(|k| name.contains(k));
            if secret {
                out.push_str(&part[..cut]);
                out.push_str("***");
                out.push_str(if part.ends_with('&') { "&" } else { "" });
            } else {
                out.push_str(part);
            }
        }
        rest = &tail[url.len()..];
    }
    out.push_str(rest);
    out
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn set_diag(on: bool) {
    DIAG.store(on, Ordering::Relaxed);
}

pub fn diag() -> bool {
    DIAG.load(Ordering::Relaxed)
}

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn is_error_category(category: &str) -> bool {
    matches!(category.to_ascii_uppercase().as_str(), "ERROR" | "WARN" | "SILENCE" | "ALERT" | "ALERTE")
}

pub fn logs_dir() -> PathBuf {
    let d = crate::model::data_dir().join("logs");
    let _ = fs::create_dir_all(&d);
    d
}

pub fn today_log_path() -> PathBuf {
    let day = crate::ntp::now().format("%Y-%m-%d").to_string();
    logs_dir().join(format!("rt-one-{day}.log"))
}

pub fn today_error_log_path() -> PathBuf {
    let day = crate::ntp::now().format("%Y-%m-%d").to_string();
    logs_dir().join(format!("rt-one-errors-{day}.log"))
}

/// Liste des fichiers de log d'erreurs quotidiens (du plus récent au plus ancien).
pub fn error_log_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(logs_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("rt-one-errors-") && n.ends_with(".log"))
        })
        .collect();
    files.sort();
    files.reverse();
    files
}

fn parse_error_line(date: &str, line: &str) -> Option<ErrorEntry> {
    let rest = line.strip_prefix('[')?;
    let (time, rest) = rest.split_once("] [")?;
    let (category, message) = rest.split_once("] ")?;
    Some(ErrorEntry {
        date: date.to_string(),
        time: time.to_string(),
        category: category.to_string(),
        message: message.to_string(),
    })
}

fn ensure_today_loaded() {
    if LOADED_TODAY.swap(true, Ordering::Relaxed) {
        return;
    }
    let path = today_error_log_path();
    let date = crate::ntp::now().format("%Y-%m-%d").to_string();
    if let Ok(content) = fs::read_to_string(path) {
        let mut loaded: Vec<ErrorEntry> = content.lines().filter_map(|l| parse_error_line(&date, l)).collect();
        if loaded.len() > MAX_MEMORY_ERRORS {
            loaded.drain(..loaded.len() - MAX_MEMORY_ERRORS);
        }
        if let Ok(mut buf) = errors_buf().lock() {
            // Le fichier contient déjà les erreurs notées depuis le lancement : les ajouter les montrerait deux fois.
            // S'il n'a pas pu être écrit, celles en mémoire restent.
            if loaded.len() >= buf.len() {
                *buf = loaded;
            }
        }
    }
}

/// Entrées d'erreurs actuellement affichées dans Configuration > Log.
pub fn displayed_errors() -> Vec<ErrorEntry> {
    ensure_today_loaded();
    errors_buf().lock().map(|b| b.clone()).unwrap_or_default()
}

/// Jours pendant lesquels les journaux techniques sont gardés.
pub const KEEP_DAYS: i64 = 90;

/// Date d'un journal technique : seuls les noms écrits par RT One (`rt-one-AAAA-MM-JJ.log`) en ont une.
fn log_date(name: &str) -> Option<chrono::NaiveDate> {
    let rest = name.strip_prefix("rt-one-")?;
    let day = rest.strip_prefix("errors-").unwrap_or(rest).strip_suffix(".log")?;
    let d = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    (d.format("%Y-%m-%d").to_string() == day).then_some(d)
}

/// Supprime de `dir` les journaux techniques de plus de `KEEP_DAYS` jours. Les relevés d'antenne, dans leurs
/// dossiers, et tout autre fichier restent. Rend le nombre de journaux supprimés.
fn purge(dir: &Path, today: chrono::NaiveDate) -> usize {
    let old = |e: &fs::DirEntry| {
        e.file_type().is_ok_and(|t| t.is_file()) && e.file_name().to_str().and_then(log_date).is_some_and(|d| (today - d).num_days() > KEEP_DAYS)
    };
    fs::read_dir(dir).into_iter().flatten().flatten().filter(old).filter(|e| fs::remove_file(e.path()).is_ok()).count()
}

/// Une fois par jour, en arrière-plan.
pub fn purge_tick() {
    static DONE: Mutex<Option<chrono::NaiveDate>> = Mutex::new(None);
    let today = crate::ntp::now().date_naive();
    let Ok(mut done) = DONE.lock() else { return };
    if done.replace(today) == Some(today) {
        return;
    }
    std::thread::spawn(move || {
        let n = purge(&logs_dir(), today);
        if n > 0 {
            log("INFO", &format!("{n} journal(aux) technique(s) de plus de {KEEP_DAYS} jours supprimé(s)"));
        }
    });
}

/// Vide uniquement la fenêtre affichée dans le logiciel (ne supprime aucun fichier sur le disque).
pub fn clear_displayed_errors() {
    LOADED_TODAY.store(true, Ordering::Relaxed);
    if let Ok(mut buf) = errors_buf().lock() {
        buf.clear();
    }
}

/// Lit un fichier de log d'erreurs quotidien depuis le disque.
pub fn read_error_log_file(path: &Path) -> Vec<ErrorEntry> {
    let date = path
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("rt-one-errors-"))
        .unwrap_or("")
        .to_string();
    let Ok(content) = fs::read_to_string(path) else {
        return vec![];
    };
    content.lines().filter_map(|l| parse_error_line(&date, l)).collect()
}

/// Ajoute une ligne au journal `name`, rouvert seulement quand il change de jour ou qu'il a été supprimé.
fn append(slot: &mut Option<(PathBuf, fs::File)>, name: String, line: &str) {
    let path = crate::model::data_dir().join("logs").join(name);
    for _ in 0..2 {
        if slot.as_ref().is_none_or(|(p, _)| *p != path) {
            *slot = OpenOptions::new().create(true).append(true).open(logs_dir().join(path.file_name().unwrap_or_default())).ok().map(|f| (path.clone(), f));
        }
        let Some((_, f)) = slot else { return };
        if writeln!(f, "{line}").is_ok() {
            return;
        }
        *slot = None;
    }
}

pub fn log(category: &str, msg: &str) {
    let is_err = is_error_category(category);
    if (!is_enabled() && !is_err) || (category == "AUDIO_DIAG" && !diag()) {
        return;
    }
    let now = crate::ntp::now();
    let date = now.format("%Y-%m-%d").to_string();
    let ts = now.format("%H:%M:%S%.3f").to_string();
    if let Ok(mut open) = FILES.lock() {
        let line = format!("[{ts}] [{category}] {msg}");
        if is_enabled() {
            append(&mut open[0], format!("rt-one-{date}.log"), &line);
        }
        if is_err {
            append(&mut open[1], format!("rt-one-errors-{date}.log"), &line);
        }
    }
    if is_err {
        if let Ok(mut buf) = errors_buf().lock() {
            buf.push(ErrorEntry {
                date,
                time: ts,
                category: category.to_string(),
                message: msg.to_string(),
            });
            if buf.len() > MAX_MEMORY_ERRORS {
                let excess = buf.len() - MAX_MEMORY_ERRORS;
                buf.drain(..excess);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn purge_des_seuls_journaux_techniques() {
        let d = std::env::temp_dir().join(format!("rtone_purge_{}", std::process::id()));
        std::fs::create_dir_all(d.join("publicites")).unwrap();
        let gone = ["rt-one-2026-09-27.log", "rt-one-errors-2020-01-01.log"];
        let stay = ["rt-one-2026-09-28.log", "rt-one-errors-2026-12-27.log", "rt-one-2020-1-1.log", "rt-one-notes.log", "autre-2020-01-01.log", "publicites/publicites-2020-01-01.csv", "publicites/rt-one-2020-01-01.log"];
        gone.iter().chain(&stay).for_each(|n| std::fs::write(d.join(n), "x").unwrap());
        assert_eq!(super::purge(&d, chrono::NaiveDate::from_ymd_opt(2026, 12, 27).unwrap()), 2);
        assert!(gone.iter().all(|n| !d.join(n).exists()));
        stay.iter().for_each(|n| assert!(d.join(n).exists(), "{n}"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn mots_de_passe_caches() {
        let t = super::hide_passwords("erreur icecast://source:s3cr3t@radio.be:8000/live et http://a.be/x?y=1 puis ftp://moi:p%40ss@h/");
        assert!(!t.contains("s3cr3t") && !t.contains("p%40ss"), "{t}");
        assert!(t.contains("radio.be:8000/live") && t.contains("http://a.be/x?y=1"), "{t}");
        let t = super::hide_passwords("flux https://a.be/live?x=1&Token=abc%20d&y=2 et https://b.be/s?api_key=zz fin");
        assert_eq!(t, "flux https://a.be/live?x=1&Token=***&y=2 et https://b.be/s?api_key=*** fin");
    }
}
