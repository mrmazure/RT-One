//! Sauvegarde automatique des données : une archive datée de `data` et de `station.json`,
//! chaque jour à minuit, dans `data-backup`. Sans rapport avec la pige, qui enregistre l'antenne.

use chrono::{NaiveDateTime, TimeDelta};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// Nom des archives ; seuls les fichiers qui le suivent exactement sont comptés et supprimés.
const NAME_FMT: &str = "data_%Y-%m-%d_%H-%M-%S.zip";
/// Attente après le lancement ou après un échec.
const START_DELAY: Duration = Duration::from_secs(60);
const RETRY_DELAY: Duration = Duration::from_secs(600);

/// Réponses de l'IA gardées.
pub const AI: &str = "ia.json";

/// Passages de publicité trop anciens pour la base.
pub const OLD_ADS: &str = "releve_pubs_anciennes.jsonl";

pub fn dir() -> PathBuf {
    crate::model::data_dir().join("data-backup")
}

/// Archives présentes, de la plus ancienne à la plus récente.
fn archives(dir: &Path) -> Vec<(NaiveDateTime, PathBuf)> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let at = NaiveDateTime::parse_from_str(&name, NAME_FMT).ok()?;
            (at.format(NAME_FMT).to_string() == name).then(|| (at, e.path()))
        })
        .collect();
    v.sort();
    v
}

/// Crée l'archive de `root`, puis supprime celles de plus de `keep_days` jours.
pub fn run(root: &Path, now: NaiveDateTime, keep_days: u32) -> Result<PathBuf, String> {
    let out = root.join("data-backup");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let dest = out.join(now.format(NAME_FMT).to_string());
    pack(root, &dest, &out.join("en-cours.tmp"), None)?;

    // Seulement après une archive réussie : il en reste donc toujours au moins une.
    let limit = now - TimeDelta::days(keep_days.max(1) as i64);
    for (at, p) in archives(&out) {
        if at < limit && p != dest {
            if let Err(e) = std::fs::remove_file(&p) {
                crate::logger::log("ERROR", &format!("Ancienne sauvegarde non supprimée ({}) : {e}", p.display()));
            }
        }
    }
    Ok(dest)
}

/// Écrit dans `dest` l'archive des données de `root`. `secrets` : mots de passe, lisibles sur un autre PC.
fn pack(root: &Path, dest: &Path, tmp: &Path, secrets: Option<Vec<u8>>) -> Result<(), String> {
    // Tout est lu d'abord : les fichiers restent libres pendant la compression.
    let mut files = vec![];
    for e in std::fs::read_dir(root.join("data")).map_err(|e| tf!("dossier data : {e}"))? {
        let p = e.map_err(|e| e.to_string())?.path();
        if p.is_file() && !p.extension().is_some_and(|x| x == "tmp") {
            files.push((format!("data/{}", p.file_name().unwrap_or_default().to_string_lossy()), p));
        }
    }
    // Fichiers autonomes par playlist / modèle / archive.
    if let Ok(rd) = std::fs::read_dir(root.join("data").join("playlists")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && p.extension().is_some_and(|x| x == "json") {
                files.push((format!("data/playlists/{}", p.file_name().unwrap_or_default().to_string_lossy()), p));
            }
        }
    }
    // Relevés d'auditeurs, un petit fichier par jour.
    if let Ok(rd) = std::fs::read_dir(root.join("audience")) {
        for p in rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "txt")) {
            files.push((format!("audience/{}", p.file_name().unwrap_or_default().to_string_lossy()), p));
        }
    }
    // Réglages internes des plugins VST, et réponses de l'IA gardées : rangés hors de la base.
    if let Ok(rd) = std::fs::read_dir(root.join("VST")) {
        for p in rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "vststate")) {
            files.push((format!("VST/{}", p.file_name().unwrap_or_default().to_string_lossy()), p));
        }
    }
    if root.join(AI).is_file() {
        files.push((AI.into(), root.join(AI)));
    }
    // Passages de publicité de plus de 400 jours, sortis de la base (`airlog::shelve_old`).
    if root.join(OLD_ADS).is_file() {
        files.push((OLD_ADS.into(), root.join(OLD_ADS)));
    }
    // Lu en priorité au démarrage, et seul à contenir les enregistrements programmés.
    files.push(("station.json".into(), root.join("station.json")));
    // Journaux d'erreurs quotidiens (sauvegardés avec le backup quotidien).
    if let Ok(rd) = std::fs::read_dir(root.join("logs")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("rt-one-errors-") && n.ends_with(".log"))
            {
                let name = format!("logs/{}", p.file_name().unwrap_or_default().to_string_lossy());
                files.push((name, p));
            }
        }
    }
    let mut content = vec![];
    // Les journaux, qui peuvent être gros, sont copiés dans l'archive sans passer en entier par la mémoire.
    let (logs, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| f.0.starts_with("logs/") || f.0 == OLD_ADS);
    for (name, p) in files {
        match std::fs::read(&p) {
            Ok(b) => content.push((b, name)),
            // Playlist supprimée pendant la lecture.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && name.starts_with("data/playlists/") => {}
            Err(e) => return Err(format!("{name} : {e}")),
        }
    }

    content.extend(secrets.map(|b| (b, crate::restore::SECRETS.to_string())));
    let write = || -> Result<(), Box<dyn std::error::Error>> {
        let mut z = zip::ZipWriter::new(std::fs::File::create(tmp)?);
        let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (bytes, name) in &content {
            z.start_file(name.as_str(), opt)?;
            z.write_all(bytes)?;
        }
        for (name, p) in &logs {
            // Supprimé entre-temps par la purge des anciens journaux.
            let Ok(mut f) = std::fs::File::open(p) else { continue };
            z.start_file(name.as_str(), opt)?;
            std::io::copy(&mut f, &mut z)?;
        }
        z.finish()?.sync_all()?;
        std::fs::rename(tmp, dest)?;
        Ok(())
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(tmp);
        return Err(e.to_string());
    }
    Ok(())
}

