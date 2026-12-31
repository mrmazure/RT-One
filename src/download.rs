//! Téléchargements programmés : un fichier pris à une adresse web, aux jours et à l'heure choisis.
//! Un échec (fichier pas encore publié, coupure) est réessayé autant de fois que voulu, et noté au journal des erreurs.

use crate::guard::Whole;
use crate::app::App;
use crate::editors::{action, right, split_view};
use crate::model::{data_dir, fmt_hms, RecConflict};
use crate::streaming::{sanitize_filename, scheduled_rec_stem, unique};
use crate::theme::*;
use crate::widgets::{self, col_widths, compact_menu, grid_row, header_row, menu_row, Cell, Icon};
use crate::windows::{date_edit, days_edit, days_label, time_edit};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
use egui::{vec2, Color32, RichText, Ui};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Une journée entière en WAV tient largement dedans.
const MAX_FILE: u64 = 4_000_000_000;
const SLOT_FMT: &str = "%Y-%m-%d %H:%M:%S";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ScheduledDownload {
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    /// Adresse du fichier ; {AAAA}, {AA}, {MM}, {JJ} et {HH} y prennent la date du jour.
    pub url: String,
    /// Heure de départ (secondes depuis minuit).
    pub time: u32,
    /// Jours de la semaine (0 = Lun .. 6 = Dim).
    pub days: Vec<bool>,
    /// Période (AAAA-MM-JJ), vide = sans limite.
    pub date_from: String,
    pub date_to: String,
    /// Dossier de destination (vide = dossier Téléchargements du logiciel).
    pub folder: String,
    /// Nom du fichier enregistré (vide = nom d'origine).
    pub file_name: String,
    pub conflict: RecConflict,
    /// Nouvelles tentatives après un premier échec, et minutes entre deux.
    pub retries: u32,
    pub retry_min: u32,
    /// Dernière échéance traitée, pour ne pas la refaire après un redémarrage.
    pub last_slot: String,
    /// Dernier résultat : réussite et texte.
    pub last_result: Option<(bool, String)>,
}

impl Default for ScheduledDownload {
    fn default() -> Self {
        ScheduledDownload {
            id: 0,
            name: t!("Nouveau téléchargement").into(),
            enabled: true,
            url: String::new(),
            time: 14 * 3600,
            days: vec![true; 7],
            date_from: String::new(),
            date_to: String::new(),
            folder: String::new(),
            file_name: String::new(),
            conflict: RecConflict::NumberSuffix,
            retries: 5,
            retry_min: 5,
            last_slot: String::new(),
            last_result: None,
        }
    }
}

impl ScheduledDownload {
    fn runs_on(&self, d: NaiveDate) -> bool {
        use chrono::Datelike;
        self.days.get(d.weekday().num_days_from_monday() as usize).copied().unwrap_or(false)
            && crate::engine::date_in(&d.format("%Y-%m-%d").to_string(), self.date_from.trim(), self.date_to.trim())
    }

    /// Échéance atteinte entre `prev` (exclu) et `now`, si elle n'a pas déjà été traitée.
    fn due(&self, prev: NaiveDateTime, now: NaiveDateTime) -> Option<NaiveDateTime> {
        if !self.enabled || self.url.trim().is_empty() {
            return None;
        }
        // La veille compte aussi : l'ordinateur a pu dormir en passant minuit.
        [Some(now.date()), now.date().pred_opt()]
            .into_iter()
            .flatten()
            .filter(|d| self.runs_on(*d))
            .filter_map(|d| d.and_hms_opt(self.time / 3600, self.time / 60 % 60, self.time % 60))
            .find(|t| *t > prev && *t <= now && self.last_slot < t.format(SLOT_FMT).to_string())
    }
}

fn default_folder() -> PathBuf {
    data_dir().join("Téléchargements")
}

fn dated(s: &str, at: NaiveDateTime) -> String {
    let mut s = s.trim().to_string();
    for (tag, f) in [("{AAAA}", "%Y"), ("{AA}", "%y"), ("{JJ}", "%d"), ("{YYYY}", "%Y"), ("{YY}", "%y"), ("{DD}", "%d"), ("{MM}", "%m"), ("{HH}", "%H")] {
        s = s.replace(tag, &at.format(f).to_string());
    }
    s
}

