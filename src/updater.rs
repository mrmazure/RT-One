//! Vérification des mises à jour via le script PHP sur radiotools.be.

use chrono::Local;
use serde_json::Value;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

pub const BASE_URL: &str = "https://www.radiotools.be/rtone/down/";
pub const UPDATE_URL: &str = "https://www.radiotools.be/rtone/down/version.php";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Version publiée pour ce système, d'après `version.php`.
#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub version: String,
    pub file: String,
    pub url: String,
    pub size: Option<u64>,
    pub date: Option<String>,
    /// Empreinte SHA-256 du fichier, publiée par le site.
    pub sha256: Option<String>,
}

impl UpdateInfo {
    /// Empreinte du fichier, à comparer une fois téléchargé (`certutil -hashfile fichier SHA256`, `shasum -a 256`).
    pub fn print(&self, ui: &mut eframe::egui::Ui) {
        if let Some(h) = &self.sha256 {
            let text = eframe::egui::RichText::new(tf!("Empreinte SHA-256 : {h}")).size(10.0).color(crate::theme::MUTED());
            ui.add(eframe::egui::Label::new(text).selectable(true).wrap());
        }
    }
}

/// État courant de la vérification.
#[derive(Clone, Debug, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        checked_at: String,
    },
    Available {
        info: UpdateInfo,
        checked_at: String,
    },
    Error(String),
}

pub struct Updater {
    pub state: UpdateState,
    rx: Option<Receiver<Result<UpdateInfo, String>>>,
    /// Indique si la recherche en cours a été lancée manuellement depuis « À propos ».
    manual: bool,
}

impl Default for Updater {
    fn default() -> Self {
        Self {
            state: UpdateState::Idle,
            rx: None,
            manual: false,
        }
    }
}

impl Updater {
    pub fn running(&self) -> bool {
        self.rx.is_some()
    }

    pub fn last_was_manual(&self) -> bool {
        self.manual
    }

    /// Lance une vérification en arrière-plan sans bloquer l'interface.
    pub fn check(&mut self, manual: bool) {
        if self.rx.is_some() {
            return;
        }
        self.manual = manual;
        self.state = UpdateState::Checking;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || {
            let res = fetch_latest();
            let _ = tx.send(res);
        });
    }

    /// Relève le résultat si la requête est terminée.
    /// Renvoie `Some(info)` lorsqu'une version plus récente est détectée.
    pub fn poll(&mut self) -> Option<UpdateInfo> {
        let rx = self.rx.as_ref()?;
        match rx.try_recv() {
            Ok(res) => {
                self.rx = None;
                let now = Local::now().format("%H:%M:%S").to_string();
                match res {
                    Ok(info) => {
                        if is_newer(&info.version, CURRENT_VERSION) {
                            self.state = UpdateState::Available {
                                info: info.clone(),
                                checked_at: now,
                            };
                            Some(info)
                        } else {
                            self.state = UpdateState::UpToDate { checked_at: now };
                            None
                        }
                    }
                    Err(e) => {
                        self.state = UpdateState::Error(e);
                        None
                    }
                }
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.state = UpdateState::Error(t!("La vérification a été interrompue.").into());
                None
            }
        }
    }
}

fn fetch_latest() -> Result<UpdateInfo, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(10))
        .build();
    let os_tag = if cfg!(target_os = "windows") {
        "win"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else {
        "linux"
    };
    let req_url = format!(
        "{UPDATE_URL}?current={}&os={os_tag}",
        display_version(CURRENT_VERSION)
    );
    let resp = agent
        .get(&req_url)
        .set("User-Agent", &format!("RT-One/{}", display_version(CURRENT_VERSION)))
        .set("Accept", "application/json")
        .call()
        .map_err(|e| match e {
        ureq::Error::Status(404, _) => t!("Aucune version disponible sur le serveur (404).").to_string(),
        ureq::Error::Status(c @ (401 | 403), _) => tf!("Accès refusé par le serveur ({c})."),
        ureq::Error::Status(c, _) => tf!("Erreur du serveur ({c})."),
        ureq::Error::Transport(t) => tf!("Connexion impossible : {t}"),
    })?;
    let body = resp
        .into_string()
        .map_err(|e| tf!("Réponse illisible : {e}"))?;
    let v: Value = serde_json::from_str(&body).map_err(|_| t!("Réponse invalide du serveur.").to_string())?;
    let info = pick(&v, os_tag).ok_or_else(|| t!("Aucune version disponible sur le serveur (404).").to_string())?;
    // Un numéro de version n'a que des chiffres et des points : il sert à composer une adresse.
    if !info.version.trim().trim_start_matches(['v', 'V']).chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err(t!("Réponse invalide du serveur.").to_string());
    }
    Ok(info)
}

/// Version de RT One pour ce système. Les champs communs (« version », « url »…) peuvent désigner le
/// fichier d'un autre système : ils ne servent que si leur fichier est bien le nôtre.
fn pick(v: &Value, os: &str) -> Option<UpdateInfo> {
    let read = |prefix: &str| {
        let text = |k: &str| v[format!("{prefix}{k}")].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        let file = text("file")?;
        if !file.starts_with(&format!("rtone_{os}_")) {
            return None;
        }
        let version = text("version")?;
        let url = text("url").filter(|u| safe_url(u)).unwrap_or_else(|| format!("{BASE_URL}{file}"));
        Some(UpdateInfo { version, file, url, size: v[format!("{prefix}size")].as_u64(), date: text("date"), sha256: text("sha256").filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())) })
    };
    read(&format!("{os}_")).or_else(|| read(""))
}