pub struct Backup {
    pub last: Option<NaiveDateTime>,
    pub count: usize,
    pub error: String,
    running: Option<Receiver<Result<PathBuf, String>>>,
    not_before: Instant,
}

impl Backup {
    pub fn new() -> Self {
        let mut b = Backup { last: None, count: 0, error: String::new(), running: None, not_before: Instant::now() + START_DELAY };
        b.refresh();
        b
    }

    fn refresh(&mut self) {
        let v = archives(&dir());
        self.count = v.len();
        // Une archive datée du futur (horloge corrigée depuis) ne compte pas : elle ferait recommencer sans fin.
        let now = crate::ntp::now().naive_local();
        self.last = v.iter().rev().map(|a| a.0).find(|at| *at <= now);
    }

    pub fn running(&self) -> bool {
        self.running.is_some()
    }

    /// Vrai quand une nouvelle archive doit partir : à minuit, ou au lancement si RT One était fermé à minuit.
    pub fn due(&self) -> bool {
        self.running.is_none() && Instant::now() >= self.not_before && is_due(self.last, crate::ntp::now().naive_local())
    }

    /// `ready` : attend, dans la tâche de fond, que les données soient écrites.
    pub fn start(&mut self, keep_days: u32, ready: impl FnOnce() + Send + 'static) {
        if self.running() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            crate::priority::low();
            ready();
            let _ = tx.send(run(&crate::model::data_dir(), crate::ntp::now().naive_local(), keep_days));
        });
        self.running = Some(rx);
    }

    /// Sauvegarde vers un fichier choisi, pour un autre PC par exemple. `seal` prépare les mots de passe.
    pub fn export(&mut self, dest: PathBuf, seal: impl FnOnce() -> Option<Vec<u8>> + Send + 'static, ready: impl FnOnce() + Send + 'static) {
        if self.running() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            crate::priority::low();
            ready();
            let tmp = dest.with_extension("tmp");
            let _ = tx.send(pack(&crate::model::data_dir(), &dest, &tmp, seal()).map(|_| dest));
        });
        self.running = Some(rx);
    }

    /// Relève la fin de l'archive en cours.
    pub fn poll(&mut self) -> Option<Result<PathBuf, String>> {
        let res = match self.running.as_ref().map(|r| r.try_recv()) {
            None | Some(Err(TryRecvError::Empty)) => return None,
            Some(Ok(r)) => r,
            Some(Err(TryRecvError::Disconnected)) => Err(t!("arrêt inattendu").into()),
        };
        self.running = None;
        self.refresh();
        match &res {
            Ok(p) => {
                self.error.clear();
                crate::logger::log("INFO", &format!("Sauvegarde des données terminée ({} archives) : {}", self.count, p.display()));
            }
            Err(e) => {
                crate::logger::log("ERROR", &format!("Sauvegarde des données impossible : {e}"));
                self.error = e.clone();
                self.not_before = Instant::now() + RETRY_DELAY;
            }
        }
        Some(res)
    }
}