#[derive(Default)]
struct Progress {
    status: String,
    /// Entre deux tentatives : rien n'est en cours de réception.
    waiting: bool,
    done: Option<(bool, String)>,
}

pub struct DownloadRun {
    id: u64,
    /// Échéance à l'origine du téléchargement ; `None` s'il a été lancé à la main.
    slot: Option<NaiveDateTime>,
    st: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
}

impl Drop for DownloadRun {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// `insist` : réessayer après un échec, comme demandé dans la fiche.
fn start(d: &ScheduledDownload, slot: Option<NaiveDateTime>, insist: bool) -> DownloadRun {
    let tries = if insist { d.retries.saturating_add(1) } else { 1 };
    attempts(d, slot, tries, Duration::from_secs(d.retry_min.max(1) as u64 * 60))
}

fn attempts(d: &ScheduledDownload, slot: Option<NaiveDateTime>, tries: u32, pause: Duration) -> DownloadRun {
    let st = Arc::new(Mutex::new(Progress { status: t!("Connexion...").into(), ..Default::default() }));
    let cancel = Arc::new(AtomicBool::new(false));
    let run = DownloadRun { id: d.id, slot, st: st.clone(), cancel: cancel.clone() };
    let d = d.clone();
    std::thread::spawn(move || {
        let at = slot.unwrap_or_else(|| crate::ntp::now().naive_local());
        for n in 1..=tries {
            let r = fetch(&d, at, &cancel, |s| st.whole().status = s);
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            match r {
                Ok(p) => {
                    crate::logger::log("DOWNLOAD", &format!("{} : {}", d.name, p.display()));
                    let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                    st.whole().done = Some((true, name));
                    return;
                }
                Err(e) => {
                    let next = if n < tries { format!("nouvel essai dans {} min", pause.as_secs() / 60) } else { "abandonné".into() };
                    crate::logger::log("ERROR", &format!("Téléchargement « {} », essai {n}/{tries} : {e} ({next})", d.name));
                    if n == tries {
                        st.whole().done = Some((false, e));
                        return;
                    }
                    let again = crate::ntp::now() + pause;
                    let mut p = st.whole();
                    p.waiting = true;
                    p.status = tf!("Échec : {e}. Nouvel essai à {} ({}/{})", again.format("%H:%M"), n + 1, tries);
                }
            }
            let t = Instant::now();
            while t.elapsed() < pause {
                std::thread::sleep(Duration::from_millis(500));
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
            }
            st.whole().waiting = false;
        }
    });
    run
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Nom annoncé par le serveur, sinon celui de l'adresse finale.
fn source_name(disposition: Option<&str>, url: &str) -> String {
    let part = |key: &str| {
        disposition?.split(';').map(str::trim).find_map(|p| {
            let (k, v) = p.split_once('=')?;
            k.trim().eq_ignore_ascii_case(key).then(|| v.trim().trim_matches('"').to_string())
        })
    };
    let given = part("filename*").map(|v| percent_decode(v.rsplit("''").next().unwrap_or(""))).or_else(|| part("filename"));
    given.filter(|n| !n.is_empty()).unwrap_or_else(|| {
        let path = url.split(['?', '#']).next().unwrap_or("");
        let path = path.split_once("://").map_or(path, |(_, r)| r);
        path.split_once('/').map(|(_, p)| percent_decode(p.rsplit('/').next().unwrap_or(""))).unwrap_or_default()
    })
}

fn split_ext(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && (1..=5).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric()) => (s, e),
        _ => (name, ""),
    }
}

/// Emplacement final, d'après le nom voulu, celui d'origine et le type annoncé.
fn target(d: &ScheduledDownload, at: DateTime<Local>, source: &str, mime: &str) -> PathBuf {
    let (src, src_ext) = split_ext(source);
    let wanted = dated(&d.file_name, at.naive_local());
    let (mut stem, mut ext) = split_ext(&wanted);
    if stem.is_empty() {
        stem = if src.is_empty() { &d.name } else { src };
    }
    if ext.is_empty() {
        ext = src_ext;
    }
    if ext.is_empty() {
        ext = match mime {
            "audio/mpeg" | "audio/mp3" => "mp3",
            "audio/wav" | "audio/x-wav" => "wav",
            "audio/mp4" | "audio/x-m4a" => "m4a",
            "audio/aac" => "aac",
            "audio/ogg" => "ogg",
            "audio/flac" | "audio/x-flac" => "flac",
            _ => "bin",
        };
    }
    let folder = if d.folder.trim().is_empty() { default_folder() } else { PathBuf::from(d.folder.trim()) };
    folder.join(format!("{}.{ext}", scheduled_rec_stem(stem, d.conflict, at)))
}