/// Seul le site officiel, en HTTPS, et sans caractère inattendu.
fn safe_url(url: &str) -> bool {
    url.strip_prefix("https://www.radiotools.be/").is_some_and(|p| p.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c)) && !p.contains(".."))
}

/// Affiche « 1.0 » au lieu de « 1.0.0 » si le troisième nombre est 0.
pub fn display_version(v: &str) -> String {
    let clean = v.trim().trim_start_matches(['v', 'V']);
    let parts: Vec<&str> = clean.split('.').collect();
    if parts.len() == 3 && parts[2] == "0" {
        format!("{}.{}", parts[0], parts[1])
    } else {
        clean.to_string()
    }
}

/// Découpe une version numérique (« 1.2 », « v1.10.0 ») en segments entiers.
fn parse_version(v: &str) -> Vec<u32> {
    v.trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|p| {
            let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u32>().unwrap_or(0)
        })
        .collect()
}

/// Vrai si `remote` est strictement plus récent que `local`.
pub fn is_newer(remote: &str, local: &str) -> bool {
    let r = parse_version(remote);
    let l = parse_version(local);
    let len = r.len().max(l.len());
    for i in 0..len {
        let rv = r.get(i).copied().unwrap_or(0);
        let lv = l.get(i).copied().unwrap_or(0);
        if rv != lv {
            return rv > lv;
        }
    }
    false
}

/// Formate une taille en octets de façon lisible (ex. « 14,2 Mo »).
pub fn format_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    if bytes as f64 >= MB {
        let t = tf!("{:.1} Mo", bytes as f64 / MB);
        // La virgule décimale est française.
        if t.ends_with("Mo") { t.replace('.', ",") } else { t }
    } else if bytes as f64 >= KB {
        tf!("{:.0} Ko", bytes as f64 / KB)
    } else {
        tf!("{bytes} o")
    }
}

/// Ouvre l'URL de téléchargement dans le navigateur par défaut.
pub fn open_download(url: &str) {
    if !safe_url(url) {
        crate::logger::log("ERROR", "Adresse de mise à jour refusée : elle n'est pas sur radiotools.be");
        return;
    }
    #[cfg(target_os = "windows")]
    {
        let _ = crate::engine::shell_open(url);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Réponse de `version.php` (abrégée) : les champs communs désignent la version Windows.
    #[test]
    fn chaque_systeme_recoit_son_fichier() {
        let v: Value = serde_json::from_str(r#"{"version":"1.2","file":"rtone_win_1.2.exe","url":"https://www.radiotools.be/rtone/down/rtone_win_1.2.exe","size":3,"win_version":"1.2","win_file":"rtone_win_1.2.exe","win_url":"https://www.radiotools.be/rtone/down/rtone_win_1.2.exe","win_size":3,"linux_version":"1.1","linux_file":"rtone_linux_1.1.deb","linux_url":"https://www.radiotools.be/rtone/down/rtone_linux_1.1.deb","linux_size":2,"linux_date":"2026-12-27"}"#).unwrap();
        let l = pick(&v, "linux").unwrap();
        assert_eq!((l.version.as_str(), l.file.as_str(), l.size), ("1.1", "rtone_linux_1.1.deb", Some(2)));
        assert_eq!(l.url, format!("{BASE_URL}rtone_linux_1.1.deb"));
        assert_eq!(pick(&v, "win").unwrap().url, format!("{BASE_URL}rtone_win_1.2.exe"));
        assert!(pick(&v, "mac").is_none(), "pas de fichier Mac : surtout pas celui de Windows");
        // Champs communs seuls : acceptés pour le bon système, et l'adresse douteuse est remplacée.
        let v: Value = serde_json::from_str(r#"{"version":"1.3","file":"rtone_linux_1.3.deb","url":"https://pirate.com/a.deb"}"#).unwrap();
        assert_eq!(pick(&v, "linux").unwrap().url, format!("{BASE_URL}rtone_linux_1.3.deb"));
        assert!(pick(&v, "win").is_none());
    }

    #[test]
    #[ignore = "demande Internet"]
    fn serveur_reel() {
        println!("{:?}", fetch_latest());
    }

    #[test]
    fn seul_le_site_officiel_est_ouvert() {
        assert!(safe_url("https://www.radiotools.be/rtone/down/rtone_win_1.1.exe"));
        for bad in ["", "http://www.radiotools.be/a.exe", "https://www.radiotools.be.pirate.com/a.exe", "https://www.radiotools.be/a.exe&calc", "https://www.radiotools.be/%PATH%", "https://www.radiotools.be/a\" & calc", "file:///c:/windows/system32/calc.exe"] {
            assert!(!safe_url(bad), "{bad}");
        }
    }

    #[test]
    fn compare_versions() {
        assert!(!is_newer("1.0", "1.0.0"));
        assert!(!is_newer("1.0.0", "1.0"));
        assert!(is_newer("1.1", "1.0.0"));
        assert!(is_newer("1.10", "1.2"));
        assert!(is_newer("2.0", "1.9.9"));
        assert!(!is_newer("1.0", "1.1"));
        assert!(is_newer("v1.2.1", "1.2"));
    }

    #[test]
    fn format_display_version() {
        assert_eq!(display_version("1.0.0"), "1.0");
        assert_eq!(display_version("1.2.0"), "1.2");
        assert_eq!(display_version("1.2.3"), "1.2.3");
        assert_eq!(display_version("v2.0"), "2.0");
    }
}