/// La dernière archive date d'avant minuit. Une date dans le futur (horloge corrigée) compte comme dépassée.
fn is_due(last: Option<NaiveDateTime>, now: NaiveDateTime) -> bool {
    last.is_none_or(|l| l > now || l.date() < now.date())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[test]
    fn chaque_jour_a_minuit() {
        let last = Some(at("2026-12-24 00:00:03"));
        assert!(is_due(None, at("2026-12-24 18:00:00")));
        assert!(!is_due(last, at("2026-12-24 23:59:59")));
        assert!(is_due(last, at("2026-12-25 00:00:00")));
        // Faite à la main le soir : celle de minuit part quand même.
        assert!(is_due(Some(at("2026-12-24 23:50:00")), at("2026-12-25 00:00:00")));
        // RT One fermé plusieurs jours : au lancement.
        assert!(is_due(last, at("2026-12-28 09:12:00")));
        assert!(is_due(Some(at("2027-01-01 00:00:00")), at("2026-12-24 18:00:00")));
        // Une configuration d'avant, avec sa fréquence, se relit.
        let st: crate::model::Settings = serde_json::from_str(r#"{"backup_every_h":6}"#).unwrap();
        assert_eq!(st.backup_keep_days, 30);
    }

    #[test]
    fn archive_et_conservation() {
        let root = std::env::temp_dir().join(format!("rtone_backup_{}", std::process::id()));
        let out = root.join("data-backup");
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(root.join("data/songs.csv"), "été;1").unwrap();
        std::fs::write(root.join("data/songs.tmp"), "x").unwrap();
        for n in ["data_2026-11-24_17-59-59.zip", "data_2026-11-24_18-00-00.zip", "data_2020-01-01.zip", "perso.zip", "Pige_2020-01-01_10h00.ogg"] {
            std::fs::write(out.join(n), "x").unwrap();
        }
        let now = at("2026-12-24 18:00:00");
        // Échec (station.json absent) : aucune archive créée, aucune supprimée.
        assert!(run(&root, now, 30).is_err());
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 5);

        std::fs::write(root.join("station.json"), "{}").unwrap();
        std::fs::create_dir_all(root.join("VST")).unwrap();
        for n in ["VST/a_1.vststate", "VST/a_1.tmp", AI] {
            std::fs::write(root.join(n), "x").unwrap();
        }
        run(&root, now, 30).unwrap();
        // Seule l'archive de plus de 30 jours part ; les autres fichiers ne sont jamais touchés.
        assert!(!out.join("data_2026-11-24_17-59-59.zip").exists());
        for n in ["data_2026-11-24_18-00-00.zip", "data_2020-01-01.zip", "perso.zip", "Pige_2020-01-01_10h00.ogg"] {
            assert!(out.join(n).exists(), "{n}");
        }
        let mut z = zip::ZipArchive::new(std::fs::File::open(out.join("data_2026-12-24_18-00-00.zip")).unwrap()).unwrap();
        let mut names: Vec<String> = z.file_names().map(String::from).collect();
        names.sort();
        assert_eq!(names, ["VST/a_1.vststate", "data/songs.csv", AI, "station.json"]);
        let mut t = String::new();
        z.by_name("data/songs.csv").unwrap().read_to_string(&mut t).unwrap();
        assert_eq!(t, "été;1");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Archive une copie d'une vraie station : RTONE_COPIE = dossier contenant « data ».
    #[test]
    #[ignore]
    fn vraie_station() {
        let root = PathBuf::from(std::env::var("RTONE_COPIE").unwrap());
        let t = Instant::now();
        run(&root, crate::ntp::now().naive_local(), 30).unwrap();
        let (_, p) = archives(&root.join("data-backup")).pop().unwrap();
        println!("{} : {} octets en {:?}", p.display(), p.metadata().unwrap().len(), t.elapsed());
    }
}