fn fetch(d: &ScheduledDownload, at: NaiveDateTime, cancel: &AtomicBool, say: impl Fn(String)) -> Result<PathBuf, String> {
    let url = dated(&d.url, at);
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(t!("l'adresse doit commencer par http:// ou https://").into());
    }
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(20)).timeout_read(Duration::from_secs(60)).user_agent("RTOne").build();
    let resp = agent.get(&url).call().map_err(|e| match e {
        ureq::Error::Status(404, _) => t!("fichier introuvable sur le serveur (404)").to_string(),
        ureq::Error::Status(c @ (401 | 403), _) => tf!("accès refusé par le serveur ({c})"),
        ureq::Error::Status(c, _) => tf!("erreur du serveur ({c})"),
        ureq::Error::Transport(t) => tf!("connexion impossible ({t})"),
    })?;
    let mime = resp.content_type().to_lowercase();
    let source = source_name(resp.header("Content-Disposition"), resp.get_url());
    if mime == "text/html" && !split_ext(&source).1.to_lowercase().starts_with("htm") {
        return Err(t!("l'adresse mène à une page web, pas à un fichier").into());
    }
    let total = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok());
    let at = at.and_local_timezone(Local).earliest().unwrap_or_else(Local::now);
    let path = target(d, at, &source, &mime);
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| tf!("dossier impossible à créer : {e}"))?;

    // Nom provisoire : un fichier incomplet ne peut pas passer à l'antenne.
    let tmp = dir.join(format!("{}-{}.part", sanitize_filename(&d.name), d.id));
    let copy = || -> Result<(), String> {
        let mut out = std::fs::File::create(&tmp).map_err(|e| tf!("écriture impossible : {e}"))?;
        let mut body = resp.into_reader();
        let mut buf = vec![0u8; 64 * 1024];
        let (mut got, mut told) = (0u64, None::<Instant>);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(t!("annulé").into());
            }
            let n = body.read(&mut buf).map_err(|e| tf!("téléchargement interrompu ({e})"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| tf!("écriture impossible : {e}"))?;
            got += n as u64;
            // Une adresse qui envoie sans fin ne remplit pas le disque.
            if got > MAX_FILE {
                return Err(t!("fichier trop gros (plus de 4 Go)").into());
            }
            if told.is_none_or(|t| t.elapsed().as_millis() > 300) {
                told = Some(Instant::now());
                let mb = got as f64 / 1e6;
                say(match total {
                    Some(t) if t > 0 => tf!("Téléchargement : {} % ({mb:.1} Mo)", got * 100 / t),
                    _ => tf!("Téléchargement : {mb:.1} Mo"),
                });
            }
        }
        if got == 0 || total.is_some_and(|t| t != got) {
            return Err(t!("fichier reçu incomplet").into());
        }
        out.sync_all().map_err(|e| tf!("écriture impossible : {e}"))
    };
    let done = copy().and_then(|()| {
        let path = if d.conflict == RecConflict::Overwrite { path } else { unique(&path) };
        std::fs::rename(&tmp, &path).map_err(|e| tf!("« {} » ne peut pas être remplacé : {e}", path.display()))?;
        Ok(path)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

impl App {
    /// Lance les téléchargements arrivés à l'heure et relève ceux qui sont finis.
    pub fn tick_downloads(&mut self) {
        if self.screenshot.is_some() {
            return;
        }
        let now = crate::ntp::now().naive_local();
        // Au lancement, les échéances du jour manquées sont rattrapées.
        let prev = self.dl_checked.replace(now).or_else(|| now.date().pred_opt()?.and_hms_opt(23, 59, 59)).unwrap_or(now);
        for d in &self.db.scheduled_downloads {
            if let Some(slot) = d.due(prev, now) {
                // Un ancien passage qui attend encore son prochain essai laisse la place au nouveau.
                self.downloads.retain(|r| r.id != d.id || !r.st.whole().waiting);
                if self.downloads.iter().any(|r| r.id == d.id) {
                    crate::logger::log("ERROR", &format!("Téléchargement « {} » de {} non lancé : le précédent n'est pas terminé", d.name, slot.format("%H:%M")));
                } else {
                    self.downloads.push(start(d, Some(slot), true));
                    self.status = tf!("Téléchargement démarré : {}", d.name);
                }
            }
        }
        let (db, status) = (&mut self.db, &mut self.status);
        self.downloads.retain(|r| {
            let Some((ok, text)) = r.st.whole().done.clone() else { return true };
            if let Some(d) = db.scheduled_downloads.iter_mut().find(|d| d.id == r.id) {
                if let Some(s) = r.slot {
                    d.last_slot = s.format(SLOT_FMT).to_string();
                }
                *status = tf!("Téléchargement « {} » : {text}", d.name);
                d.last_result = Some((ok, format!("{}  {text}", crate::ntp::now().format("%d/%m %H:%M"))));
            }
            false
        });
    }

    pub fn downloads_view(&mut self, ui: &mut Ui) {
        let has = self.w.download_sel.is_some();
        let base = self.can(|l| l.recordings);
        let made = if base.add.0 { self.made_here.clone() } else { Default::default() };
        let can_on = |id: u64| if made.contains(&id) { crate::lock::Can::ALL } else { base };
        let can = self.w.download_sel.map_or(base, can_on);
        let mut cancel_id: Option<u64> = None;
        let mut dup_id = None;
        let mut delete_id = None;
        let mut start_id = None;
        ui.horizontal(|ui| {
            title(ui, t!("Téléchargements programmés"));
            right(ui, |ui| {
                if action(ui, Look::Primary, G_PLUS, t!("Nouveau téléchargement"), can.add) {
                    let id = self.db.new_id();
                    self.note_made(id);
                    let hour = chrono::Timelike::hour(&crate::ntp::now());
                    self.db.scheduled_downloads.push(ScheduledDownload { id, time: (hour + 1) % 24 * 3600, ..Default::default() });
                    self.w.download_sel = Some(id);
                }
                if action(ui, Look::Neutral, G_COPY, t!("Dupliquer"), can.add.when(has)) {
                    if let Some(mut c) = self.db.scheduled_downloads.iter().find(|d| Some(d.id) == self.w.download_sel).cloned() {
                        c.id = self.db.new_id();
                        c.name = tf!("{} (copie)", c.name);
                        c.last_slot.clear();
                        c.last_result = None;
                        self.note_made(c.id);
                        self.w.download_sel = Some(c.id);
                        self.db.scheduled_downloads.push(c);
                    }
                }
                if action(ui, Look::Ghost, G_TRASH, t!("Supprimer"), can.delete.when(has)) {
                    delete_id = self.w.download_sel;
                }
            });
        });
        hint(ui, t!("Récupérez automatiquement un fichier depuis une adresse web, par exemple une émission chaque lundi à 14 h."));
        ui.add_space(4.0);
        let running: std::collections::BTreeMap<u64, String> = self.downloads.iter().map(|r| (r.id, r.st.whole().status.clone())).collect();
        let sel = self.w.download_sel;
        let mut clicked = None;
        let items = std::cell::RefCell::new(&mut self.db.scheduled_downloads);
        split_view(
            ui,
            430.0,
            |ui| {
                let widths = col_widths(&[34.0, 84.0, -1.2, -1.2, -1.6], ui.available_width() - 14.0);
                header_row(ui, &["", t!("Heure"), t!("Nom"), t!("Jours / Période"), t!("État")], &widths, None);
                let items = items.borrow();
                let mut list: Vec<&ScheduledDownload> = items.iter().collect();
                list.sort_by_key(|d| d.time);
                egui::ScrollArea::vertical().id_salt("downloads").auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    if list.is_empty() {
                        ui.add_space(12.0);
                        note(ui, t!("Aucun téléchargement programmé. Cliquez sur « Nouveau téléchargement » pour en créer un."));
                    }
                    for d in list {
                        let run = running.get(&d.id);
                        let c = |c: Color32| if d.enabled || run.is_some() { c } else { FAINT() };
                        let (from, to) = (crate::editors::fmt_date(d.date_from.trim()), crate::editors::fmt_date(d.date_to.trim()));
                        let period = match (from.is_empty(), to.is_empty()) {
                            (true, true) => days_label(&d.days),
                            (false, true) => tf!("{} · dès {from}", days_label(&d.days)),
                            (true, false) => tf!("{} · jusqu'au {to}", days_label(&d.days)),
                            (false, false) => format!("{} · {from} → {to}", days_label(&d.days)),
                        };
                        let (state, col) = match (run, &d.last_result) {
                            (Some(s), _) => (s.clone(), ACCENT_TEXT()),
                            _ if !d.enabled => (t!("Inactif").into(), FAINT()),
                            _ if d.url.trim().is_empty() => (t!("Adresse manquante").into(), WARN()),
                            (_, Some((true, t))) => {
                                let missing = t
                                    .split_once("  ")
                                    .map(|(_, name)| name)
                                    .is_some_and(|name| if d.folder.trim().is_empty() { default_folder() } else { PathBuf::from(d.folder.trim()) }.join(name).to_str().and_then(crate::files::seen) == Some(false));
                                if missing {
                                    (tf!("{t} ({})", t!("fichier introuvable")), WARN())
                                } else {
                                    (t.clone(), OK())
                                }
                            }
                            (_, Some((false, t))) => (t.clone(), BAD()),
                            _ => (t!("Prévu").into(), OK()),
                        };
                        let cells = [
                            Cell::icon((widgets::glyph(Icon::Download), if run.is_some() { ACCENT_TEXT() } else { c(MUTED()) })),
                            Cell::num(fmt_hms(d.time as i64)).fg(c(TEXT())),
                            Cell::new(d.name.clone()).bold().fg(c(TEXT())),
                            Cell::new(period).fg(c(SOFT())),
                            Cell::new(state).fg(col),
                        ];
                        let did = d.id;
                        let resp = grid_row(ui, &cells, &widths, sel == Some(did), ui.id().with(("dl", did)));
                        widgets::cut_tip(ui, &resp, &cells, &widths);
                        if resp.clicked() {
                            clicked = Some(did);
                        }
                        resp.context_menu(|ui| {
                            compact_menu(ui, 210.0);
                            if menu_row(ui, (G_COPY, SOFT()), t!("Dupliquer"), can_on(did).add) {
                                dup_id = Some(did);
                                ui.close_menu();
                            }
                            if menu_row(ui, (G_TRASH, BAD()), t!("Supprimer"), can_on(did).delete) {
                                delete_id = Some(did);
                                ui.close_menu();
                            }
                        });
                    }
                });
            },
            |ui, w| {
                let mut items = items.borrow_mut();
                let Some(d) = sel.and_then(|id| items.iter_mut().find(|d| d.id == id)) else {
                    note(ui, t!("Choisissez un téléchargement dans la liste pour le modifier."));
                    return;
                };
                crate::lock::sheet(ui, can.edit, |ui| {
                form(ui, t!("Nom"), |ui| field(ui, &mut d.name, w, t!("Ex: Émission du lundi"), false));
                check(ui, &mut d.enabled, t!("Téléchargement actif"));
                form(ui, t!("Adresse du fichier (URL)"), |ui| field(ui, &mut d.url, w, "https://site.fr/emission.mp3", false));
                let now = crate::ntp::now().naive_local();
                if d.url.contains('{') {
                    note(ui, &tf!("Aujourd'hui : {}", dated(&d.url, now)));
                } else {
                    note(ui, t!("Si l'adresse change avec la date : {AAAA} {AA} {MM} {JJ} {HH}. Ex : emission-{AAAA}{MM}{JJ}.mp3"));
                }
                ui.push_id(("dl_time", d.id), |ui| form(ui, t!("Heure"), |ui| time_edit(ui, &mut d.time, true)));
                form(ui, t!("Jours (récurrence hebdomadaire)"), |ui| days_edit(ui, &mut d.days));
                ui.horizontal(|ui| {
                    form(ui, t!("Date de début (optionnelle)"), |ui| date_edit(ui, "dl_from", &mut d.date_from, (w - 16.0) * 0.5, t!("AAAA-MM-JJ")));
                    ui.add_space(8.0);
                    form(ui, t!("Date de fin (optionnelle)"), |ui| date_edit(ui, "dl_to", &mut d.date_to, (w - 16.0) * 0.5, t!("AAAA-MM-JJ")));
                });
                form(ui, t!("Dossier de destination"), |ui| {
                    ui.horizontal(|ui| {
                        field(ui, &mut d.folder, (w - 110.0).max(120.0), t!("Défaut : dossier Téléchargements de RT One"), false);
                        if let Some(f) = crate::pick::new(("dl_folder", d.id)).folder(push(ui, &tf!("{G_FOLDER}  Choisir"))) {
                            d.folder = f.to_string_lossy().to_string();
                        }
                    });
                });
                form(ui, t!("Nom du fichier (optionnel)"), |ui| field(ui, &mut d.file_name, w, t!("Vide : nom d'origine"), false));
                form(ui, t!("Si un fichier du même nom existe déjà"), |ui| {
                    egui::ComboBox::from_id_salt(("dl_conflict", d.id)).selected_text(d.conflict.label()).width(w).show_ui(ui, |ui| {
                        for o in RecConflict::ALL {
                            ui.selectable_value(&mut d.conflict, o, o.label());
                        }
                    });
                });
                form(ui, t!("Si le téléchargement échoue (pas de connexion, fichier pas encore publié...)"), |ui| {
                    ui.horizontal(|ui| {
                        ui.add_sized(vec2(56.0, 28.0), egui::DragValue::new(&mut d.retries).range(0..=100));
                        ui.label(t!("nouvelle(s) tentative(s)"));
                        if d.retries > 0 {
                            ui.add_space(6.0);
                            ui.label(t!("toutes les"));
                            ui.add_sized(vec2(72.0, 28.0), egui::DragValue::new(&mut d.retry_min).range(1..=720).suffix(t!(" min")));
                        }
                    });
                });
                });
                hint(ui, t!("Chaque échec est noté dans le journal des erreurs."));
                ui.add_space(8.0);
                if let Some(s) = running.get(&d.id) {
                    ui.add(egui::Label::new(RichText::new(s).color(ACCENT_TEXT())).wrap());
                    if btn(ui, Look::Danger, &tf!("{G_STOP}  Annuler"), vec2(w, 34.0), true).clicked() {
                        cancel_id = Some(d.id);
                    }
                } else {
                    if let Some((ok, t)) = &d.last_result {
                        ui.add(egui::Label::new(RichText::new(t).color(if *ok { OK() } else { BAD() })).wrap());
                    }
                    if btn(ui, Look::Primary, &tf!("{G_IMPORT}  Télécharger maintenant"), vec2(w, 34.0), !d.url.trim().is_empty()).clicked() {
                        start_id = Some(d.id);
                    }
                }
                if btn(ui, Look::Neutral, &tf!("{G_FOLDER}  Ouvrir le dossier"), vec2(w, 34.0), true).clicked() {
                    let dir = if d.folder.trim().is_empty() { default_folder() } else { PathBuf::from(d.folder.trim()) };
                    crate::airlog::open_folder(&dir);
                }
            },
        );
        if clicked.is_some() {
            self.w.download_sel = clicked;
        }
        if let Some(id) = dup_id {
            if let Some(mut c) = self.db.scheduled_downloads.iter().find(|d| d.id == id).cloned() {
                c.id = self.db.new_id();
                c.name = tf!("{} (copie)", c.name);
                c.last_slot.clear();
                c.last_result = None;
                self.note_made(c.id);
                self.w.download_sel = Some(c.id);
                self.db.scheduled_downloads.push(c);
            }
        }
        if let Some(id) = delete_id {
            let name = self.db.scheduled_downloads.iter().find(|d| d.id == id).map(|d| d.name.trim().to_string()).unwrap_or_default();
            let msg = if name.is_empty() { t!("Voulez-vous vraiment supprimer ce téléchargement programmé ?").into() } else { tf!("Voulez-vous vraiment supprimer le téléchargement programmé « {name} » ?") };
            self.ask_delete(crate::windows::DeleteTarget::Downloads(vec![id]), t!("Supprimer le téléchargement"), msg);
        }
        if let Some(id) = cancel_id {
            for r in self.downloads.iter().filter(|r| r.id == id) {
                // Une échéance annulée ne doit pas repartir au prochain lancement.
                if let (Some(s), Some(d)) = (r.slot, self.db.scheduled_downloads.iter_mut().find(|d| d.id == id)) {
                    d.last_slot = s.format(SLOT_FMT).to_string();
                }
            }
            self.downloads.retain(|r| r.id != id);
        }
        if let Some(id) = start_id {
            self.download_now(id, false);
        }
    }

    /// Retire un téléchargement programmé, après confirmation, et arrête celui en cours.
    pub fn drop_download(&mut self, id: u64) {
        if self.w.download_sel == Some(id) {
            self.w.download_sel = None;
        }
        self.db.scheduled_downloads.retain(|d| d.id != id);
        self.downloads.retain(|r| r.id != id);
    }

    /// Lance un téléchargement sans attendre son heure. Faux s'il n'existe plus. `insist` : réessayer après un
    /// échec ; à la main, l'utilisateur est là et l'erreur s'affiche tout de suite.
    pub fn download_now(&mut self, id: u64, insist: bool) -> bool {
        let Some(d) = self.db.scheduled_downloads.iter().find(|d| d.id == id) else { return false };
        if !self.downloads.iter().any(|r| r.id == id) {
            self.downloads.push(start(d, None, insist));
            self.status = tf!("Téléchargement démarré : {}", d.name);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, SLOT_FMT).unwrap()
    }

    #[test]
    fn echeances() {
        // Le lundi à 14 h ; le 21/12/2026 est un lundi.
        let mut d = ScheduledDownload { url: "http://x/a.mp3".into(), days: (0..7).map(|i| i == 0).collect(), ..Default::default() };
        let slot = Some(at("2026-12-21 14:00:00"));
        assert_eq!(d.due(at("2026-12-21 13:59:59"), at("2026-12-21 14:00:00")), slot);
        assert_eq!(d.due(at("2026-12-21 14:00:00"), at("2026-12-21 14:00:01")), None);
        assert_eq!(d.due(at("2026-12-22 13:59:59"), at("2026-12-22 14:00:00")), None);
        // Veille de l'ordinateur jusqu'au mardi matin, et rattrapage au lancement.
        assert_eq!(d.due(at("2026-12-21 10:00:00"), at("2026-12-22 08:00:00")), slot);
        assert_eq!(d.due(at("2026-12-20 23:59:59"), at("2026-12-21 18:00:00")), slot);
        d.last_slot = "2026-12-21 14:00:00".into();
        assert_eq!(d.due(at("2026-12-20 23:59:59"), at("2026-12-21 18:00:00")), None);
        assert!(d.due(at("2026-12-28 13:00:00"), at("2026-12-28 14:00:00")).is_some());
        d.date_to = "2026-12-27".into();
        assert_eq!(d.due(at("2026-12-28 13:00:00"), at("2026-12-28 14:00:00")), None);
    }

    #[test]
    fn noms() {
        assert_eq!(source_name(None, "https://a.fr/x/%C3%89mission%201.mp3?k=1/2"), "Émission 1.mp3");
        assert_eq!(source_name(Some("attachment; filename=\"b.mp3\""), "https://a.fr/dl"), "b.mp3");
        assert_eq!(source_name(Some("attachment; filename=b.mp3; filename*=UTF-8''%C3%A9.mp3"), "https://a.fr/"), "é.mp3");
        assert_eq!(source_name(None, "https://a.fr"), "");
        assert_eq!(dated(" http://a/{AAAA}-{MM}-{JJ}_{AA}{HH}%20.mp3", at("2026-12-21 14:00:00")), "http://a/2026-12-21_2614%20.mp3");
        let name = |file: &str, src: &str| {
            let d = ScheduledDownload { file_name: file.into(), name: "Jazz".into(), folder: "d".into(), ..Default::default() };
            target(&d, crate::ntp::now(), src, "audio/mpeg").file_name().unwrap().to_string_lossy().to_string()
        };
        assert_eq!(name("", "a.wav"), "a.wav");
        assert_eq!(name("lundi", "a.wav"), "lundi.wav");
        assert_eq!(name("lundi.mp3", "a.wav"), "lundi.mp3");
        assert_eq!(name("", ""), "Jazz.mp3");
        assert_eq!(name("", "../../x.mp3"), "_.._x.mp3");
    }

    #[test]
    fn telechargement_local() {
        let srv = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", srv.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in srv.incoming() {
                let mut s = s.unwrap();
                let mut b = [0u8; 2048];
                let n = s.read(&mut b).unwrap();
                let req = String::from_utf8_lossy(&b[..n]).to_string();
                let r = match req.split(' ').nth(1).unwrap() {
                    "/go" => "HTTP/1.1 302 Found\r\nLocation: /ok.mp3\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    "/ok.mp3" => "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 5\r\nConnection: close\r\n\r\nsalut",
                    "/court.mp3" => "HTTP/1.1 200 OK\r\nContent-Length: 50\r\nConnection: close\r\n\r\nsalut",
                    "/page" => "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 5\r\nConnection: close\r\n\r\nsalut",
                    _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                };
                let _ = s.write_all(r.as_bytes());
            }
        });
        let dir = std::env::temp_dir().join(format!("rtone_dl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let get = |path: &str, conflict| {
            let d = ScheduledDownload { url: format!("{base}{path}"), folder: dir.to_string_lossy().into(), conflict, ..Default::default() };
            fetch(&d, crate::ntp::now().naive_local(), &AtomicBool::new(false), |_| {}).map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        };
        use RecConflict::*;
        assert_eq!(get("/go", NumberSuffix).unwrap(), "ok.mp3");
        assert_eq!(get("/ok.mp3", NumberSuffix).unwrap(), "ok_2.mp3");
        std::fs::write(dir.join("ok.mp3"), "ancien contenu").unwrap();
        assert_eq!(get("/ok.mp3", Overwrite).unwrap(), "ok.mp3");
        assert_eq!(std::fs::read(dir.join("ok.mp3")).unwrap(), b"salut");
        assert!(get("/court.mp3", Overwrite).is_err());
        assert!(get("/page", Overwrite).unwrap_err().contains("page web"));
        assert!(get("/rien.mp3", Overwrite).unwrap_err().contains("404"));
        // Aucun reste de fichier incomplet.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Deux échecs puis le fichier : il arrive au troisième essai, et chaque échec est au journal des erreurs.
    #[test]
    fn nouvelles_tentatives() {
        let srv = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/essai.mp3", srv.local_addr().unwrap());
        std::thread::spawn(move || {
            for (n, s) in srv.incoming().enumerate() {
                let mut s = s.unwrap();
                let _ = s.read(&mut [0u8; 2048]);
                let r = if n % 3 == 2 { "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nsalut" } else { "HTTP/1.1 503 Non\r\nContent-Length: 0\r\nConnection: close\r\n\r\n" };
                let _ = s.write_all(r.as_bytes());
            }
        });
        let name = format!("Reprises {}-{}", std::process::id(), crate::ntp::now().timestamp_millis());
        let dir = std::env::temp_dir().join(format!("rtone_dlre_{}", std::process::id()));
        let d = ScheduledDownload { name: name.clone(), url, folder: dir.to_string_lossy().into(), ..Default::default() };
        let wait = |r: &DownloadRun| {
            let t = Instant::now();
            loop {
                if let Some(x) = r.st.whole().done.clone() {
                    return x;
                }
                assert!(t.elapsed().as_secs() < 20);
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let r = attempts(&d, None, 3, Duration::from_millis(50));
        assert_eq!(wait(&r), (true, "essai.mp3".to_string()));
        // Pas assez d'essais : l'échec est annoncé.
        let r = attempts(&d, None, 2, Duration::from_millis(50));
        assert!(!wait(&r).0);
        let log: Vec<String> = crate::logger::displayed_errors().into_iter().map(|e| e.message).filter(|m| m.contains(&name)).collect();
        assert_eq!(log.len(), 4, "{log:?}");
        assert!(log[0].contains("essai 1/3") && log[3].contains("essai 2/2") && log[3].contains("abandonné"), "{log:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// RTONE_URL=https://... : téléchargement depuis Internet.
    #[test]
    #[ignore = "demande Internet"]
    fn telechargement_internet() {
        let dir = std::env::temp_dir().join(format!("rtone_dlnet_{}", std::process::id()));
        let d = ScheduledDownload { url: std::env::var("RTONE_URL").unwrap(), folder: dir.to_string_lossy().into(), ..Default::default() };
        let p = fetch(&d, crate::ntp::now().naive_local(), &AtomicBool::new(false), |_| {}).unwrap();
        println!("{} : {} octets", p.display(), std::fs::metadata(&p).unwrap().len());
        let _ = std::fs::remove_dir_all(dir);
    }
}
