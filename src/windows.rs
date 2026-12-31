//! Dialogues : Insérer, Modifier, propriétés d'objet, enregistreur,
//! cartoucheur, générateur, chargement de playlist, configuration (dont webcast et pige).

use crate::i18n::{tr, LANGS};
use crate::app::{App, View};
use crate::bus::device_label;
use crate::dialog::dialog;
use crate::engine;
use crate::model::*;
use crate::streaming::{Codec, EncoderCfg, ServerKind};
use crate::theme::*;
use crate::widgets::{self, compact_menu, glyph, menu_row, tinted, Cell, Icon, MENU_H};
use chrono::Timelike;
use egui::{pos2, vec2, Align2, Rect, RichText, Sense, Stroke, Ui};
use rodio::Sink;
use std::path::PathBuf;
use std::time::Instant;

pub use crate::editors::*;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum CfgPage {
    #[default]
    General,
    Audio,
    Music,
    Mixages,
    Publicite,
    Quotas,
    Daypart,
    Rotation,
    Listes,
    Dossiers,
    Couleurs,
    Raccourcis,
    Actions,
    Ai,
    AiPrompts,
    Silence,
    Stretch,
    Sauvegarde,
    Log,
    Verrouillage,
    Remote,
    Webcast,
    Encoders,
    Audience,
    Pige,
    Ftp,
    Monitor,
    Dsp,
    BugReport,
    APropos,
}

#[derive(Clone, Debug)]
pub struct CommentEdit {
    pub at: usize,
    pub to_editor: bool,
    pub insert: bool,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CriticalToggle {
    Playlists,
    Ads,
    Events,
    ClearQueue,
    TimeStretch,
}

pub struct JingleState {
    pub search: String,
    pub group_filter: String,
    /// Recherche pour laquelle la sélection a été revue.
    pub seen: (String, String),
    pub selected: Option<u64>,
    pub selected_ids: std::collections::BTreeSet<u64>,
    pub last_clicked: Option<u64>,
    pub batch_title: String,
    pub batch_family: String,
    pub batch_group: String,
    pub batch_when: crate::airtime::Many,
    pub preview: Preview,
    pub close_after: bool,
}

impl Default for JingleState {
    fn default() -> Self {
        JingleState {
            search: String::new(),
            group_filter: String::new(),
            seen: Default::default(),
            selected: None,
            selected_ids: Default::default(),
            last_clicked: None,
            batch_title: String::new(),
            batch_family: String::new(),
            batch_group: String::new(),
            batch_when: Default::default(),
            preview: Default::default(),
            close_after: true,
        }
    }
}

impl JingleState {
    /// Lignes en surbrillance : la sélection multiple, ou la seule ligne affichée à droite.
    pub fn targets(&self) -> std::collections::BTreeSet<u64> {
        self.selected_ids.iter().copied().chain(self.selected).collect()
    }
    pub fn select_only(&mut self, id: u64) {
        self.selected_ids = [id].into();
        self.selected = Some(id);
        self.last_clicked = Some(id);
    }
}

#[derive(Default)]
pub struct Wins {
    pub props: Option<PropsState>,
    pub recorder: bool,
    pub load_playlist: bool,
    /// Onglet « Modèles » de la fenêtre « Charger Playlist ».
    pub load_models: bool,
    /// Filtre de la fenêtre « Charger Playlist » : uniquement les playlists du jour.
    pub load_today_only: bool,
    /// Playlist choisie dans la fenêtre « Charger Playlist ».
    pub load_sel: Option<u64>,
    /// Fichier M3U choisi dans « Charger Playlist ».
    pub m3u: Option<M3u>,
    pub known: Option<(std::time::Instant, std::rc::Rc<crate::editors::KnownNames>)>,
    /// « Remplacer » attend une confirmation pour cette playlist.
    pub load_ask: Option<u64>,
    /// Recherche par nom dans la fenêtre « Charger Playlist ».
    pub load_search: String,
    pub cfg_page: CfgPage,
    pub cfg_undo: crate::cfg_undo::CfgUndo,
    pub carts: bool,
    pub generator: bool,
    pub insert_at: Option<usize>,
    pub modify_at: Option<usize>,
    pub item_props: Option<u64>,
    pub library_insert_at: Option<usize>,
    pub library_replace: bool,
    /// Ligne que « Remplacer » vise, le temps de choisir.
    pub swap: Option<crate::swap::Swap>,
    /// Recherche dans la liste des spots, ouverte pour en remplacer un.
    pub pick_spot: Option<String>,
    /// Chansons trop proches d'un autre passage, pour la vue Chansons et pour l'onglet Recherche.
    pub rotation: crate::rotation::Rotation,
    /// Journal affiché : fichier choisi, heure de lecture, fichiers du dossier, lignes.
    pub log_view: Option<(String, std::time::Instant, Vec<std::path::PathBuf>, Vec<crate::logger::ErrorEntry>)>,
    pub rotation_search: crate::rotation::Rotation,
    /// L'onglet Recherche les masque. La vue Chansons a son filtre, `Library::exclude_recent`.
    pub hide_clashes: bool,
    /// Derniers résultats de l'onglet Recherche.
    pub found: Option<crate::views::Found>,
    /// Ce qui est choisi dans la liste passera sur le fond sonore.
    pub library_over: bool,
    /// Ce qui est choisi dans la liste servira de fond sonore.
    pub library_bed: bool,
    /// Menu « Superposition » ouvert : position, et vrai pour la playlist en cours d'édition.
    pub overlay_at: Option<(usize, bool)>,
    /// Menu « Fond sonore » ouvert : position, et vrai pour la playlist en cours d'édition.
    pub bed_at: Option<(usize, bool)>,
    pub insert_to_editor: bool,
    /// Emplacement cible d'« Insérer » pour l'habillage pub : 0 avant, 1 entre, 2 après.
    pub insert_ad_slot: Option<u8>,
    pub confirm_disable: Option<CriticalToggle>,
    pub removed: Vec<crate::removed::Removed>,
    pub mix_editor: Option<crate::mix_editor::MixEditorState>,
    pub mix_lib: crate::mix_lib::MixLib,
    pub wall: crate::cartwall::Wall,
    /// Commande en attente d'une touche ou d'un bouton MIDI.
    pub learn: Option<crate::controls::Control>,
    pub cuert_rx: Option<std::sync::mpsc::Receiver<crate::cuert::CueResult>>,
    pub cuert_total: usize,
    pub cuert_done: usize,
    pub cuert_found: usize,
    pub cue: crate::remote::CueRun,
    pub confirm_cuert: Option<ConfirmCuertDlg>,
    pub jingle: JingleState,
    /// Sélection et filtres de la vue Stream externe, et flux en pré-écoute.
    pub stream: JingleState,
    pub stream_live: Option<crate::streams::Preview>,
    pub rand_song: Option<(usize, bool, RandomRule)>,
    /// Créneaux de l'éditeur que la fenêtre modifie ; vide : elle en insère un.
    pub rand_song_edit: Vec<usize>,
    pub last_rand_song: RandomRule,
    pub rand_jingle: Option<(usize, bool, RandomRule)>,
    /// La même chose pour les jingles : les lignes deviennent, ou restent, des jingles aléatoires.
    pub rand_jingle_edit: Vec<usize>,
    pub pick_seq: Option<(usize, bool)>,
    /// Séquence choisie dans cette fenêtre.
    pub pick_seq_sel: Option<u64>,
    /// Position et destination du modèle à insérer.
    pub pick_template: Option<(usize, bool)>,
    /// Fenêtre de création / édition d'un commentaire animateur.
    pub comment_edit: Option<CommentEdit>,
    /// Délai à insérer : position, dans l'éditeur ou à l'antenne, et secondes (0 : sans fin).
    pub delay: Option<(usize, bool, f64)>,
    pub voice: Option<crate::voice_track::VoiceDlg>,
    pub pick_event: Option<(usize, bool)>,
    /// Position et destination de l'agenda à insérer.
    pub pick_news: Option<(usize, bool)>,
    pub news: crate::news::Win,
    pub actions: Option<crate::actions::ActState>,
    /// Action enregistrée ouverte dans la configuration, et sa liste.
    pub set_sel: Option<u64>,
    pub set_list: crate::action_list::ListState,
    pub set_names: Vec<(u64, String)>,
    pub cached_outs: Vec<String>,
    pub cached_ins: Vec<String>,
    /// Nouvelle liste des cartes d'acquisition, en cours de lecture.
    pub ins_rx: Option<std::sync::mpsc::Receiver<Vec<String>>>,
    /// Liste déjà demandée une fois : un PC sans micro ne la redemande pas à chaque image.
    pub ins_asked: bool,
    /// Objet dont le fichier vient d'être choisi : sa durée se lit en arrière-plan.
    pub item_len: Option<u64>,
    pub cached_capture: Vec<String>,
    pub lib: LibState,
    pub rec: RecState,
    pub rec_mix: Option<crate::recorder::RecMix>,
    pub ple: PleState,
    pub spot: SpotState,
    pub ev: EvState,
    pub restore: crate::restore::Restore,
    pub sched_rec: SchedRecState,
    pub download_sel: Option<u64>,
    pub gen: GenState,
    pub enc_sel: usize,
    pub quota: crate::quota::Win,
    pub vst_msg_mm: Option<crate::vst::VstMsg>,
    pub vst_msg_st: Option<crate::vst::VstMsg>,
    pub confirm_purge_logger: bool,
    pub confirm_delete: Option<ConfirmDeleteDlg>,
}

pub struct ConfirmCuertDlg {
    pub queries: Vec<crate::cuert::CueQuery>,
    pub existing: usize,
    pub label: Option<String>,
}

pub enum DeleteTarget {
    Jingles(Vec<u64>),
    Events(Vec<u64>),
    Streams(Vec<u64>),
    Playlists(Vec<u64>),
    /// Playlists de la corbeille, pour la vider.
    Bin(Vec<u64>),
    Downloads(Vec<u64>),
    Recordings(Vec<u64>),
}

pub struct ConfirmDeleteDlg {
    pub target: DeleteTarget,
    pub title: String,
    pub message: String,
}

/// Lecteur de pré-écoute (fichier réel ou position simulée).
#[derive(Default)]
pub struct Preview {
    sink: Option<Sink>,
    pos0: f64,
    since: Option<Instant>,
}

impl Preview {
    pub fn pos(&self) -> f64 {
        self.pos0 + self.since.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0)
    }
    pub fn playing(&self) -> bool {
        self.since.is_some()
    }
    pub fn play(&mut self, audio: &crate::audio::Audio, path: &str, from: f64) {
        self.sink = audio.play(path, from, None, &Default::default());
        if let Some(s) = &self.sink {
            s.set_volume(1.0);
        }
        self.pos0 = from;
        self.since = Some(Instant::now());
    }
    /// Volume de l'écoute, de 0 à 1.
    pub fn gain(&self, g: f64) {
        if let Some(s) = &self.sink {
            s.set_volume(g as f32);
        }
    }
    pub fn stop(&mut self) {
        self.pos0 = self.pos();
        self.since = None;
        self.sink = None;
    }
    pub fn seek(&mut self, audio: &crate::audio::Audio, path: &str, to: f64) {
        if self.playing() {
            self.play(audio, path, to);
        } else {
            self.pos0 = to;
        }
    }
}

/// Enregistreur simple : dernière prise et façon de la jouer.
pub struct RecState {
    pub kind: ItemKind,
    pub last: Option<(PathBuf, f64)>,
    pub preview: Preview,
    /// « Enregistrer sous » en cours : la prise, sa copie, sa durée et le résultat.
    pub copy: Option<std::sync::mpsc::Receiver<(PathBuf, PathBuf, f64, Result<(), String>)>>,
}

impl Default for RecState {
    fn default() -> Self {
        RecState { kind: ItemKind::VoiceTrack, last: None, preview: Preview::default(), copy: None }
    }
}

pub struct GenState {
    pub count: usize,
    pub category: String,
    pub ignore_distance: bool,
    pub preview: Vec<PlaylistItem>,
}

impl Default for GenState {
    fn default() -> Self {
        GenState { count: 14, category: String::new(), ignore_distance: false, preview: vec![] }
    }
}

// ---------------------------------------------------------------- petits éditeurs communs

/// Normalise l'affichage d'un libellé (première lettre en majuscule).
pub fn normalize_label(s: &str) -> String {
    let t = s.trim();
    let mut chars = t.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// Déduplique des libellés sans tenir compte de la casse, triés alphabétiquement.
pub fn dedup_ci(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut map: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for raw in items {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let key = t.to_lowercase();
        map.entry(key).or_insert_with(|| normalize_label(t));
    }
    map.into_values().collect()
}

pub fn all_styles(db: &Database) -> Vec<String> {
    let iter = db
        .settings
        .genres
        .iter()
        .cloned()
        .chain(db.songs.iter().flat_map(|s| [s.genre.clone(), s.style.clone(), s.genre3.clone()]));
    dedup_ci(iter)
}

/// Types déjà donnés aux autres clients (`except` est celui en cours de saisie).
pub fn client_kinds(db: &Database, except: u64) -> Vec<String> {
    dedup_ci(db.clients.iter().filter(|c| c.id != except).map(|c| c.kind.clone()))
}

pub fn all_languages(db: &Database) -> Vec<String> {
    let iter = db
        .settings
        .languages
        .iter()
        .cloned()
        .chain(db.songs.iter().map(|s| s.language.clone()));
    dedup_ci(iter)
}

pub fn editable_combo(ui: &mut Ui, _id_salt: &str, value: &mut String, options: &[String], width: f32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let fw = (width - 28.0).max(60.0);
        field(ui, value, fw, "", false);
        ui.menu_button(RichText::new(G_DOWN).font(reg(11.0)).color(SOFT()), |ui| {
            ui.set_min_width(width.max(150.0));
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                if ui.selectable_label(value.is_empty(), t!("(aucun)")).clicked() {
                    value.clear();
                    ui.close_menu();
                }
                for opt in options {
                    let sel = value.eq_ignore_ascii_case(opt);
                    if ui.selectable_label(sel, opt).clicked() {
                        *value = opt.clone();
                        ui.close_menu();
                    }
                }
            });
        });
    });
}

/// Horaire fixe, ou répété toutes les heures à la même minute.
pub fn when_edit(ui: &mut Ui, id: &str, hourly: &mut bool, secs: &mut u32, w: f32) {
    ui.push_id(id, |ui| {
        if segmented(ui, &[(false, t!("Heure précise")), (true, t!("Toutes les heures"))], hourly, w, 2) && *hourly {
            *secs %= 3600;
        }
        if *hourly {
            let base = ui.id();
            let mut parts = [*secs / 60 % 60, *secs % 60];
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (i, (v, unit)) in parts.iter_mut().zip([t!("min"), t!("s")]).enumerate() {
                    ui.horizontal(|ui| num_pick(ui, base.with(i), v, 59));
                    ui.label(RichText::new(unit).font(reg(11.5)).color(MUTED()));
                    ui.add_space(4.0);
                }
            });
            *secs = parts[0] * 60 + parts[1];
        } else {
            time_edit(ui, secs, true);
        }
    });
}

/// Nombre à deux chiffres, à taper ou à choisir dans la liste. La saisie compte une fois validée.
pub fn num_pick(ui: &mut Ui, id: egui::Id, v: &mut u32, max: u32) -> bool {
    let before = *v;
    ui.spacing_mut().item_spacing.x = 1.0;
    let drag = egui::DragValue::new(v)
        .range(0..=max)
        .speed(0.1)
        .update_while_editing(false)
        .custom_formatter(|n, _| format!("{:02}", n as u32))
        .custom_parser(|s| s.trim().parse().ok());
    ui.add_sized(vec2(34.0, 26.0), drag);
    ui.menu_button(RichText::new(G_DOWN).font(reg(11.0)).color(SOFT()), |ui| {
        ui.set_min_width(56.0);
        // À l'ouverture, la liste montre la valeur en cours.
        let pass = ui.ctx().cumulative_pass_nr();
        let last: u64 = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default(id), pass));
        let opened = pass > last + 1;
        egui::ScrollArea::vertical().id_salt(id).max_height(220.0).show(ui, |ui| {
            for n in 0..=max {
                let r = ui.selectable_label(n == *v, RichText::new(format!("{n:02}")).font(mono(12.5)));
                if opened && n == *v {
                    r.scroll_to_me(Some(egui::Align::Center));
                }
                if r.clicked() {
                    *v = n;
                    ui.close_menu();
                }
            }
        });
    });
    *v != before
}

pub fn time_edit(ui: &mut Ui, secs: &mut u32, with_seconds: bool) -> bool {
    let mut parts = [*secs / 3600, (*secs / 60) % 60, *secs % 60];
    let mut changed = false;
    let base_id = ui.id().with("time_edit");
    let count = if with_seconds { 3 } else { 2 };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (i, max) in [23u32, 59, 59].into_iter().enumerate().take(count) {
            if i > 0 {
                ui.label(RichText::new(":").font(mono(13.5)).color(MUTED()));
            }
            changed |= ui.horizontal(|ui| num_pick(ui, base_id.with(i), &mut parts[i], max)).inner;
        }
    });
    *secs = parts[0] * 3600 + parts[1] * 60 + if with_seconds { parts[2] } else { 0 };
    changed
}

/// Une date tapée comme on l'écrit d'habitude (29/12/2026, 29-12-26, 2026/12/29) devient 2026-12-29.
pub fn iso_date(s: &str) -> Option<String> {
    let s = crate::width::narrow(s.trim());
    let part: Vec<&str> = s.split(['/', '-', '.', ' ']).filter(|p| !p.is_empty()).collect();
    let [a, b, c] = part[..] else { return None };
    let (y, m, d) = if a.len() == 4 { (a, b, c) } else { (c, b, a) };
    let y: i32 = y.parse().ok().filter(|_| matches!(y.len(), 2 | 4))?;
    let day = chrono::NaiveDate::from_ymd_opt(if y < 100 { 2000 + y } else { y }, m.parse().ok()?, d.parse().ok()?)?;
    Some(day.format("%Y-%m-%d").to_string())
}

/// Champ d'une date : remise en forme en le quittant, en rouge si ce n'en est pas une.
pub fn date_field(ui: &mut Ui, date: &mut String, width: f32, placeholder: &str) {
    let r = field(ui, date, width, placeholder, false);
    if r.has_focus() || date.trim().is_empty() {
        return;
    }
    match iso_date(date) {
        Some(d) if r.lost_focus() => *date = d,
        Some(_) => {}
        None => {
            ui.painter().rect_stroke(r.rect.expand(1.0), 5.0, Stroke::new(1.5_f32, BAD()));
            r.on_hover_text(t!("Date incorrecte : écrivez-la AAAA-MM-JJ, ou choisissez-la dans le calendrier."));
        }
    }
}

/// Date de fin : vide à l'écran quand la diffusion n'a pas de fin.
pub fn end_edit(ui: &mut Ui, id_salt: &str, date: &mut String, width: f32, placeholder: &str) {
    let mut shown = if date == NO_END { String::new() } else { date.clone() };
    date_edit(ui, id_salt, &mut shown, width, placeholder);
    if date != NO_END || !shown.is_empty() {
        *date = shown;
    }
}

/// Date de début sans date de fin : ce jour-là, ou à partir de ce jour ? Le choix n'apparaît que dans ce cas.
pub fn lone_date(ui: &mut Ui, from: &str, to: &mut String, width: f32) {
    if from.trim().is_empty() {
        if to == NO_END {
            to.clear();
        }
        return;
    }
    if to.trim().is_empty() || to == NO_END {
        let was = to == NO_END;
        let mut open = was;
        segmented(ui, &[(false, t!("Ce jour seulement")), (true, t!("À partir de ce jour"))], &mut open, width, 2);
        if open != was {
            *to = if open { NO_END.into() } else { String::new() };
        }
    }
}

pub fn date_edit(ui: &mut Ui, id_salt: &str, date: &mut String, width: f32, placeholder: &str) {
    use chrono::Datelike;
    const MONTHS: [&str; 12] = [
        k!("Janvier"), k!("Février"), k!("Mars"), k!("Avril"), k!("Mai"), k!("Juin"),
        k!("Juillet"), k!("Août"), k!("Septembre"), k!("Octobre"), k!("Novembre"), k!("Décembre"),
    ];
    let cal_id = ui.id().with(("cal_view", id_salt));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let fw = (width - 34.0).max(110.0);
        date_field(ui, date, fw, placeholder);
        let btn_lbl = RichText::new(G_CALENDAR).font(icons(16.0)).color(ACCENT_TEXT());
        ui.menu_button(btn_lbl, |ui| {
            ui.set_width(238.0);
            let today = crate::ntp::now().date_naive();
            let parsed = chrono::NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").ok();
            let (mut yr, mut mo) = ui
                .data_mut(|d| d.get_temp::<(i32, u32)>(cal_id))
                .unwrap_or_else(|| {
                    let base = parsed.unwrap_or(today);
                    (base.year(), base.month())
                });
            // Navigation mois
            ui.horizontal(|ui| {
                if ui.small_button("‹").clicked() {
                    if mo == 1 {
                        mo = 12;
                        yr -= 1;
                    } else {
                        mo -= 1;
                    }
                }
                ui.with_layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight), |ui| {
                    ui.label(RichText::new(format!("{} {yr}", tr(MONTHS[(mo - 1) as usize]))).font(bold(12.5)).color(TEXT()));
                });
                if ui.small_button("›").clicked() {
                    if mo == 12 {
                        mo = 1;
                        yr += 1;
                    } else {
                        mo += 1;
                    }
                }
            });
            ui.data_mut(|d| d.insert_temp(cal_id, (yr, mo)));
            ui.add_space(4.0);
            // Jours de la semaine
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for wd in [t!("Lu"), t!("Ma"), t!("Me"), t!("Je"), t!("Ve"), t!("Sa"), t!("Di")] {
                    let (r, _) = ui.allocate_exact_size(vec2(32.0, 18.0), Sense::hover());
                    center(ui.painter(), r, wd, bold(10.5), MUTED());
                }
            });
            // Grille des jours
            let first = chrono::NaiveDate::from_ymd_opt(yr, mo, 1).unwrap_or(today);
            let lead = first.weekday().num_days_from_monday() as i32;
            let days_in_month = if mo == 12 {
                chrono::NaiveDate::from_ymd_opt(yr + 1, 1, 1)
            } else {
                chrono::NaiveDate::from_ymd_opt(yr, mo + 1, 1)
            }
            .unwrap_or(today)
            .signed_duration_since(first)
            .num_days() as i32;
            for week in 0..6 {
                if week * 7 - lead >= days_in_month {
                    break;
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for col in 0..7 {
                        let dnum = week * 7 + col - lead + 1;
                        let (r, resp) = ui.allocate_exact_size(vec2(32.0, 26.0), if dnum >= 1 && dnum <= days_in_month { Sense::click() } else { Sense::hover() });
                        if dnum >= 1 && dnum <= days_in_month {
                            let cur_date = chrono::NaiveDate::from_ymd_opt(yr, mo, dnum as u32);
                            let is_sel = cur_date == parsed;
                            let is_today = cur_date == Some(today);
                            let fill = if is_sel {
                                ACCENT()
                            } else if resp.hovered() {
                                RAISED_HOVER()
                            } else if is_today {
                                SEL_ROW()
                            } else {
                                CARD()
                            };
                            ui.painter().rect_filled(r, 4.0, fill);
                            if is_today && !is_sel {
                                ui.painter().rect_stroke(r.shrink(0.5), 4.0, Stroke::new(1.0_f32, ACCENT_TEXT()));
                            }
                            let tc = if is_sel { ON_ACCENT() } else { TEXT() };
                            center(ui.painter(), r, &dnum.to_string(), reg(12.0), tc);
                            if resp.clicked() {
                                if let Some(cd) = cur_date {
                                    *date = cd.format("%Y-%m-%d").to_string();
                                }
                                ui.close_menu();
                            }
                        }
                    }
                });
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.small_button(t!("Aujourd'hui")).clicked() {
                    *date = today.format("%Y-%m-%d").to_string();
                    ui.data_mut(|d| d.insert_temp(cal_id, (today.year(), today.month())));
                    ui.close_menu();
                }
                if ui.small_button(t!("Effacer")).clicked() {
                    date.clear();
                    ui.close_menu();
                }
            });
        });
    });
}

pub fn days_edit(ui: &mut Ui, days: &mut Vec<bool>) {
    if days.len() != 7 {
        *days = vec![true; 7];
    }
    let w = ((ui.available_width() - 6.0 * 4.0) / 7.0).clamp(26.0, 44.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (i, d) in DAYS_SHORT.iter().enumerate() {
            if chip(ui, &tr(d).chars().take(2).collect::<String>(), days[i], vec2(w, 28.0)) {
                days[i] = !days[i];
            }
        }
    });
}

/// Vrai si la playlist est programmée pour être diffusée à cette date et ce jour de semaine.
pub(crate) fn playlist_airs_on(p: &SavedPlaylist, today: &str, wd: usize) -> bool {
    p.airs_on(today, wd)
}

/// Résumé des jours et dates de diffusion d'une playlist programmée.
pub(crate) fn playlist_schedule_label(p: &SavedPlaylist) -> String {
    // Un seul jour : « Mar 29-12-26 ».
    if p.scheduled && (p.end_date.is_empty() || p.end_date == p.start_date) {
        if let Ok(d) = chrono::NaiveDate::parse_from_str(&p.start_date, "%Y-%m-%d") {
            let wd = chrono::Datelike::weekday(&d).num_days_from_monday() as usize;
            if p.days.get(wd).copied().unwrap_or(true) {
                return format!("{} {}", tr(DAYS_SHORT[wd]), fmt_date(&p.start_date));
            }
        }
    }
    let mut parts = vec![days_label(&p.days)];
    if !p.scheduled {
        parts.insert(0, t!("Désactivée").into());
    }
    match (!p.start_date.is_empty(), !p.end_date.is_empty()) {
        (true, false) => parts.push(fmt_date(&p.start_date)),
        (true, true) if p.start_date == p.end_date => parts.push(fmt_date(&p.start_date)),
        (true, true) if p.end_date == NO_END => parts.push(tf!("dès le {}", fmt_date(&p.start_date))),
        (true, true) => parts.push(format!("{} → {}", fmt_date(&p.start_date), fmt_date(&p.end_date))),
        (false, true) => parts.push(tf!("jusqu'au {}", fmt_date(&p.end_date))),
        (false, false) => {}
    }
    parts.join(" · ")
}

/// Bornes `(start, end)` (end exclusif) de la séquence pub contenant `at`, si elle fait partie d'une séquence.
pub fn queue_sequence_bounds(queue: &[PlaylistItem], at: usize) -> Option<(usize, usize)> {
    let item = queue.get(at)?;
    if let Some(sid) = item.sequence_id {
        let mut s = at;
        while s > 0 && queue[s - 1].sequence_id == Some(sid) {
            s -= 1;
        }
        let mut e = at + 1;
        while e < queue.len() && queue[e].sequence_id == Some(sid) {
            e += 1;
        }
        return Some((s, e));
    }
    if !matches!(item.kind, ItemKind::SequenceMarker | ItemKind::Spot | ItemKind::Jingle) {
        return None;
    }
    let mut s = at;
    while s > 0 && matches!(queue[s].kind, ItemKind::Spot | ItemKind::Jingle) {
        s -= 1;
    }
    if queue.get(s)?.kind != ItemKind::SequenceMarker {
        return None;
    }
    let mut e = s + 1;
    while e < queue.len() && matches!(queue[e].kind, ItemKind::Spot | ItemKind::Jingle) {
        e += 1;
    }
    Some((s, e))
}

/// Où est ffmpeg, et s'il marche. Sans chemin valable, c'est celui trouvé tout seul qui sert.
fn ffmpeg_box(ui: &mut Ui, path: &mut String, w: f32) {
    use crate::ffmpeg::{forget, given_ffmpeg, probe, resolve_ffmpeg, searching, Probe};
    heading(ui, t!("Encodeur ffmpeg"));
    ui.horizontal(|ui| {
        let hint = if cfg!(target_os = "macos") { "/opt/homebrew/bin/ffmpeg" } else { t!("Chemin de ffmpeg.exe") };
        let typing = field(ui, path, (w - 230.0).min(480.0), hint, false).has_focus();
        if path.trim().is_empty() && !typing {
            *path = resolve_ffmpeg("").unwrap_or_default();
        }
        {
            let go = push(ui, &tf!("{G_FOLDER}  Choisir..."));
            let mut d = crate::pick::new("ffmpeg");
            // Hors de Windows, un programme n'a pas d'extension : un filtre empêcherait de le choisir.
            if cfg!(windows) {
                d = d.add_filter("ffmpeg", &["exe"]);
            }
            let now = resolve_ffmpeg(path).filter(|_| go).and_then(|p| std::path::Path::new(&p).parent().map(|d| d.to_path_buf()));
            if let Some(dir) = now {
                d = d.set_directory(dir);
            }
            if let Some(f) = d.file(go) {
                forget();
                *path = f.to_string_lossy().to_string();
            }
        }
        if push(ui, &tf!("{G_SEARCH}  Chercher")) {
            forget();
            *path = crate::ffmpeg::find_ffmpeg().unwrap_or_default();
        }
    });
    if !path.trim().is_empty() && given_ffmpeg(path).is_none() {
        ui.colored_label(WARN(), t!("Il n'y a pas de ffmpeg à cet endroit."));
    }
    match resolve_ffmpeg(path) {
        Some(p) => match probe(&p) {
            Probe::Running => note(ui, &tf!("Essai de ffmpeg : {p}")),
            Probe::Works(v) => {
                ui.colored_label(OK(), tf!("{G_CHECK}  ffmpeg {v} fonctionne : {p}"));
                let codecs = crate::ffmpeg::Codecs::of(path);
                let lost: Vec<&str> = Codec::ALL.iter().filter(|c| codecs.error(**c).is_some()).map(|c| c.label()).collect();
                if !lost.is_empty() {
                    ui.colored_label(WARN(), tf!("Codecs absents de ce ffmpeg : {}", lost.join(", ")));
                    if cfg!(target_os = "macos") {
                        note(ui, t!("Pour les avoir tous, tapez dans le Terminal : brew install ffmpeg-full, puis cliquez sur « Chercher »."));
                    }
                }
            }
            Probe::Fails(e) => {
                ui.colored_label(BAD(), tf!("{G_WARNING}  ffmpeg est là mais ne démarre pas : {p}"));
                if !e.is_empty() {
                    small_label(ui, &e);
                }
                if cfg!(target_os = "macos") {
                    note(ui, t!("S'il vient d'un site Internet, macOS peut le bloquer : Réglages Système > Confidentialité et sécurité > « Ouvrir quand même », puis cliquez sur « Chercher ». Sinon, réinstallez-le dans le Terminal : brew reinstall ffmpeg"));
                }
            }
        },
        None if searching() => {
            note(ui, t!("Recherche de ffmpeg…"));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
        None => {
            ui.colored_label(BAD(), tf!("{G_WARNING}  ffmpeg introuvable : seul le WAV de la pige fonctionne"));
            if cfg!(target_os = "macos") {
                note(ui, t!("Tapez « which ffmpeg » dans le Terminal et collez ici le chemin affiché. Pas encore installé : brew install ffmpeg"));
            }
        }
    }
}

pub fn is_ad_queue_item(queue: &[PlaylistItem], at: usize) -> bool {
    queue.get(at).is_some_and(|it| it.kind == ItemKind::Spot || it.kind == ItemKind::SequenceMarker || it.sequence_id.is_some())
        || queue_sequence_bounds(queue, at).is_some()
}

pub fn days_label(days: &[bool]) -> String {
    if days.iter().all(|d| *d) {
        return t!("Tous les jours").into();
    }
    if days.len() == 7 && days[..5].iter().all(|d| *d) && !days[5] && !days[6] {
        return t!("Jours ouvrables").into();
    }
    days.iter().zip(DAYS_SHORT.iter()).filter(|(d, _)| **d).map(|(_, n)| tr(n)).collect::<Vec<_>>().join(" ")
}

pub fn hours_edit(ui: &mut Ui, hours: &mut Vec<bool>) {
    if hours.len() != 24 {
        *hours = vec![true; 24];
    }
    let w = ((ui.available_width() - 5.0 * 4.0) / 6.0).clamp(36.0, 56.0);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        for row in 0..4 {
            ui.horizontal(|ui| {
                for h in row * 6..row * 6 + 6 {
                    if chip(ui, &format!("{:02}h", h), hours[h], vec2(w, 26.0)) {
                        hours[h] = !hours[h];
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            for (l, v) in [(t!("Toutes"), true), (t!("Aucune"), false)] {
                if btn(ui, Look::Ghost, l, vec2(0.0, 26.0), true).clicked() {
                    hours.iter_mut().for_each(|h| *h = v);
                }
            }
        });
    });
}

pub fn combo_str(ui: &mut Ui, id: &str, value: &mut String, options: &[String], width: f32) {
    let label = |s: &String| if s.is_empty() { t!("N'importe").to_string() } else { s.clone() };
    egui::ComboBox::from_id_salt(id).selected_text(label(value)).width(width).truncate().show_ui(ui, |ui| {
        for o in options {
            ui.selectable_value(value, o.clone(), label(o));
        }
    });
}

/// Playlists et modèles proposés pour limiter un compte distant : modèle ou non, numéro, nom avec son horaire.
/// Réglage du certificat Let's Encrypt, son état, et ce qu'il faut savoir avant de le cocher.
fn trusted_cert(ui: &mut Ui, cfg: &mut crate::remote::RemoteCfg, local_ip: &str) {
    check(ui, &mut cfg.trusted_cert, t!("Certificat reconnu (Let's Encrypt) : le téléphone n'affiche plus d'avertissement"));
    ui.horizontal(|ui| {
        small_label(ui, t!("En cochant cette case, vous acceptez les conditions d'utilisation de Let's Encrypt."));
        ui.hyperlink_to(RichText::new(t!("Les lire")).font(reg(11.0)), crate::cert::TERMS);
    });
    let le = crate::cert::info();
    if cfg.trusted_cert {
        let when = |t: i64| chrono::DateTime::from_timestamp(t, 0).map(|d| d.with_timezone(&chrono::Local).format("%d/%m/%Y %H:%M").to_string()).unwrap_or_default();
        let state = |ui: &mut Ui, text: &str, c: egui::Color32| ui.add(egui::Label::new(RichText::new(text).font(bold(12.0)).color(c)).wrap());
        if !cfg.enabled {
            state(ui, t!("Activez d'abord le serveur de contrôle à distance."), CAUTION());
        } else if le.valid() {
            state(ui, &tf!("Certificat valable jusqu'au {}, renouvelé automatiquement", when(le.until)), OK());
        } else if le.busy || le.error.is_empty() {
            state(ui, t!("Demande du certificat en cours..."), CAUTION());
        }
        if cfg.enabled && !le.busy && !le.error.is_empty() {
            state(ui, &le.error, if le.valid() { CAUTION() } else { BAD() });
            ui.horizontal(|ui| {
                let now = crate::ntp::now().timestamp();
                if btn(ui, Look::Neutral, t!("Réessayer maintenant"), vec2(0.0, 28.0), le.again <= now).clicked() {
                    crate::cert::retry();
                }
                if le.next > now {
                    small_label(ui, &tf!("Prochain essai automatique : {}", when(le.next)));
                }
            });
        }
    }
    let port = cfg.port;
    egui::CollapsingHeader::new(RichText::new(t!("Comment ça marche, ce qu'il faut faire et les risques")).font(reg(12.5))).id_salt(("le_help", hints())).default_open(hints() && !cfg.trusted_cert).show(ui, |ui| {
        heading(ui, t!("Comment ça marche"));
        note(ui, t!("Let's Encrypt est un organisme gratuit, reconnu par tous les navigateurs. RT One lui demande un certificat pour votre adresse IP publique : ni inscription, ni clé à fournir. Let's Encrypt se connecte à cette adresse pour vérifier que RT One y répond."));
        note(ui, t!("Le certificat dure environ six jours. RT One le renouvelle tous les trois jours, et en demande un autre si votre adresse IP change."));
        ui.add_space(4.0);
        heading(ui, t!("Ce qu'il faut faire"));
        note(ui, &tf!("1. Dans votre box, donnez une adresse fixe à ce PC (en ce moment : {local_ip})."));
        note(ui, &tf!("2. Dans la box, redirigez le port extérieur 443 (TCP) vers {local_ip}, port {port}. Laissez cette redirection en place : chaque renouvellement en a besoin."));
        note(ui, t!("3. Autorisez RT One dans le pare-feu de ce PC."));
        note(ui, t!("4. Cochez la case, attendez que le certificat soit valable, puis ouvrez l'adresse « Application web » sur un téléphone en 4G ou 5G."));
        note(ui, t!("Impossible si votre fournisseur partage la même adresse IP entre plusieurs abonnés (courant en 4G, en 5G et avec certaines fibres), ou si le port 443 sert déjà à un autre appareil, comme un NAS ou un serveur web."));
        ui.add_space(4.0);
        heading(ui, t!("Les risques"));
        note(ui, t!("RT One devient joignable depuis tout Internet : des inconnus essaieront des mots de passe. Après dix refus, leur adresse est bloquée une minute, mais la vraie protection reste un jeton généré par RT One et un long mot de passe différent pour chaque utilisateur."));
        note(ui, t!("Let's Encrypt publie la liste de ses certificats : votre adresse IP y sera visible."));
        note(ui, t!("Si la redirection est retirée ou si Let's Encrypt est en panne, le certificat expire en quelques jours et l'avertissement revient. L'antenne n'est pas touchée."));
        note(ui, t!("Sur le Wi-Fi du studio, l'avertissement peut rester."));
        note(ui, t!("Pour tout arrêter : décochez la case et supprimez la redirection dans la box."));
    });
    let weak: Vec<&str> = cfg.users.iter().filter(|u| u.password.chars().count() < 10).map(|u| u.username.as_str()).collect();
    if cfg.trusted_cert && !weak.is_empty() {
        ui.colored_label(WARN(), tf!("Mot de passe trop court pour être exposé à Internet (moins de 10 caractères) : {}", weak.join(", ")));
    }
    if cfg.trusted_cert && !cfg.token.is_empty() && cfg.token.chars().count() < 16 {
        ui.colored_label(WARN(), t!("Jeton trop court pour être exposé à Internet : cliquez sur « Générer »."));
    }
    ui.add_space(6.0);
}

fn remote_lists(db: &Database) -> Vec<(bool, u64, String)> {
    let name = |p: &SavedPlaylist| match p.kind {
        PlaylistKind::Template => p.title.clone(),
        _ if p.start_date.trim().is_empty() => format!("{}  ·  {}", p.title, engine::fmt_hm(p.start_minute)),
        _ => format!("{}  ·  {} {}", p.title, crate::editors::fmt_date(p.start_date.trim()), engine::fmt_hm(p.start_minute)),
    };
    let kept = db.playlists.iter().filter(|p| matches!(p.kind, PlaylistKind::Scheduled | PlaylistKind::Template));
    let mut l: Vec<_> = kept.map(|p| (p.kind == PlaylistKind::Template, p.id, name(p))).collect();
    l.sort_by_cached_key(|x| (x.0, x.2.to_lowercase()));
    l
}

/// Liste déroulante à choix multiple des playlists et modèles qu'un compte distant peut modifier ; rien de coché : tous.
fn only_edit(ui: &mut Ui, lists: &[(bool, u64, String)], chosen: &mut Vec<u64>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(t!("Limiter la modification à")).font(bold(12.0)).color(SOFT()));
        let label = if chosen.is_empty() { t!("Toutes les playlists et tous les modèles").to_string() } else { tf!("{} choisi(s)", chosen.len()) };
        let names: Vec<&str> = lists.iter().filter(|l| chosen.contains(&l.1)).map(|l| l.2.as_str()).collect();
        let resp = ui.menu_button(RichText::new(format!("{label}   {G_DOWN}")).font(reg(12.0)).color(TEXT()), |ui| {
            ui.set_width(360.0);
            let key = ui.id().with("only_find");
            let mut find: String = ui.data(|d| d.get_temp(key)).unwrap_or_default();
            field(ui, &mut find, 344.0, t!("Rechercher"), false);
            ui.data_mut(|d| d.insert_temp(key, find.clone()));
            let mut all = chosen.is_empty();
            if check(ui, &mut all, t!("Toutes les playlists et tous les modèles")).clicked() {
                chosen.clear();
            }
            let find = crate::width::fold(find.trim());
            egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                for (template, head) in [(false, t!("Playlists")), (true, t!("Modèles"))] {
                    let mut shown = lists.iter().filter(|l| l.0 == template && crate::width::fold(&l.2).contains(&find)).peekable();
                    if shown.peek().is_none() {
                        continue;
                    }
                    ui.separator();
                    small_label(ui, head);
                    for (_, id, name) in shown {
                        let mut on = chosen.contains(id);
                        if check(ui, &mut on, name).clicked() {
                            if on {
                                chosen.push(*id);
                            } else {
                                chosen.retain(|x| x != id);
                            }
                        }
                    }
                }
            });
            // Archivées ou supprimées depuis : elles restent choisies, sinon le compte retrouverait l'accès à tout.
            let gone = chosen.len() - names.len().min(chosen.len());
            if gone > 0 {
                small_label(ui, &tf!("{gone} choisie(s) ne sont plus dans cette liste (archivées ou supprimées)"));
            }
        });
        let tip = t!("Vaut aussi pour la suppression. L'éditeur de playlist de RT Link n'affiche pas les autres ; celles que ce compte crée s'ajoutent à son choix.");
        resp.response.on_hover_text(if names.is_empty() { tip.to_string() } else { format!("{}\n\n{tip}", names.join("\n")) });
    });
}

impl App {
    pub fn show_windows(&mut self, ctx: &egui::Context) {
        self.insert_menu(ctx);
        self.overlay_menu(ctx);
        self.bed_menu(ctx);
        self.modify_menu(ctx);
        self.item_props_window(ctx);
        self.recorder_window(ctx);
        // L'enregistreur ouvert depuis le mix occupe la fenêtre de celui-ci.
        let mix_busy = self.w.rec_mix.as_ref().is_some_and(|m| m.nested());
        self.rec_mix_window(ctx);
        self.carts_window(ctx);
        self.generator_window(ctx);
        self.load_playlist_window(ctx);
        self.bulk_edit_window(ctx);
        self.csv_import_window(ctx);
        self.integrity_window(ctx);
        self.props_window(ctx);
        self.confirm_disable_window(ctx);
        self.pin_prompt_window(ctx);
        self.confirm_air_window(ctx);
        self.leave_window(ctx);
        self.confirm_delete_songs_window(ctx);
        self.dupes_window(ctx);
        self.confirm_cuert_window(ctx);
        self.confirm_delete_window(ctx);
        if !mix_busy {
            self.mix_editor_window(ctx);
        }
        self.rand_song_window(ctx);
        self.rand_jingle_window(ctx);
        self.pick_seq_window(ctx);
        self.pick_spot_window(ctx);
        self.pick_template_window(ctx);
        self.comment_window(ctx);
        self.delay_window(ctx);
        self.voice_window(ctx);
        self.pick_event_window(ctx);
        self.news_window(ctx);
        self.actions_window(ctx);
        self.audience_window(ctx);
        self.ai_window(ctx);
        self.swap_tick();
    }

    fn comment_window(&mut self, ctx: &egui::Context) {
        let Some(mut ed) = self.w.comment_edit.take() else { return };
        let mut open = true;
        let mut cancel = false;
        let mut save = false;
        let heading_txt = if ed.insert {
            self.put_title(t!("Insérer un commentaire"))
        } else {
            t!("Modifier le commentaire")
        };
        dialog(heading_txt, vec2(520.0, 290.0))
            .open(&mut open)
            .show(ctx, |ui| {
                hint(
                    ui,
                    t!("Indications affichées dans la playlist pour l'animateur. Ce bloc est ignoré par le moteur audio."),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .id_salt("comment_edit_scroll")
                    .max_height(155.0)
                    .show(ui, |ui| {
                        let te = egui::TextEdit::multiline(&mut ed.text)
                            .desired_width(f32::INFINITY)
                            .desired_rows(7)
                            .hint_text(t!("Saisissez votre note, rappel, consigne d'antenne, téléphone auditeur…"));
                        ui.add(te);
                    });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if btn(ui, Look::Primary, &tf!("{G_CHECK}  Enregistrer"), vec2(0.0, 34.0), true).clicked() {
                            save = true;
                        }
                        if btn(ui, Look::Ghost, t!("Annuler"), vec2(0.0, 34.0), true).clicked() {
                            cancel = true;
                        }
                    });
                });
            });
        if cancel {
            open = false;
        }
        if save {
            let text = ed.text.trim().to_string();
            if ed.insert {
                let item = PlaylistItem {
                    kind: ItemKind::Comment,
                    title: text,
                    marks: Marks { end: 0.0, ..Default::default() },
                    ..Default::default()
                };
                self.put_item(ed.at, ed.to_editor, item);
            } else if ed.to_editor {
                if let Some(it) = self.w.ple.edit.items.get_mut(ed.at) {
                    it.title = text;
                }
            } else if let Some(it) = self.db.queue.get_mut(ed.at) {
                it.title = text;
            }
        } else if open {
            self.w.comment_edit = Some(ed);
        }
    }

    fn delay_window(&mut self, ctx: &egui::Context) {
        let Some((at, to_editor, mut secs)) = self.w.delay.take() else { return };
        let (mut open, mut ok, mut cancel) = (true, false, false);
        dialog(self.put_title(t!("Insérer un délai")), vec2(400.0, 190.0)).open(&mut open).show(ctx, |ui| {
            ui.set_width(368.0);
            form(ui, t!("Durée du silence"), |ui| ui.add_sized(vec2(110.0, 28.0), egui::DragValue::new(&mut secs).range(0.0..=36000.0).speed(0.5).suffix(" s")));
            note(ui, delay_note(secs));
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ok = btn(ui, Look::Primary, self.put_label(), vec2(110.0, 34.0), true).clicked();
                cancel = btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 34.0), true).clicked();
            });
        });
        if ok {
            self.put_item(at, to_editor, PlaylistItem { kind: ItemKind::Delay, title: "DELAY".into(), marks: Marks { end: secs, ..Default::default() }, ..Default::default() });
        } else if open && !cancel {
            self.w.delay = Some((at, to_editor, secs));
        } else {
            self.w.insert_ad_slot = None;
        }
    }

    fn pick_seq_window(&mut self, ctx: &egui::Context) {
        let Some((at, to_editor)) = self.w.pick_seq else { return };
        let mut open = true;
        let mut chosen: Option<Sequence> = None;
        let seqs: Vec<Sequence> = self.db.sequences.clone();
        let today_date = crate::ntp::now().date_naive();

        if !self.w.pick_seq_sel.is_some_and(|id| seqs.iter().any(|s| s.id == id)) {
            self.w.pick_seq_sel = self.db.next_sequence();
        }
        dialog(self.put_title(t!("Insérer une publicité")), vec2(860.0, 500.0))
            .id(egui::Id::new("pick_seq_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(828.0);
                hint(ui, t!("Choisissez la séquence publicitaire à insérer : son contenu s'affiche à droite."));
                ui.add_space(6.0);
                // Jour et heure du passage : dans une playlist, ceux de la séquence ; à l'antenne, maintenant.
                let content = |seq: &Sequence| {
                    let (date, hour) = if to_editor {
                        (self.db.sequence_ref_date(seq, &self.w.ple.edit, today_date), seq.time as usize / 3600)
                    } else {
                        (today_date, crate::ntp::now().hour() as usize)
                    };
                    (date, self.db.sequence_content(seq, date, hour))
                };
                let mut sel = self.w.pick_seq_sel;
                let pass = ui.ctx().cumulative_pass_nr();
                let last: u64 = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default(egui::Id::new("pick_seq_seen")), pass));
                let first = pass > last + 1;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    ui.allocate_ui_with_layout(vec2(380.0, 380.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        egui::ScrollArea::vertical().id_salt("pick_seq_scroll").auto_shrink([false, false]).show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            if seqs.is_empty() {
                                note(ui, t!("Aucune séquence publicitaire configurée."));
                            }
                            for seq in &seqs {
                                let (date, lines) = content(seq);
                                let (n, secs) = crate::ads_content::totals(&lines);
                                let sub = tf!(
                                    "{} spot(s) · {} ({}){}",
                                    n,
                                    dur(secs),
                                    fmt_date(&crate::ads::day_key(date)),
                                    if seq.enabled { "" } else { t!(" · désactivée") }
                                );
                                let resp = widgets::list_row(
                                    ui,
                                    ui.id().with(("pseq", seq.id)),
                                    sel == Some(seq.id),
                                    Some((widgets::glyph(Icon::Spot), WARN())),
                                    ("", &seq.title),
                                    &sub,
                                    &fmt_hms(seq.time as i64),
                                );
                                // À l'ouverture, la séquence déjà choisie est sous les yeux.
                                if first && sel == Some(seq.id) {
                                    resp.scroll_to_me(Some(egui::Align::Center));
                                }
                                if resp.clicked() {
                                    sel = Some(seq.id);
                                }
                                if resp.double_clicked() {
                                    chosen = Some(seq.clone());
                                }
                            }
                        });
                    });
                    ui.allocate_ui_with_layout(vec2(434.0, 380.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.vertical(|ui| {
                            let Some(seq) = seqs.iter().find(|s| Some(s.id) == sel) else { return };
                            let (_, lines) = content(seq);
                            let (n, secs) = crate::ads_content::totals(&lines);
                            ui.label(RichText::new(format!("{}  {}", fmt_hms(seq.time as i64), seq.title)).font(bold(13.0)).color(TEXT()));
                            small_label(ui, &tf!("{} publicité(s)  ·  {} au total", n, fmt_hms(secs.round() as i64)));
                            ui.add_space(4.0);
                            if n == 0 {
                                note(ui, t!("Aucune publicité ne passe dans cette plage ce jour-là."));
                            }
                            if !lines.is_empty() {
                                crate::ads_content::table(ui, "pick_seq_content", &lines, seq.time, true, |_| false);
                            }
                        });
                    });
                });
                self.w.pick_seq_sel = sel;
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if btn(ui, Look::Primary, self.put_label(), vec2(110.0, 32.0), sel.is_some()).clicked() {
                            chosen = seqs.iter().find(|s| Some(s.id) == sel).cloned();
                        }
                        if btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 32.0), true).clicked() {
                            self.w.pick_seq = None;
                        }
                    });
                });
            });

        if let Some(seq) = chosen {
            self.put_sequence(at, to_editor, &seq);
            self.w.pick_seq = None;
        } else if !open {
            self.w.pick_seq = None;
        }
    }

    /// Met une séquence dans l'éditeur, sur une seule ligne, ou à l'antenne avec ses publicités du moment.
    fn put_sequence(&mut self, at: usize, to_editor: bool, seq: &Sequence) {
        if !to_editor && self.queue_locked() {
            return;
        }
        let items = if to_editor {
            let title = format!("{} {}", fmt_hms(seq.time as i64), seq.title);
            vec![PlaylistItem { uid: self.db.new_id(), kind: ItemKind::SequenceMarker, title, sequence_id: Some(seq.id), ..Default::default() }]
        } else {
            let now = crate::ntp::now();
            let wd = chrono::Datelike::weekday(&now).num_days_from_monday() as usize;
            self.engine.build_sequence_items(&mut self.db, seq, &now.format("%Y-%m-%d").to_string(), now.hour() as usize, wd)
        };
        if self.w.swap.is_some() {
            self.swap_done(items);
            return;
        }
        let list = if to_editor { &mut self.w.ple.edit.items } else { &mut self.db.queue };
        let pos = at.min(list.len());
        list.splice(pos..pos, items);
        *(if to_editor { &mut self.w.ple.sel } else { &mut self.sel }) = Some(pos);
        self.status = tf!("Publicité « {} » insérée", seq.title);
    }

    /// Ce que fait un événement, en actions de playlist. Vide : rien qui puisse se mettre dans une playlist.
    fn event_commands(&self, a: &EventAction) -> Vec<Command> {
        let one = match a {
            EventAction::Run(list) => return list.clone(),
            EventAction::LoadPlaylist { id: pid, .. } | EventAction::LoadTemplate { id: pid, .. } => {
                self.db.playlists.iter().find(|p| p.id == *pid).map(|p| Command::LoadPlaylist(p.title.clone()))
            }
            EventAction::DatedFile(w) => Some(Command::DatedFile { what: w.clone(), file: String::new(), want: String::new(), secs: 0, by: 0 }),
            EventAction::LoadNews(id) => self.db.news_row(*id).and_then(|i| i.command),
            EventAction::StartAutomation => Some(Command::StartAutomation),
            EventAction::StopAutomation => Some(Command::StopAutomation),
            EventAction::StartRecorder(r) => Some(Command::StartRec(r.clone())),
            EventAction::StopRecorder(r) => Some(Command::StopRec(r.clone())),
            EventAction::ClearQueue => Some(Command::ClearQueue),
            EventAction::SetEncoder { index, enabled } => Some(Command::Encoder { index: *index, name: index.map_or(String::new(), |i| tf!("Encodeur {}", i + 1)), on: *enabled }),
            EventAction::SetEnabled { target: ToggleTarget::Playlist, id, enabled } => {
                self.db.playlists.iter().find(|p| p.id == *id).map(|p| Command::Playlist { id: *id, name: p.title.clone(), on: *enabled })
            }
            EventAction::SetEnabled { target: ToggleTarget::Sequence, id: 0, enabled } => Some(if *enabled { Command::EnableSequences } else { Command::DisableSequences }),
            EventAction::LaunchProgram { path, args } => Some(Command::Launch { path: path.clone(), args: args.clone() }),
            _ => None,
        };
        one.into_iter().collect()
    }

    fn pick_event_window(&mut self, ctx: &egui::Context) {
        let Some((at, to_editor)) = self.w.pick_event else { return };
        let mut open = true;
        let mut chosen: Option<Event> = None;
        let evs: Vec<Event> = self.db.events.iter().filter(|e| matches!(e.action, EventAction::PlayFile(_) | EventAction::LoadSequence(_)) || !self.event_commands(&e.action).is_empty()).cloned().collect();

        dialog(t!("Insérer un événement"), vec2(480.0, 440.0))
            .id(egui::Id::new("pick_event_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(448.0);
                hint(ui, t!("Choisissez l'événement à insérer."));
                ui.add_space(6.0);
                egui::ScrollArea::vertical().id_salt("pick_event_scroll").max_height(320.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    if evs.is_empty() {
                        note(ui, t!("Aucun événement configuré."));
                    }
                    for ev in &evs {
                        let sub = format!("{}{}", ev.action.label(), if ev.enabled { "" } else { t!(" · désactivé") });
                        let t_lbl = fmt_at(ev.hourly, ev.time);
                        let resp = widgets::list_row(
                            ui,
                            ui.id().with(("pevt", ev.id)),
                            false,
                            Some((widgets::glyph(Icon::Event), K_EVENT())),
                            ("", &ev.full_name()),
                            &sub,
                            &t_lbl,
                        );
                        if resp.clicked() {
                            chosen = Some(ev.clone());
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 32.0), true).clicked() {
                            self.w.pick_event = None;
                        }
                    });
                });
            });

        if let Some(ev) = chosen {
            let item = match &ev.action {
                EventAction::PlayFile(p) => {
                    let dur = crate::audio::quick_duration(p).unwrap_or(10.0);
                    PlaylistItem {
                        uid: self.db.new_id(),
                        kind: ItemKind::File,
                        title: ev.name.clone(),
                        path: p.clone(),
                        event: true,
                        note: t!("Événement").into(),
                        marks: Marks { end: dur, ..Default::default() },
                        ..Default::default()
                    }
                }
                EventAction::LoadSequence(id) => {
                    self.w.pick_event = None;
                    if let Some(seq) = self.db.sequences.iter().find(|s| s.id == *id).cloned() {
                        self.put_sequence(at, to_editor, &seq);
                    }
                    return;
                }
                other => {
                    let mut all = self.event_commands(other);
                    PlaylistItem {
                        uid: self.db.new_id(),
                        kind: ItemKind::Command,
                        title: ev.name.clone(),
                        command: (!all.is_empty()).then(|| all.remove(0)),
                        on_start: all,
                        note: other.label(),
                        marks: Marks { end: 0.0, ..Default::default() },
                        ..Default::default()
                    }
                }
            };
            if !self.lock_says(self.target_key(to_editor)) || (!to_editor && self.queue_locked()) {
                self.w.pick_event = None;
                return;
            }
            if to_editor {
                let pos = at.min(self.w.ple.edit.items.len());
                self.w.ple.edit.items.insert(pos, item);
                self.w.ple.sel = Some(pos);
            } else {
                self.put_in_queue(at, item);
            }
            self.status = tf!("Événement « {} » inséré", ev.name);
            self.w.pick_event = None;
        } else if !open {
            self.w.pick_event = None;
        }
    }

    /// Tire au sort un créneau aléatoire pour la ligne `at` de la playlist à l'antenne.
    fn resolve_on_air(&self, item: PlaylistItem, at: usize) -> PlaylistItem {
        let now = crate::ntp::now().timestamp() + self.engine.time_to_next() as i64;
        let (queued, times) = engine::planned_plays(&self.db, &self.db.queue, now);
        let start = times[at.min(times.len() - 1)];
        let mut played = engine::plays_on_air(&self.db, start);
        played.extend(queued);
        engine::resolve_items(&self.db, &mut Rng::seeded(), vec![item.clone()], start, played, false).pop().unwrap_or(item)
    }

    fn rand_song_window(&mut self, ctx: &egui::Context) {
        let Some((at, to_editor, mut rule)) = self.w.rand_song.take() else { return };
        let styles = all_styles(&self.db);
        let languages = all_languages(&self.db);
        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;

        let slots = self.w.rand_song_edit.clone();
        let editing = !slots.is_empty();
        let dlg_title = match slots.len() {
            0 => t!("Chanson aléatoire").to_string(),
            1 => t!("Modifier la chanson aléatoire").to_string(),
            n => tf!("Modifier {n} chansons aléatoires"),
        };
        let ok_label = if editing { t!("Enregistrer") } else { t!("Insérer") };
        dialog(&dlg_title, vec2(crate::random_rule::WIDTH, 560.0))
            .id(egui::Id::new("rand_song_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                let songs = || self.db.songs.iter().map(|s| s.traits());
                let n = crate::random_rule::edit(ui, &mut rule, &styles, &languages, if to_editor { self.w.ple.editing_id.unwrap_or(1) } else { 0 }, |r| {
                    // À l'antenne, la chanson n'est insérée qu'une fois : la file ne dit rien de la suite.
                    let around = if to_editor { self.db.around(&self.w.ple.edit, &slots) } else { Default::default() };
                    crate::random_rule::Count { every: crate::random_rule::every(r, &around, songs()), ..crate::random_rule::count(r, songs()) }
                });
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    if btn(ui, Look::Ghost, t!("Rétablir par défaut"), vec2(0.0, 34.0), true)
                        .on_hover_text(t!("Efface tous les critères et remet les valeurs par défaut"))
                        .clicked()
                    {
                        rule = RandomRule::default();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        confirm = btn(ui, Look::Primary, ok_label, vec2(110.0, 34.0), n.found > 0 || !to_editor || editing).clicked();
                        cancel = btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 34.0), true).clicked();
                    });
                });
            });

        if confirm {
            self.w.last_rand_song = rule.clone();
            self.w.rand_song_edit.clear();
            if editing {
                for i in slots {
                    let Some(it) = self.w.ple.edit.items.get_mut(i).filter(|it| it.kind == ItemKind::Song && it.rule.is_some()) else { continue };
                    // D'autres critères : la chanson déjà choisie ne vaut plus, le créneau est à élaborer.
                    if it.rule.as_ref() != Some(&rule) {
                        it.undraw();
                    }
                    it.note = rule.describe(ItemKind::Song);
                    it.rule = Some(rule.clone());
                }
            } else {
                let mut item = PlaylistItem::random_song(rule);
                if !to_editor {
                    // À l'antenne : on élabore immédiatement en respectant les règles de rotation normales
                    item = self.resolve_on_air(item, at);
                }
                let prev = self.w.insert_to_editor;
                self.w.insert_to_editor = to_editor;
                self.insert_item(at, item);
                self.w.insert_to_editor = prev;
            }
        } else if open && !cancel {
            self.w.rand_song = Some((at, to_editor, rule));
        } else {
            self.w.rand_song_edit.clear();
            self.w.insert_ad_slot = None;
        }
    }

    fn rand_jingle_window(&mut self, ctx: &egui::Context) {
        let Some((at, to_editor, mut rule)) = self.w.rand_jingle.take() else { return };
        let families = dedup_ci(self.db.jingles.iter().map(|j| j.family.clone()));
        let groups = dedup_ci(self.db.jingles.iter().map(|j| j.group.clone()));
        let slots = self.w.rand_jingle_edit.clone();
        let editing = !slots.is_empty();
        let (mut open, mut confirm, mut cancel) = (true, false, false);
        let dlg_title = match slots.len() {
            0 => t!("Jingle / Habillage aléatoire").to_string(),
            1 => t!("Modifier le jingle / habillage aléatoire").to_string(),
            n => tf!("Modifier {n} jingles / habillages"),
        };

        dialog(&dlg_title, vec2(crate::random_rule::WIDTH, 420.0))
            .id(egui::Id::new("rand_jingle_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                // Un jingle précis, choisi à la main, est remplacé lui aussi : on le dit avant.
                let fixed = slots.iter().filter(|i| self.w.ple.edit.items.get(**i).is_some_and(|it| !it.undecided())).count();
                if fixed > 0 {
                    note(ui, &tf!("{fixed} jingle(s) déjà choisi(s) sera(ont) remplacé(s) par un tirage au sort."));
                }
                let jingles = &self.db.jingles;
                let found = crate::random_rule::edit_jingle(ui, &mut rule, &families, &groups, |r| {
                    let on = || jingles.iter().filter(|j| j.enabled);
                    let fits = || on().filter(|j| r.accepts_jingle(&j.family, &j.group));
                    (fits().count(), on().count(), fits().filter(|j| j.limited()).count())
                });
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    right(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        confirm = btn(ui, Look::Primary, if editing { t!("Enregistrer") } else { t!("Insérer") }, vec2(110.0, 34.0), found > 0).clicked();
                        cancel = btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 34.0), true).clicked();
                    });
                });
            });

        if confirm && editing {
            self.w.rand_jingle_edit.clear();
            for i in slots {
                if let Some(it) = self.w.ple.edit.items.get_mut(i).filter(|it| it.kind == ItemKind::Jingle) {
                    it.to_random_jingle(rule.clone());
                }
            }
        } else if confirm {
            let mut item = PlaylistItem::random_jingle(rule);
            if !to_editor {
                // À l'antenne : on tire immédiatement un vrai jingle / habillage au sort
                item = self.resolve_on_air(item, at);
            }
            let prev = self.w.insert_to_editor;
            self.w.insert_to_editor = to_editor;
            self.insert_item(at, item);
            self.w.insert_to_editor = prev;
        } else if open && !cancel {
            self.w.rand_jingle = Some((at, to_editor, rule));
        } else {
            self.w.rand_jingle_edit.clear();
            self.w.insert_ad_slot = None;
        }
    }

    pub fn ask_delete(&mut self, target: DeleteTarget, title: impl Into<String>, message: impl Into<String>) {
        self.w.confirm_delete = Some(ConfirmDeleteDlg {
            target,
            title: title.into(),
            message: message.into(),
        });
    }

    fn delete_key(&self, target: &DeleteTarget) -> crate::lock::Key {
        let (ids, f): (_, fn(&LockCfg) -> Perm) = match target {
            DeleteTarget::Jingles(ids) => (ids, |l| l.jingles),
            DeleteTarget::Events(ids) => (ids, |l| l.events),
            DeleteTarget::Streams(ids) => (ids, |l| l.streams),
            DeleteTarget::Bin(ids) | DeleteTarget::Playlists(ids) => (ids, |l| l.playlists),
            DeleteTarget::Downloads(ids) | DeleteTarget::Recordings(ids) => (ids, |l| l.recordings),
        };
        self.can_on_all(ids.iter().copied(), f).delete
    }

    pub fn confirm_delete_window(&mut self, ctx: &egui::Context) {
        let Some(dlg) = self.w.confirm_delete.take() else { return };
        let mut open = true;
        let mut cancel = false;
        let mut confirm = false;
        dialog(&dlg.title, vec2(440.0, 180.0))
            .id(egui::Id::new("confirm_delete_generic_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(408.0);
                note(ui, &dlg.message);
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if btn(ui, Look::Neutral, t!("Annuler"), vec2(110.0, 34.0), true).clicked() {
                        cancel = true;
                    }
                    right(ui, |ui| {
                        if btn(ui, Look::Danger, t!("Supprimer"), vec2(110.0, 34.0), true).clicked() {
                            confirm = true;
                        }
                    });
                });
            });
        if confirm && self.lock_says(self.delete_key(&dlg.target)) {
            match dlg.target {
                DeleteTarget::Jingles(ids) => {
                    let del: std::collections::HashSet<u64> = ids.into_iter().collect();
                    self.w.jingle.preview.stop();
                    self.db.jingles.retain(|j| !del.contains(&j.id));
                    self.w.jingle.selected_ids.retain(|id| !del.contains(id));
                    if self.w.jingle.selected.is_some_and(|id| del.contains(&id)) {
                        self.w.jingle.selected = None;
                    }
                    self.save();
                }
                DeleteTarget::Events(ids) => {
                    let del: std::collections::HashSet<u64> = ids.into_iter().collect();
                    self.db.events.retain(|e| !del.contains(&e.id));
                    self.w.ev.selected.retain(|id| !del.contains(id));
                    if self.w.ev.sel.is_some_and(|id| del.contains(&id)) {
                        self.w.ev.sel = None;
                    }
                    self.save();
                }
                DeleteTarget::Streams(ids) => {
                    let del: std::collections::HashSet<u64> = ids.into_iter().collect();
                    self.w.stream_live = None;
                    self.db.ext_streams.retain(|s| !del.contains(&s.id));
                    self.w.stream.selected_ids.retain(|id| !del.contains(id));
                    if self.w.stream.selected.is_some_and(|id| del.contains(&id)) {
                        self.w.stream.selected = None;
                    }
                    self.save();
                }
                DeleteTarget::Downloads(ids) => ids.into_iter().for_each(|id| self.drop_download(id)),
                DeleteTarget::Recordings(ids) => self.drop_recordings(&ids),
                DeleteTarget::Bin(ids) => {
                    let n = self.drop_binned(&ids);
                    self.status = tf!("{n} playlist(s) supprimée(s) de la corbeille");
                    self.save();
                }
                DeleteTarget::Playlists(ids) => {
                    if let [id] = ids[..] {
                        let uses = self.db.template_uses(id);
                        if uses > 0 {
                            self.status = tf!("Modèle supprimé, mais encore intégré dans {uses} liste(s) : sa ligne y sera ignorée");
                        }
                    } else {
                        let n = ids.len();
                        self.status = tf!("{n} playlists supprimées");
                    }
                    self.db.playlists.retain(|p| !ids.contains(&p.id));
                    if self.w.ple.editing_id.is_some_and(|id| ids.contains(&id)) {
                        self.w.ple.blank();
                    }
                    self.save();
                }
            }
        } else if !confirm && !cancel && open {
            self.w.confirm_delete = Some(dlg);
        }
    }

    fn confirm_disable_window(&mut self, ctx: &egui::Context) {
        let Some(kind) = self.w.confirm_disable else { return };
        let (title, body, done_msg) = match kind {
            CriticalToggle::Playlists => (
                t!("Désactiver les playlists programmées ?"),
                t!("Les playlists ne seront plus chargées automatiquement à leur heure programmée.\n\nVoulez-vous vraiment désactiver cette fonction critique ?"),
                t!("Chargement automatique des playlists désactivé"),
            ),
            CriticalToggle::Ads => (
                t!("Désactiver la publicité ?"),
                t!("Les séquences publicitaires programmées ne seront plus chargées automatiquement.\n\nVoulez-vous vraiment désactiver cette fonction critique ?"),
                t!("Chargement automatique de la publicité désactivé"),
            ),
            CriticalToggle::Events => (
                t!("Désactiver les événements ?"),
                t!("Les événements programmés ne seront plus déclenchés automatiquement.\n\nVoulez-vous vraiment désactiver cette fonction critique ?"),
                t!("Chargement automatique des événements désactivé"),
            ),
            CriticalToggle::ClearQueue => (
                t!("Vider la playlist à l'antenne ?"),
                t!("Tous les éléments en attente à l'antenne seront retirés. « Rétablir », en bas de la liste, les remettra si besoin.\n\nVoulez-vous vraiment vider la playlist ?"),
                t!("Playlist à l'antenne vidée"),
            ),
            CriticalToggle::TimeStretch => (
                t!("Désactiver le time stretch ?"),
                t!("Le calcul automatique de la vitesse pour finir à l'heure sera arrêté.\n\nVoulez-vous vraiment désactiver le time stretch ?"),
                t!("Time stretch arrêté"),
            ),
        };
        let mut open = true;
        let mut action = None;
        let dlg_title = if kind == CriticalToggle::ClearQueue { t!("Confirmer la suppression") } else { t!("Confirmer la désactivation") };
        let ok_label = if kind == CriticalToggle::ClearQueue { t!("Vider") } else { t!("Désactiver") };
        dialog(dlg_title, vec2(440.0, 180.0))
            .id(egui::Id::new("confirm_disable"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(G_WARNING).font(icons(22.0)).color(WARN()));
                    ui.label(RichText::new(title).font(bold(14.5)).color(TEXT()));
                });
                ui.label(RichText::new(body).font(reg(13.0)).color(SOFT()));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if btn(ui, Look::Danger, ok_label, vec2(120.0, 34.0), true).clicked() {
                            action = Some(true);
                        }
                        if btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 34.0), true).clicked() {
                            action = Some(false);
                        }
                    });
                });
            });
        match action {
            Some(true) => {
                let mut done = done_msg.to_string();
                match kind {
                    CriticalToggle::Playlists => self.db.settings.playlists_enabled = false,
                    CriticalToggle::Ads => self.db.settings.sequences_enabled = false,
                    CriticalToggle::Events => self.db.settings.events_enabled = false,
                    CriticalToggle::ClearQueue => {
                        done = self.clear_queue();
                    }
                    CriticalToggle::TimeStretch => {
                        self.engine.stretch = None;
                        crate::logger::log("STRETCH", "Arrêté à la main");
                    }
                }
                self.status = done;
                self.save();
                self.w.confirm_disable = None;
            }
            Some(false) => self.w.confirm_disable = None,
            None if !open => self.w.confirm_disable = None,
            None => {}
        }
    }

    pub(crate) fn insert_item(&mut self, at: usize, mut item: PlaylistItem) {
        let on_air = self.w.insert_ad_slot.is_none() && !self.w.insert_to_editor;
        if !self.lock_says(self.target_key(self.w.insert_to_editor)) || (on_air && self.queue_locked()) {
            self.w.insert_ad_slot = None;
            return;
        }
        item.uid = self.db.new_id();
        self.db.apply_bed_preset(&mut item);
        if let Some(slot) = self.w.insert_ad_slot.take() {
            let pkg = self.db.active_packaging_mut(self.w.spot.sel_packaging);
            let list = match slot {
                0 => &mut pkg.before,
                1 => &mut pkg.between,
                _ => &mut pkg.after,
            };
            let pos = at.min(list.len());
            let title = item.title.clone();
            list.insert(pos, item);
            let news = self.dresses_news();
            let label = match slot {
                0 if news => t!("intro de l'agenda"),
                1 if news => t!("entre deux infos"),
                _ if news => t!("outro de l'agenda"),
                0 => t!("avant les pubs"),
                1 => t!("entre chaque pub"),
                _ => t!("après les pubs"),
            };
            self.status = tf!("Habillage ajouté ({label}) : {title}");
            return;
        }
        if self.w.insert_to_editor {
            let at = at.min(self.w.ple.edit.items.len());
            self.w.ple.edit.items.insert(at, item);
            self.w.ple.sel = Some(at);
        } else {
            if item.kind == ItemKind::Template {
                let at = self.engine.free_place(&self.db.queue, at);
                self.engine.insert_template(&mut self.db, at, &item);
                self.sel = Some(at);
            } else {
                self.put_in_queue(at, item);
            }
        }
    }

    // ------------------------------------------------------------ Insérer
    fn insert_target(&self, to_editor: bool) -> &'static str {
        match self.w.insert_ad_slot {
            Some(0) if self.dresses_news() => t!("intro de l'agenda"),
            Some(1) if self.dresses_news() => t!("entre deux infos"),
            Some(_) if self.dresses_news() => t!("outro de l'agenda"),
            Some(0) => t!("habillage avant pub"),
            Some(1) => t!("habillage entre pubs"),
            Some(_) => t!("habillage après pub"),
            None if to_editor => t!("contenu"),
            None => t!("playlist"),
        }
    }

    /// Ce qui se superpose au fond sonore : une chanson, un jingle ou un fichier.
    fn overlay_menu(&mut self, ctx: &egui::Context) {
        let Some((at, to_editor)) = self.w.overlay_at else { return };
        let items = [Some((0, t!("Chanson"), Icon::Note)), Some((1, t!("Jingle / Habillage"), Icon::Cart)), Some((2, t!("Fichier audio externe"), Icon::File))];
        let title = tf!("Superposition  ·  position {}", at + 1);
        let (pick, closed) = popup_list(ctx, "overlay", &title, &items, &[], &[]);
        if pick.is_some() || closed {
            self.w.overlay_at = None;
        }
        match pick {
            Some(2) => self.insert_overlay_files(at, to_editor),
            Some(k) => {
                // `show` oublie l'insertion en cours quand on quitte une liste.
                let slot = self.w.insert_ad_slot;
                self.show(if k == 0 { View::Songs } else { View::Jingles });
                self.w.insert_ad_slot = slot;
                self.w.library_insert_at = Some(at);
                self.w.library_replace = self.w.swap.is_some();
                self.w.library_over = true;
                self.w.insert_to_editor = to_editor;
            }
            None if closed => self.w.insert_ad_slot = None,
            None => {}
        }
    }

    fn insert_overlay_files(&mut self, at: usize, to_editor: bool) {
        self.pick_files_for(at, to_editor, ItemKind::Overlay, true);
    }

    /// Demande un ou plusieurs fichiers, puis les insère à cet endroit, ou à la place de la ligne à remplacer.
    fn pick_files_for(&mut self, at: usize, to_editor: bool, kind: ItemKind, several: bool) {
        use crate::pick::Kind;
        let (spot, swap) = (self.spot(at, to_editor), self.w.swap.take());
        self.w.insert_ad_slot = None;
        let how = if several && swap.is_none() { Kind::Files } else { Kind::File };
        self.pick(crate::pick::audio(crate::follow::PICK), how, move |app, v| {
            if v.is_empty() {
                return;
            }
            let items: Vec<_> = v.iter().map(|p| crate::swap::file_item(kind, p, if kind == ItemKind::Bed { 60.0 } else { 10.0 })).collect();
            if swap.is_some() {
                let other = std::mem::replace(&mut app.w.swap, swap);
                app.swap_done(items);
                app.w.swap = other;
            } else {
                app.insert_spot(&spot, items);
            }
        });
    }

    /// Ce qui sert de fond sonore : une chanson, un jingle ou un fichier externe.
    fn bed_menu(&mut self, ctx: &egui::Context) {
        let Some((at, to_editor)) = self.w.bed_at else { return };
        let items = [Some((0, t!("Chanson"), Icon::Note)), Some((1, t!("Jingle / Habillage"), Icon::Cart)), Some((2, t!("Fichier audio externe"), Icon::File))];
        let title = tf!("Fond sonore  ·  position {}", at + 1);
        let (pick, closed) = popup_list(ctx, "bed_pick", &title, &items, &[], &[]);
        if pick.is_some() || closed {
            self.w.bed_at = None;
        }
        match pick {
            Some(2) => self.insert_bed_file(at, to_editor),
            Some(k) => {
                // `show` oublie l'insertion en cours quand on quitte une liste.
                let slot = self.w.insert_ad_slot;
                self.show(if k == 0 { View::Songs } else { View::Jingles });
                self.w.insert_ad_slot = slot;
                self.w.library_insert_at = Some(at);
                self.w.library_replace = self.w.swap.is_some();
                self.w.library_bed = true;
                self.w.insert_to_editor = to_editor;
            }
            None if closed => self.w.insert_ad_slot = None,
            None => {}
        }
    }

    fn insert_bed_file(&mut self, at: usize, to_editor: bool) {
        self.pick_files_for(at, to_editor, ItemKind::Bed, false);
    }

    fn insert_menu(&mut self, ctx: &egui::Context) {
        let Some(at) = self.w.insert_at else { return };
        let target = self.insert_target(self.w.insert_to_editor);
        let items = [
            Some((15, t!("Enregistreur"), Icon::Record)),
            Some((21, t!("Voice Track"), Icon::Mic)),
            None,
            Some((0, t!("Chanson"), Icon::Note)),
            Some((1, t!("Chanson aléatoire"), Icon::Shuffle)),
            Some((2, t!("Fichier audio externe"), Icon::File)),
            Some((14, t!("Jingle / Habillage"), Icon::Cart)),
            Some((18, t!("Stream externe"), Icon::Stream)),
            Some((8, t!("Fond sonore"), Icon::Bed)),
            Some((22, t!("Superposition"), Icon::Overlay)),
            None,
            Some((19, t!("Modèle"), Icon::LoadList)),
            Some((13, t!("Séquence pub"), Icon::Spot)),
            Some((23, t!("Agenda / News"), Icon::News)),
            Some((11, t!("Événement"), Icon::Event)),
            Some((9, t!("Délai"), Icon::Delay)),
            Some((17, t!("Action"), Icon::Command)),
            Some((20, t!("Commentaire"), Icon::EditList)),
        ];
        let (pick, closed) = popup_list(ctx, "insert", &tf!("Insérer  ·  {target}, position {}", at + 1), &items, if self.w.insert_ad_slot.is_some() { &[21, 23] } else { &[] }, &[8, 22]);
        if closed || pick.is_some() {
            self.w.insert_at = None;
        }
        if let Some(i) = pick {
            let to_ed = self.w.insert_to_editor;
            self.insert_action(i, at, to_ed);
            if i != 0 && i != 18 {
                self.w.insert_to_editor = false;
            }
        } else if closed {
            self.w.insert_to_editor = false;
            self.w.insert_ad_slot = None;
        }
    }

    fn insert_action(&mut self, i: usize, at: usize, to_editor: bool) {
        self.w.swap = None;
        match i {
            0 => {
                self.w.library_insert_at = Some(at);
                self.show(View::Songs);
            }
            1 => {
                self.w.rand_song_edit.clear();
                self.w.rand_song = Some((at, to_editor, self.w.last_rand_song.clone()));
            }
            2 => self.pick_files_for(at, to_editor, ItemKind::File, true),
            6 => self.w.load_playlist = true,
            8 => self.w.bed_at = Some((at, to_editor)),
            22 => self.w.overlay_at = Some((at, to_editor)),
            9 => self.w.delay = Some((at, to_editor, 0.0)),
            10 => self.insert_item(at, PlaylistItem { kind: ItemKind::Command, title: "DELAY".into(), command: Some(Command::DisableSequences), marks: Marks { end: 0.0, ..Default::default() }, ..Default::default() }),
            11 => {
                self.w.pick_event = Some((at, to_editor));
            }
            13 => {
                self.w.pick_seq = Some((at, to_editor));
            }
            23 => self.w.pick_news = Some((at, to_editor)),
            14 => {
                self.w.rand_jingle_edit.clear();
                self.w.rand_jingle = Some((at, to_editor, RandomRule::default()));
            }
            15 => self.open_rec_mix(at, to_editor),
            21 => self.open_voice(at, to_editor, false),
            16 => self.w.generator = true,
            17 => self.new_action(at, to_editor),
            19 => self.w.pick_template = Some((at, to_editor)),
            20 => {
                self.w.comment_edit = Some(CommentEdit {
                    at,
                    to_editor,
                    insert: true,
                    text: String::new(),
                });
            }
            18 => {
                self.show(View::Streams);
                self.w.library_insert_at = Some(at);
                self.w.insert_to_editor = to_editor;
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ Modifier
    fn modify_menu(&mut self, ctx: &egui::Context) {
        let Some(at) = self.w.modify_at else { return };
        let Some(item) = self.db.queue.get(at).cloned() else {
            self.w.modify_at = None;
            return;
        };
        let (a, t) = names(&item.title);
        let line = if a.is_empty() { t } else { format!("{a} - {t}") };
        let mut items = if item.kind == ItemKind::Comment {
            vec![
                Some((15, t!("Modifier le commentaire…"), Icon::EditList)),
                None,
                Some((3, t!("Insérer ici"), Icon::Insert)),
                Some((4, t!("Remplacer"), Icon::Repeat)),
                Some((5, t!("Envoi vers n. 1"), Icon::SendTop)),
                None,
                Some((7, t!("Copier"), Icon::Copy)),
                Some((10, t!("Coller"), Icon::Paste)),
                None,
                Some((1, t!("Supprimer"), Icon::Cross)),
            ]
        } else {
            vec![
                Some((11, t!("Pré-écoute"), Icon::Headphones)),
                Some((8, t!("Propriétés"), Icon::Props)),
                Some((0, t!("Mix"), Icon::Bed)),
                Some((9, t!("Éditeur"), Icon::Editor)),
                Some((14, t!("Action"), Icon::Command)),
                Some((16, t!("Recherche IA"), Icon::Note)),
                None,
                Some((3, t!("Insérer ici"), Icon::Insert)),
                Some((4, t!("Remplacer"), Icon::Repeat)),
                Some((13, t!("Remplacer aléatoire"), Icon::Shuffle)),
                Some((17, t!("Ajouter le refrain avant"), Icon::Refrain)),
                Some((5, t!("Envoi vers n. 1"), Icon::SendTop)),
                None,
                Some((7, t!("Copier"), Icon::Copy)),
                Some((10, t!("Coller"), Icon::Paste)),
                None,
                Some((1, t!("Supprimer"), Icon::Cross)),
            ]
        };
        let in_sequence = queue_sequence_bounds(&self.db.queue, at).is_some();
        let is_ad = is_ad_queue_item(&self.db.queue, at);
        if in_sequence {
            items.push(Some((2, t!("Supprimer la séquence"), Icon::Cross)));
        }
        if let Some(last) = self.w.removed.last() {
            items.push(None);
            let label = if last.items.len() == 1 {
                t!("Rétablir le fichier supprimé")
            } else {
                t!("Rétablir les fichiers éliminés")
            };
            items.push(Some((12, label, Icon::Insert)));
        }
        // Grisé quand la fonction n'aurait aucun effet.
        let mut disabled = vec![];
        if self.engine.block {
            disabled.extend([1, 2, 3, 5, 10, 12, 13, 17]);
        }
        if self.db.settings.ads_lock_delete && is_ad {
            disabled.push(1);
            if in_sequence {
                disabled.push(2);
            }
        }
        if self.clipboard.is_none() {
            disabled.push(10);
        }
        if item.kind != ItemKind::Song || (item.song_id.is_none() && item.rule.is_none()) {
            disabled.push(13);
        }
        if crate::refrain::of(&self.db, &item).is_none() {
            disabled.push(17);
        }
        if self.swap_locked(at, false) {
            disabled.push(4);
        }
        if !self.db.settings.ai.ready() || !matches!(item.kind, ItemKind::Song | ItemKind::File) || item.title.trim().is_empty() {
            disabled.push(16);
        }
        if item.kind == ItemKind::SequenceMarker {
            disabled.push(14);
        }
        if !item.has_props() {
            disabled.extend([8, 9]);
        }
        if item.kind != ItemKind::Stream && item.song_id.is_none() && item.path.trim().is_empty() {
            disabled.push(11);
        }
        if item.kind == ItemKind::Stream {
            disabled.extend([0, 9]);
        }
        let (pick, closed) = popup_list(ctx, "modify", &format!("{}.  {}", at + 1, line), &items, &disabled, &[]);
        if closed || pick.is_some() {
            self.w.modify_at = None;
        }
        if let Some(i) = pick {
            self.modify_action(i, at, item);
        }
    }

    fn modify_action(&mut self, i: usize, at: usize, item: PlaylistItem) {
        if i == 0 {
            self.open_mix_editor(at);
            return;
        }
        match i - 1 {
            0 => {
                self.remove_queue_at(at);
            }
            1 => {
                if self.db.settings.ads_lock_delete {
                    self.status = t!("Suppression des publicités bloquée par la configuration").into();
                } else if !self.engine.block {
                    if let Some((s, e)) = queue_sequence_bounds(&self.db.queue, at) {
                        let order = self.queue_order();
                        let gone = self.db.queue.drain(s..e).collect();
                        self.note_removed(order, gone);
                    }
                }
            }
            11 => {
                self.undo_removed();
            }
            2 => self.w.insert_at = Some(at),
            3 => self.swap_at(at, false),
            12 => {
                // Remplace aléatoirement en respectant exactement la RandomRule d'origine (ou la catégorie).
                self.status = match self.engine.replace_random(&mut self.db, at) {
                    Some(title) => tf!("Remplacé par : {}", title),
                    None => t!("Aucune autre chanson correspondante trouvée").into(),
                };
            }
            4 => {
                if !self.queue_locked() {
                    self.send_top(at);
                }
            }
            6 => self.clipboard = Some(PlaylistItem { speed: 1.0, ..item }),
            13 => self.open_actions(at, false),
            16 => self.add_refrain(at, false),
            15 => self.ai_song(self.ai_facts(item.song_id, &item.title), false, true, true),
            14 => {
                self.w.comment_edit = Some(CommentEdit {
                    at,
                    to_editor: false,
                    insert: false,
                    text: item.title.clone(),
                });
            }
            7 | 8 | 10 => {
                // 10 = « Pré-écoute » (démarre le son), 7 = « Propriétés », 8 = « Éditeur » (sans démarrer le son).
                let play_now = i - 1 == 10;
                if let Some(sid) = item.song_id {
                    if play_now {
                        self.preview_song(sid);
                    } else {
                        self.open_song_props(sid);
                    }
                } else if item.kind == ItemKind::Jingle {
                    self.open_jingle_item_props(&item, play_now);
                } else if item.kind == ItemKind::Stream && self.db.stream_of(&item).is_some() {
                    self.open_stream(item.stream_id, play_now);
                } else if item.kind.is_voice() && !play_now {
                    self.open_voice(at, false, true);
                } else if !item.path.trim().is_empty() {
                    // Fond sonore, superposition, fichier : le son et ses points, comme pour la pré-écoute.
                    self.open_jingle_item_props(&item, play_now);
                } else {
                    self.w.item_props = Some(item.uid);
                }
            }
            9 => {
                if let Some(c) = self.clipboard.clone() {
                    self.insert_item(at, c);
                }
            }
            _ => {}
        }
    }

    /// Propriétés d'un jingle de playlist ou d'historique ; `play_now` lance aussitôt l'écoute.
    /// Les points d'un fond sonore, d'une superposition ou d'un fichier vont dans sa ligne, pas dans une fiche.
    pub(crate) fn open_jingle_item_props(&mut self, item: &PlaylistItem, play_now: bool) {
        let line = (item.kind != ItemKind::Jingle).then_some(item.uid);
        let j = self
            .db
            .jingles
            .iter()
            .find(|j| line.is_none() && crate::model::same_path(&j.path, &item.path))
            .cloned()
            .unwrap_or_else(|| Jingle {
                id: self.db.new_id(),
                title: item.title.clone(),
                family: String::new(),
                group: item.note.clone(),
                path: item.path.clone(),
                duration: item.marks.end.max(0.0),
                marks: item.marks.clone(),
                fade_out: item.fade_out,
                enabled: true,
                volume: 100,
                comment: String::new(),
                lufs: item.lufs,
                peak: item.peak,
                points: item.points,
                ..Default::default()
            });
        self.w.jingle.preview.stop();
        let mut ps = PropsState::new_jingle(&j);
        ps.line = line;
        if play_now {
            let path = ps.song.path.clone();
            let start = ps.song.marks.start;
            ps.preview.play(&self.monitor, &path, start);
        }
        self.w.props = Some(ps);
    }

    // ------------------------------------------------------------ propriétés d'un objet de playlist
    /// L'objet d'une fenêtre ouverte n'est plus dans la playlist : dit pourquoi elle se ferme.
    pub(crate) fn item_gone(&mut self, uid: u64) {
        let text = match self.engine.decks.iter().find(|d| d.item.uid == uid) {
            Some(d) => tf!("« {} » vient de passer à l'antenne : la fenêtre de ses réglages s'est fermée", d.item.title),
            None => t!("L'objet n'est plus dans la playlist : la fenêtre de ses réglages s'est fermée").into(),
        };
        self.act.warn(&text);
        self.status = text;
    }

    fn item_props_window(&mut self, ctx: &egui::Context) {
        let Some(uid) = self.w.item_props else { return };
        let (in_editor, idx) = if let Some(i) = self.db.queue.iter().position(|i| i.uid == uid) {
            (false, i)
        } else if let Some(i) = self.w.ple.edit.items.iter().position(|i| i.uid == uid) {
            (true, i)
        } else {
            self.w.item_props = None;
            self.item_gone(uid);
            return;
        };
        let mut open = true;
        // « Bloc » : la file de l'antenne se lit, sans plus.
        let key = if in_editor { self.ple_key() } else { crate::lock::Key(!self.engine.block) };
        let playlists: Vec<String> = self.db.playlists.iter().map(|p| p.title.clone()).collect();
        let mut wait = self.w.item_len == Some(uid);
        let it = if in_editor {
            &mut self.w.ple.edit.items[idx]
        } else {
            &mut self.db.queue[idx]
        };
        let mut hand = false;
        if let Some(d) = Some(&it.path).filter(|_| wait).and_then(|p| crate::files::length(p)) {
            wait = false;
            if d > 0.0 {
                it.marks.end = d;
            }
        }
        dialog(t!("Propriétés de l'objet"), vec2(460.0, 560.0)).id(egui::Id::new("item_props")).open(&mut open).show(ctx, |ui| crate::lock::sheet(ui, key, |ui| {
            let w = 420.0;
            let half = (w - 12.0) / 2.0;
            ui.set_width(w);
            form(ui, t!("Titre"), |ui| field(ui, &mut it.title, w, "", false));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                form(ui, t!("Type"), |ui| {
                    egui::ComboBox::from_id_salt("ipk").selected_text(it.kind.label()).width(half).show_ui(ui, |ui| {
                        for k in ItemKind::ALL.into_iter().filter(|k| *k != ItemKind::Template) {
                            ui.selectable_value(&mut it.kind, k, k.label());
                        }
                    });
                });
                form(ui, t!("Mixage"), |ui| {
                    egui::ComboBox::from_id_salt("ipm").selected_text(it.mix.label()).width(half).show_ui(ui, |ui| {
                        for m in [MixMode::Standard, MixMode::Superpose, MixMode::NoMix] {
                            ui.selectable_value(&mut it.mix, m, m.label());
                        }
                    });
                });
            });
            form(ui, t!("Fichier"), |ui| {
                ui.horizontal(|ui| {
                    if let Some(p) = crate::pick::new(("item", it.uid)).file(push(ui, &tf!("{G_FOLDER}  Choisir..."))) {
                        it.path = p.to_string_lossy().to_string();
                        it.marks = Marks { end: it.marks.end, ..Default::default() };
                        wait = true;
                        (it.speech_end, it.points) = (0.0, crate::automix::Points::Todo);
                    }
                    ui.add(egui::Label::new(if it.path.is_empty() { "—".to_string() } else { short_name(&it.path) }).truncate());
                });
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let size = vec2((w - 24.0) / 3.0, 28.0);
                form(ui, t!("Durée (s)"), |ui| hand |= ui.add_sized(size, egui::DragValue::new(&mut it.marks.end).range(0.0..=36000.0).speed(0.1)).changed());
                form(ui, t!("Intro (s)"), |ui| hand |= ui.add_sized(size, egui::DragValue::new(&mut it.marks.intro).range(0.0..=600.0).speed(0.1)).changed());
                form(ui, t!("Outro (point, s)"), |ui| hand |= ui.add_sized(size, egui::DragValue::new(&mut it.marks.outro).range(0.0..=36000.0).speed(0.1)).changed());
            });
            if it.kind == ItemKind::Delay && it.command.is_none() {
                note(ui, delay_note(it.length()));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                ui.spacing_mut().slider_width = half - 60.0;
                form(ui, t!("Fade out"), |ui| {
                    ui.set_width(half);
                    hand |= ui.add(egui::Slider::new(&mut it.fade_out, 0.0..=15.0).step_by(0.1).suffix(" s")).changed();
                });
                form(ui, t!("Fade in"), |ui| {
                    ui.set_width(half);
                    hand |= ui.add(egui::Slider::new(&mut it.marks.fade_in, 0.0..=15.0).step_by(0.1).suffix(" s")).changed();
                });
            });
            // Réglé ici : le calcul automatique n'y touche plus.
            if hand {
                // Dans le fichier, et dans l'ordre : une durée à l'envers fausserait les heures de passage.
                let m = &mut it.marks;
                if !it.path.is_empty() && it.kind != ItemKind::Stream {
                    if let Some(d) = crate::files::length(&it.path).filter(|d| *d > 0.0) {
                        m.end = m.end.min(d);
                    }
                    m.end = m.end.max(m.start + 0.1);
                    (m.intro, m.outro) = (m.intro.min(m.end), m.outro.min(m.end));
                }
                m.fade_in = m.fade_in.min((m.end - m.start).max(0.0));
                it.points = crate::automix::Points::Done;
            }
            if it.kind == ItemKind::Command {
                form(ui, t!("Commande"), |ui| {
                    let cur = it.command.clone().unwrap_or(Command::DisableSequences);
                    egui::ComboBox::from_id_salt("ipc").selected_text(cur.label()).width(w).show_ui(ui, |ui| {
                        let mut opts = vec![Command::DisableSequences, Command::EnableSequences, Command::StopBed, Command::StartAutomation, Command::StopAutomation];
                        for p in &playlists {
                            opts.push(Command::LoadPlaylist(p.clone()));
                        }
                        for o in opts {
                            let l = o.label();
                            if ui.selectable_label(Some(&o) == it.command.as_ref(), l).clicked() {
                                it.command = Some(o);
                            }
                        }
                    });
                });
            }
            ui.add_space(2.0);
            check(ui, &mut it.nothing_after, t!("Ne rien ajouter à la fin de cet objet"));
            check(ui, &mut it.stop_bed, t!("Stoppe le fond sonore"));
            let song = it.kind == ItemKind::Song;
            ui.add_enabled_ui(song || it.refrain_only, |ui| check(ui, &mut it.refrain_only, t!("Ne reproduit que le refrain")));
            form(ui, t!("Note"), |ui| field(ui, &mut it.note, w, "", false));
        }));
        self.w.item_len = wait.then_some(uid);
        let remember_bed = {
            let it = if in_editor { &self.w.ple.edit.items[idx] } else { &self.db.queue[idx] };
            it.external().then(|| it.clone())
        };
        if let Some(b) = remember_bed {
            // Seulement ce qui a été réglé ici : les points calculés n'ont pas à être retenus.
            if hand {
                self.db.remember_bed(&b);
                self.share_file(&b);
            }
            if !open {
                self.save();
            }
        }
        if !open {
            self.w.item_props = None;
        }
    }

    // ------------------------------------------------------------ Générateur
    fn generator_window(&mut self, ctx: &egui::Context) {
        if !self.w.generator {
            return;
        }
        let mut open = true;
        let cats = self.db.settings.categories.clone();
        dialog(t!("Générateur de playlist"), vec2(660.0, 640.0)).id(egui::Id::new("generator")).open(&mut open).show(ctx, |ui| {
            let w = 620.0;
            ui.set_width(w);
            hint(ui, t!("Le générateur cherche la playlist la plus variée possible : il respecte les règles Day part (Configuration > Day part), les horaires et jours autorisés de chaque chanson, et ne prend que les chansons dont l'appréciation est dans l'intervalle choisi. Le poids (0 à 10) augmente la chance d'être choisie."));
            ui.add_space(4.0);
            let size = vec2(84.0, 28.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                form(ui, t!("Nombre de chansons"), |ui| ui.add_sized(size, egui::DragValue::new(&mut self.w.gen.count).range(1..=200)));
                form(ui, t!("Catégorie"), |ui| {
                    let label = |s: &String| if s.is_empty() { t!("Horloge des catégories").to_string() } else { s.clone() };
                    egui::ComboBox::from_id_salt("gcat").selected_text(label(&self.w.gen.category)).width(220.0).show_ui(ui, |ui| {
                        for o in std::iter::once(String::new()).chain(cats.iter().cloned()) {
                            let l = label(&o);
                            ui.selectable_value(&mut self.w.gen.category, o, l);
                        }
                    });
                });
                form(ui, t!("Appréciation"), |ui| rating_range(ui, &mut self.db.settings));
            });
            check(ui, &mut self.w.gen.ignore_distance, t!("Ignorer les règles Day part"));
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                if btn(ui, Look::Primary, &tf!("{G_WAND}  Élaborer"), vec2(0.0, 34.0), true).clicked() {
                    let (_, end) = self.queue_times();
                    let base = crate::ntp::now().timestamp() - crate::ntp::now().num_seconds_from_midnight() as i64;
                    let mut rng = Rng::seeded();
                    if self.w.gen.category.is_empty() {
                        self.w.gen.preview = engine::generate(&mut self.db, &mut rng, base + end, self.w.gen.count, self.w.gen.ignore_distance);
                    } else {
                        let saved = std::mem::replace(&mut self.db.settings.clock, vec![self.w.gen.category.clone()]);
                        self.w.gen.preview = engine::generate(&mut self.db, &mut rng, base + end, self.w.gen.count, self.w.gen.ignore_distance);
                        self.db.settings.clock = saved;
                    }
                }
                let ready = !self.w.gen.preview.is_empty();
                if btn(ui, Look::Neutral, t!("Ajouter à la playlist à l'antenne"), vec2(0.0, 34.0), ready).clicked() {
                    if !self.queue_locked() {
                        let v = std::mem::take(&mut self.w.gen.preview);
                        self.db.queue.extend(v);
                    }
                }
                if btn(ui, Look::Neutral, t!("Envoyer dans Playlist"), vec2(0.0, 34.0), self.ple_key().when(ready)).clicked() {
                    let v = std::mem::take(&mut self.w.gen.preview);
                    self.w.ple.edit.items.extend(v);
                    self.show(View::Playlists);
                }
            });
            egui::Frame::none().fill(BG()).rounding(8.0).inner_margin(8.0).show(ui, |ui| {
                ui.set_width(w - 16.0);
                ui.set_height(290.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if self.w.gen.preview.is_empty() {
                        note(ui, t!("Cliquez sur Élaborer pour voir une proposition avant de l'envoyer."));
                    }
                    for (i, it) in self.w.gen.preview.iter().enumerate() {
                        let s = it.song_id.and_then(|id| self.db.song(id));
                        let sub = s.map(|s| tf!("{} · {} · appréciation {} · poids {}", s.category, s.genre, s.rating, s.weight)).unwrap_or_default();
                        let (a, t) = names(&it.title);
                        widgets::list_row(ui, ui.id().with(("gen", i)), false, Some(widgets::kind_icon(it.kind)), (&a, &t), &sub, &dur(it.length()));
                    }
                });
            });
        });
        if !open {
            self.w.generator = false;
        }
    }

    // ------------------------------------------------------------ Charger Playlist
    fn load_playlist_window(&mut self, ctx: &egui::Context) {
        if !self.w.load_playlist {
            return;
        }
        if let Some(id) = self.w.load_ask {
            return self.replace_queue_window(ctx, id);
        }
        let mut open = true;
        let mut load: Option<(u64, QueueInsert)> = None;
        if let Some(m) = &mut self.w.m3u {
            if let Ok(p) = m.rx.try_recv() {
                m.list = Some(p);
                self.w.load_sel = Some(M3U_ID);
            }
        }
        let mut opened = None;
        let now = crate::ntp::now();
        let today = now.format("%Y-%m-%d").to_string();
        let wd = chrono::Datelike::weekday(&now).num_days_from_monday() as usize;
        const W: f32 = 560.0;
        dialog(t!("Charger Playlist"), vec2(600.0, 480.0)).id(egui::Id::new("load")).open(&mut open).show(ctx, |ui| {
            ui.set_width(W);
            segmented(ui, &[(false, t!("Playlists")), (true, t!("Modèles"))], &mut self.w.load_models, W, 2);
            ui.add_space(6.0);
            let want = self.w.load_models;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let has_q = !self.w.load_search.trim().is_empty();
                // Un modèle n'a pas de jour de diffusion.
                let fw = W - if want { 0.0 } else { 120.0 } - if has_q { 28.0 } else { 0.0 };
                field(ui, &mut self.w.load_search, fw, t!("Rechercher..."), false);
                if has_q && btn(ui, Look::Ghost, G_X, vec2(24.0, 24.0), true).clicked() {
                    self.w.load_search.clear();
                }
                if !want {
                    ui.add_space(12.0);
                    check(ui, &mut self.w.load_today_only, t!("Aujourd'hui")).on_hover_text(t!("Uniquement les playlists du jour"));
                }
            });
            ui.add_space(6.0);
            let query = crate::width::fold(self.w.load_search.trim());
            let today_only = !want && self.w.load_today_only;
            let shown: Vec<&SavedPlaylist> = self
                .db
                .playlists
                .iter()
                .filter(|p| (p.kind == PlaylistKind::Template) == want && p.kind != PlaylistKind::Trashed)
                .filter(|p| query.is_empty() || crate::width::fold(&p.title).contains(&query))
                .filter(|p| !today_only || playlist_airs_on(p, &today, wd))
                .collect();
            egui::ScrollArea::vertical().id_salt(("load_list", want, today_only, &query)).max_height(330.0).min_scrolled_height(330.0).auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if shown.is_empty() {
                    let msg = if !query.is_empty() {
                        t!("Aucun résultat.")
                    } else if want {
                        t!("Aucun modèle enregistré.")
                    } else if today_only {
                        t!("Aucune playlist programmée aujourd'hui.")
                    } else {
                        t!("Aucune playlist enregistrée.")
                    };
                    note(ui, msg);
                }
                for p in &shown {
                    let mut sub = crate::nested::about(self.db.estimated_length(p));
                    if p.kind == PlaylistKind::Archived {
                        sub = format!("{sub}  ·  {}", t!("archive"));
                    } else if !want {
                        sub = format!("{sub}  ·  {}", playlist_schedule_label(p));
                    }
                    let icon = if p.nonstop { (glyph(Icon::Repeat), ACCENT_TEXT()) } else { (glyph(Icon::LoadList), MUTED()) };
                    let hm = if want { String::new() } else { engine::fmt_hm(p.start_minute) };
                    let r = crate::widgets::list_row(ui, ui.id().with(("load", p.id)), self.w.load_sel == Some(p.id), Some(icon), ("", &p.title), &sub, &hm);
                    if r.clicked() {
                        self.w.load_sel = Some(p.id);
                    }
                    if r.double_clicked() {
                        load = Some((p.id, QueueInsert::Back));
                    }
                }
            });
            let from_file = self.w.m3u.as_ref().and_then(|m| m.list.as_ref());
            if let Some(p) = from_file {
                let sub = format!("M3U  ·  {}  ·  {}", tf!("{} titre(s)", p.items.len()), crate::nested::about(self.db.estimated_length(p)));
                if crate::widgets::list_row(ui, ui.id().with("load_m3u"), self.w.load_sel == Some(M3U_ID), Some((glyph(Icon::File), MUTED())), ("", &p.title), &sub, "").clicked() {
                    self.w.load_sel = Some(M3U_ID);
                }
            } else if self.w.m3u.is_some() {
                note(ui, t!("Lecture du fichier M3U…"));
            }
            let sel = shown.iter().copied().chain(from_file).find(|p| Some(p.id) == self.w.load_sel);
            ui.add_space(6.0);
            let (hint, color) = match (sel, self.engine.looping()) {
                (None, _) if hints() => (t!("Double-clic sur une playlist : l'ajouter en bas de la file.").to_string(), MUTED()),
                (None, _) => (String::new(), MUTED()),
                (Some(p), _) if !p.nonstop => (String::new(), MUTED()),
                (Some(p), Some(l)) if l.id == p.id => (t!("Playlist en boucle (active)").to_string(), ACCENT_TEXT()),
                (_, Some(l)) => (tf!("Playlist en boucle · remplace « {} »", l.title), ACCENT_TEXT()),
                _ => (t!("Playlist en boucle").to_string(), ACCENT_TEXT()),
            };
            let (r, _) = ui.allocate_exact_size(vec2(W, 16.0), Sense::hover());
            left(ui.painter(), r, &hint, reg(11.5), color);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let go = btn(ui, Look::Ghost, &tf!("{G_IMPORT}  Importer un fichier M3U..."), vec2(0.0, 32.0), true).clicked();
                if let Some(f) = crate::pick::new("m3u").add_filter("M3U", &["m3u", "m3u8"]).file(go) {
                    match M3u::open(&f) {
                        Ok(m) => opened = Some(m),
                        Err(e) => self.status = tf!("Import M3U : {e}"),
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (look, label, insert) in [
                        (Look::Primary, t!("Ajouter en bas"), QueueInsert::Back),
                        (Look::Neutral, t!("Ajouter en haut"), QueueInsert::Front),
                        (Look::Neutral, t!("Remplacer"), QueueInsert::Replace),
                    ] {
                        if btn(ui, look, label, vec2(0.0, 32.0), sel.is_some()).clicked() {
                            load = sel.map(|p| (p.id, insert));
                        }
                    }
                });
            });
        });
        if opened.is_some() {
            self.w.m3u = opened;
        }
        match load {
            Some((id, QueueInsert::Replace)) => self.w.load_ask = Some(id),
            Some((id, insert)) => self.load_from_window(id, insert),
            None if !open => self.close_load_window(),
            None => {}
        }
    }

    fn close_load_window(&mut self) {
        self.w.load_playlist = false;
        self.w.load_sel = None;
        self.w.load_ask = None;
        self.w.m3u = None;
    }

    /// La playlist de ce numéro, ou le fichier M3U ouvert.
    fn loadable(&self, id: u64) -> Option<&SavedPlaylist> {
        if id == M3U_ID { self.w.m3u.as_ref()?.list.as_ref() } else { self.db.playlists.iter().find(|p| p.id == id) }
    }

    fn load_from_window(&mut self, id: u64, insert: QueueInsert) {
        if self.queue_locked() {
            return self.close_load_window();
        }
        if let Some(mut p) = self.loadable(id).cloned() {
            p.append_previous = insert != QueueInsert::Replace;
            p.stop_current = false;
            self.engine.load_playlist_at(&mut self.db, &p, insert);
        }
        self.close_load_window();
    }

    /// Confirmation de « Remplacer ». Annuler revient à la liste.
    fn replace_queue_window(&mut self, ctx: &egui::Context, id: u64) {
        let Some(title) = self.loadable(id).map(|p| p.title.clone()) else {
            self.w.load_ask = None;
            return;
        };
        let (mut open, mut yes, mut no) = (true, false, false);
        dialog(t!("Remplacer la playlist à l'antenne ?"), vec2(460.0, 150.0)).id(egui::Id::new("load_replace")).open(&mut open).show(ctx, |ui| {
            ui.set_width(420.0);
            note(ui, &tf!("« {title} » prendra la place de tout ce qui attend à l'antenne. L'objet en cours va au bout, et les publicités déjà prévues restent."));
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                no = btn(ui, Look::Neutral, t!("Annuler"), vec2(110.0, 34.0), true).clicked();
                right(ui, |ui| yes = btn(ui, Look::Danger, t!("Remplacer"), vec2(120.0, 34.0), true).clicked());
            });
        });
        if yes {
            self.load_from_window(id, QueueInsert::Replace);
        } else if no || !open {
            self.w.load_ask = None;
        }
    }

    // ------------------------------------------------------------ Configuration
    pub fn config_view(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            title(ui, t!("Configuration"));
            small_label(ui, cfg_title(self.w.cfg_page));
        });
        ui.add_space(6.0);
        let area = ui.available_rect_before_wrap();
        let nav = Rect::from_min_size(area.min, vec2(220.0, area.height()));
        let page = Rect::from_min_max(pos2(nav.right(), area.top()), area.max);
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("cfg_nav").max_rect(nav), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let pages: &[(CfgPage, &str, Option<&str>, f32)] = &[
                (CfgPage::General, t!("Général"), Some(G_GEAR), 0.0),
                (CfgPage::Audio, t!("Audio"), Some(G_HEADPHONES), 0.0),
                (CfgPage::Music, t!("Musique / Playlist"), Some(G_NOTES), 0.0),
                (CfgPage::Mixages, t!("Mixages / Time stretch"), Some(glyph(Icon::Editor)), 0.0),
                (CfgPage::Publicite, t!("Publicité"), Some(glyph(Icon::Spot)), 0.0),
                (CfgPage::Quotas, t!("Quotas"), Some(G_CHECK), 0.0),
                (CfgPage::Dossiers, t!("Dossiers"), Some(G_FOLDER), 0.0),
                (CfgPage::Couleurs, t!("Personnalisation"), Some(G_PROPS), 0.0),
                (CfgPage::Raccourcis, t!("Raccourcis et MIDI"), Some(glyph(Icon::Command)), 0.0),
                (CfgPage::Actions, t!("Actions"), Some(G_PLAY), 0.0),
                (CfgPage::Ai, t!("Intelligence artificielle"), Some(crate::ai_ui::G_AI), 0.0),
                (CfgPage::AiPrompts, t!("Prompts personnalisés"), None, 14.0),
                (CfgPage::Sauvegarde, t!("Sauvegarde"), Some(G_SAVE), 0.0),
                (CfgPage::Log, t!("Log"), Some(glyph(Icon::File)), 0.0),
                (CfgPage::Verrouillage, t!("Verrouillage"), Some(glyph(Icon::Lock)), 0.0),
                (CfgPage::Remote, t!("Contrôle à distance"), Some(glyph(Icon::Antenna)), 0.0),
                (CfgPage::Webcast, t!("Stream / Pige / VST"), Some(glyph(Icon::Stream)), 0.0),
                (CfgPage::Encoders, t!("Encodeurs"), None, 14.0),
                (CfgPage::Audience, t!("Audience"), None, 14.0),
                (CfgPage::Pige, t!("Pige"), None, 14.0),
                (CfgPage::Monitor, t!("Sortie pré-écoute"), None, 14.0),
                (CfgPage::Dsp, t!("Traitement VST"), None, 14.0),
                (CfgPage::Ftp, t!("Serveur FTP"), Some(glyph(Icon::Download)), 0.0),
                (CfgPage::BugReport, t!("Signaler un bug"), Some(G_WARNING), 0.0),
                (CfgPage::APropos, t!("À propos"), Some(G_STAR), 0.0),
            ];
            // La page ouverte reste visible, même choisie d'ailleurs.
            let now = self.w.cfg_page as u8;
            let moved = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or(egui::Id::new("cfg_nav_page"), u8::MAX), now) != now);
            egui::ScrollArea::vertical().id_salt("cfg_nav_scroll").auto_shrink([false, false]).show(ui, |ui| {
                for &(pg, l, ic, indent) in pages {
                    let (r, resp) = ui.allocate_exact_size(vec2(208.0, 32.0), Sense::click());
                    let sel = self.w.cfg_page == pg;
                    if sel && moved {
                        resp.scroll_to_me(None);
                    }
                    if sel || resp.hovered() {
                        ui.painter().rect_filled(r, 7.0, if sel { RAISED() } else { CARD() });
                    }
                    if let Some(g) = ic {
                        ui.painter().text(
                            pos2(r.left() + 16.0, r.center().y),
                            Align2::CENTER_CENTER,
                            g,
                            reg(14.5),
                            if sel { ACCENT_TEXT() } else { MUTED() },
                        );
                    }
                    left(
                        ui.painter(),
                        r.with_min_x(r.left() + 32.0 + indent),
                        l,
                        if sel { bold(12.5) } else { reg(12.5) },
                        if sel { TEXT() } else { SOFT() },
                    );
                    if resp.clicked() {
                        self.w.cfg_page = pg;
                    }
                }
            });
        });
        let mut restart_audio = false;
        let preview_before = self.db.settings.preview_device.clone();
        let cart_before = self.db.settings.cart_device.clone();
        self.w.cfg_undo.before(&self.db);
        let foot = 52.0;
        let pages = page.with_max_y(page.bottom() - foot);
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("cfg_page").max_rect(pages), |ui| {
            egui::ScrollArea::vertical().id_salt(("cfg", self.w.cfg_page as u8)).auto_shrink([false, false]).show(ui, |ui| {
                card().show(ui, |ui| {
                    let w = (page.width() - 44.0).min(760.0);
                    ui.set_width(w);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    restart_audio = self.config_page(ui, w);
                });
            });
        });
        let bar = page.with_min_y(page.bottom() - foot + 8.0);
        ui.painter().rect_filled(bar, 10.0, PANEL());
        let dirty = self.w.cfg_undo.after(&self.db);
        let mut do_save = false;
        let mut do_cancel = false;
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("cfg_foot").max_rect(bar.shrink2(vec2(12.0, 5.0))), |ui| {
            ui.horizontal_centered(|ui| {
                let (msg, col) = if dirty {
                    (t!("●  Changements non sauvés"), WARN())
                } else {
                    (t!("Tout est sauvé"), FAINT())
                };
                ui.label(RichText::new(msg).font(reg(12.0)).color(col));
                right(ui, |ui| {
                    if btn(ui, Look::Primary, t!("Sauver"), vec2(120.0, 32.0), dirty).clicked() {
                        do_save = true;
                    }
                    if btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 32.0), dirty)
                        .on_hover_text(t!("Revient aux réglages d'avant l'ouverture de la Configuration, ou du dernier « Sauver »"))
                        .clicked()
                    {
                        do_cancel = true;
                    }
                });
            });
        });
        if do_save {
            self.save();
            self.w.cfg_undo.keep();
        }
        if do_cancel {
            restart_audio |= self.cancel_config();
            set_theme(ui.ctx(), &self.db.settings.theme);
        }
        if restart_audio {
            self.audio.change(self.screenshot.is_some(), &self.db.settings.output_device);
            if let Some(e) = &self.audio.error {
                self.status = e.clone();
            }
        }
        if preview_before != self.db.settings.preview_device {
            self.reopen_monitor();
        }
        if cart_before != self.db.settings.cart_device {
            // Les cartouches en cours s'arrêtent avec l'ancienne carte.
            self.engine.decks.retain(|d| d.role != engine::Role::Cart);
            self.cart_out = crate::audio::Audio::carts(self.screenshot.is_some(), &self.db.settings.cart_device);
        }
    }

    /// Rouvre la sortie de pré-écoute sur la carte choisie ; les écoutes en cours s'arrêtent.
    pub(crate) fn reopen_monitor(&mut self) {
        if let Some(ps) = &mut self.w.props {
            ps.preview.stop();
        }
        self.w.jingle.preview.stop();
        self.w.rec.preview.stop();
        if let Some(m) = &mut self.w.mix_editor {
            m.stop_preview();
        }
        if let Some(m) = &mut self.w.rec_mix {
            m.stop_preview();
        }
        self.monitor = crate::audio::Audio::monitor(self.screenshot.is_some(), &self.db.settings.preview_device);
    }

    fn config_page(&mut self, ui: &mut Ui, w: f32) -> bool {
        let mut restart_audio = false;
        let styles = if self.w.cfg_page == CfgPage::Music { self.known_names().styles.clone() } else { vec![] };
        let live = self.encoders_connected();
        let st = &mut self.db.settings;
        match self.w.cfg_page {
            CfgPage::General => {
                // Dans les deux langues : on doit pouvoir la retrouver sans comprendre celle qui est choisie.
                form(ui, "Langue / Language", |ui| {
                    let now = LANGS.iter().find(|l| l.0 == st.lang).unwrap_or(&LANGS[0]);
                    egui::ComboBox::from_id_salt("lang").selected_text(now.1).width(220.0).show_ui(ui, |ui| {
                        for (code, name, _) in LANGS {
                            if ui.selectable_label(now.0 == code, name).clicked() {
                                st.lang = code.into();
                                crate::i18n::set(code);
                            }
                        }
                    });
                });
                form(ui, t!("Couleurs de l'interface"), |ui| theme_picker(ui, &mut st.theme));
                set_theme(ui.ctx(), &st.theme);
                hints_picker(ui, &mut st.hide_hints);
                ui.separator();
                form(ui, t!("Nom de la station"), |ui| field(ui, &mut st.station, 360.0, "", false));
                form(ui, t!("Programme (barre de titre)"), |ui| field(ui, &mut st.program, 360.0, "", false));
                ui.separator();
                let prev_os = st.start_with_os;
                form(ui, t!("Système"), |ui| check(ui, &mut st.start_with_os, t!("Lancer automatiquement au démarrage de l'ordinateur (Windows / macOS / Linux)")));
                if st.start_with_os != prev_os {
                    match set_autostart(st.start_with_os) {
                        Ok(()) => {
                            self.status = if st.start_with_os {
                                t!("Démarrage automatique activé").into()
                            } else {
                                t!("Démarrage automatique désactivé").into()
                            };
                        }
                        Err(e) => {
                            st.start_with_os = prev_os;
                            self.status = e;
                        }
                    }
                }
                ui.separator();
                form(ui, t!("Au démarrage"), |ui| {
                    check(ui, &mut st.start_automatic, t!("Passer en AUTOMATIQUE"));
                    check(ui, &mut st.start_playlists, t!("Activer les playlists"));
                    check(ui, &mut st.start_sequences, t!("Activer les publicités"));
                    check(ui, &mut st.start_events, t!("Activer les événements"));
                });
                ui.separator();
                form(ui, t!("En mode manuel"), |ui| {
                    check(ui, &mut st.manual_ask, t!("Demander quoi faire quand une playlist, une publicité ou un événement arrive à son heure"))
                });
                ui.separator();
                form(ui, t!("Jingles / Habillage"), |ui| check(ui, &mut st.no_double_jingles, t!("Empêcher deux jingles ou habillages de suite à l'antenne")));
                if st.no_double_jingles {
                    small_hint(ui, t!("Le deuxième est supprimé automatiquement, quelle que soit la façon dont il arrive. L'habillage des publicités est toujours conservé."));
                }
                ui.separator();
                let prev_ntp = st.ntp_sync;
                form(ui, t!("Horloge"), |ui| {
                    check(ui, &mut st.ntp_sync, t!("Synchroniser avec l'horloge atomique (NTP, une fois par jour)"))
                });
                if st.ntp_sync != prev_ntp {
                    crate::ntp::set_enabled(st.ntp_sync);
                }
                ui.separator();
                note(ui, &tf!("Base de données : {}", db_path().display()));
                ui.separator();
                form(ui, t!("Statistiques d'utilisation"), |ui| check(ui, &mut st.usage_stats, t!("Compter cet ordinateur parmi les utilisateurs")));
                hint(ui, t!("C'est juste pour savoir combien de personnes utilisent le programme, rien de plus. Une fois par jour, il envoie son nom, sa version, le système (Windows, Mac ou Linux) et si c'est la première fois du mois. Aucun nom de personne, aucun identifiant, rien sur votre radio."));
                crate::ping::set_enabled(st.usage_stats && self.screenshot.is_none());
            }
            CfgPage::Audio => {
                // Mettre en cache la liste des périphériques audio (cpal est lent si appelé à chaque frame !)
                if self.w.cached_outs.is_empty() {
                    self.w.cached_outs = crate::audio::output_devices();
                }
                if self.w.cached_ins.is_empty() && !self.w.ins_asked {
                    self.w.ins_asked = true;
                    self.w.cached_ins = crate::audio::input_devices();
                }
                let outs = self.w.cached_outs.clone();
                let ins = self.w.cached_ins.clone();
                let before = st.output_device.clone();
                let meter_row = |ui: &mut Ui, id: &str, label: &str, val: &mut String, devs: &[String], lvl: f32| {
                    form(ui, label, |ui| {
                        let row_w = ui.available_width();
                        let meter_w = 240.0_f32;
                        let gap = 12.0_f32;
                        let cw = (row_w - meter_w - gap).max(180.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.allocate_ui_with_layout(vec2(cw, 34.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.set_max_width(cw);
                                egui::ComboBox::from_id_salt(id)
                                    .selected_text(device_label(val))
                                    .wrap_mode(egui::TextWrapMode::Truncate)
                                    .width(cw)
                                    .show_ui(ui, |ui| {
                                        for d in devs {
                                            ui.selectable_value(val, d.clone(), device_label(d));
                                        }
                                    });
                            });
                            ui.add_space(gap);
                            // Même VU-mètre stéréo que « Sortie antenne »
                            let (mr, _) = ui.allocate_exact_size(vec2(meter_w, 54.0), Sense::hover());
                            ui.painter().rect_filled(mr, 8.0, PANEL());
                            let v = widgets::db_pos(lvl);
                            let stereo = [v, (v * 0.96).max(0.0)];
                            widgets::meter(ui.painter(), mr.shrink2(vec2(10.0, 6.0)), "", stereo, [0.0; 2]);
                        });
                    });
                    ui.add_space(4.0);
                };

                let mut refresh = false;
                ui.horizontal(|ui| {
                    heading(ui, t!("Cartes son de sortie"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if btn(ui, Look::Neutral, t!("Rafraîchir les cartes"), vec2(0.0, 28.0), true).clicked() {
                            refresh = true;
                        }
                    });
                });
                let prev_lvl = if self.w.props.as_ref().is_some_and(|p| p.preview.playing())
                    || self.w.mix_editor.as_ref().is_some_and(|m| m.playing)
                    || self.w.jingle.preview.playing()
                {
                    0.55
                } else {
                    0.0
                };
                meter_row(ui, "outdev", t!("Diffusion antenne"), &mut st.output_device, &outs, self.engine.level);
                meter_row(ui, "prevdev", t!("Pré-écoute"), &mut st.preview_device, &outs, prev_lvl);
                meter_row(ui, "cartdev", t!("Cartoucheur"), &mut st.cart_device, &outs, self.engine.cart_level);
                restart_audio = before != st.output_device;

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                heading(ui, t!("Cartes d'acquisition (entrées)"));
                // Arme la carte micro pour que le VU-mètre d'entrée bouge en temps réel dans Configuration > Audio.
                let cur_in = st.input_device.clone();
                if self.recorder.armed_device != cur_in {
                    self.recorder.disarm();
                    self.recorder.error = None;
                }
                if self.recorder.due() {
                    self.recorder.arm(&cur_in);
                }
                let [in_l, in_r] = self.recorder.levels_lr();
                let in_before = st.input_device.clone();
                let meter_in_row = |ui: &mut Ui, id: &str, label: &str, val: &mut String, devs: &[String], lr: [f32; 2]| {
                    form(ui, label, |ui| {
                        let row_w = ui.available_width();
                        let meter_w = 240.0_f32;
                        let gap = 12.0_f32;
                        let cw = (row_w - meter_w - gap).max(180.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.allocate_ui_with_layout(vec2(cw, 34.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.set_max_width(cw);
                                egui::ComboBox::from_id_salt(id)
                                    .selected_text(device_label(val))
                                    .wrap_mode(egui::TextWrapMode::Truncate)
                                    .width(cw)
                                    .show_ui(ui, |ui| {
                                        for d in devs {
                                            ui.selectable_value(val, d.clone(), device_label(d));
                                        }
                                    });
                            });
                            ui.add_space(gap);
                            let (mr, _) = ui.allocate_exact_size(vec2(meter_w, 54.0), Sense::hover());
                            ui.painter().rect_filled(mr, 8.0, PANEL());
                            let stereo = [widgets::db_pos_input(lr[0]), widgets::db_pos_input(lr[1])];
                            widgets::meter(ui.painter(), mr.shrink2(vec2(10.0, 6.0)), "", stereo, [0.0; 2]);
                        });
                    });
                    ui.add_space(4.0);
                };
                if self.w.cached_capture.is_empty() {
                    self.w.cached_capture = crate::streaming::capture_devices();
                }
                let web = self.bus.level();
                meter_in_row(ui, "webdev", t!("Webcast (encodeurs, pige, pré-écoute)"), &mut self.db.webcast.capture_device, &self.w.cached_capture, [web, web]);
                if live > 0 && self.db.webcast.capture_device == crate::audio::NONE_DEVICE {
                    ui.colored_label(BAD(), tf!("{G_WARNING}  {live} encodeur(s) en marche diffusent du silence : choisissez une source."));
                }
                if self.bus.error.is_empty() {
                    small_hint(ui, t!("« Son interne » prend l'antenne directement dans le logiciel. Le cartoucheur n'en fait partie que s'il est réglé sur « Interne » ou sur la même sortie que l'antenne."));
                } else {
                    ui.colored_label(BAD(), &self.bus.error);
                }
                ui.add_space(6.0);
                meter_in_row(ui, "indev", t!("Micro / Voice Track"), &mut st.input_device, &ins, [in_l, in_r]);
                if in_before != st.input_device {
                    self.recorder.disarm();
                    self.recorder.error = None;
                    self.recorder.arm(&st.input_device);
                }
                if let Some(e) = &self.recorder.error {
                    ui.colored_label(BAD(), e);
                }

                ui.separator();
                heading(ui, t!("Normalisation LUFS"));
                form(ui, t!("Normalisation automatique"), |ui| {
                    check(ui, &mut st.normalize_enabled, t!("Normaliser toutes les pistes à l'antenne"));
                });
                if st.normalize_enabled {
                    form(ui, t!("Niveau cible"), |ui| {
                        ui.spacing_mut().slider_width = 220.0;
                        ui.add(egui::Slider::new(&mut st.normalize_lufs, -24.0..=-6.0).step_by(0.5).suffix(" LUFS"))
                    });
                }
                small_hint(ui, t!("Les 4 prochains titres sont analysés à l'avance (norme ITU-R BS.1770-4 / EBU R128). Le niveau LUFS est mémorisé dans chaque chanson pour éviter tout recalcul."));

                ui.separator();
                small_hint(ui, t!("Toutes les sorties diffusent à 100 % (pas de volume général logiciel)."));
                for e in [&self.audio.error, &self.monitor.error, &self.cart_out.error].into_iter().flatten() {
                    ui.colored_label(BAD(), e);
                }
                if !self.audio.available() {
                    ui.colored_label(BAD(), t!("La sortie audio n'est pas disponible : la diffusion est simulée."));
                }
                if refresh {
                    // Une carte rebranchée est reprise tout de suite.
                    if self.audio.error.is_some() {
                        self.audio.change(self.screenshot.is_some(), &st.output_device);
                    }
                    if !self.monitor.available() {
                        self.monitor = crate::audio::Audio::monitor(self.screenshot.is_some(), &st.preview_device);
                    }
                    if !self.cart_out.available() {
                        self.cart_out = crate::audio::Audio::carts(self.screenshot.is_some(), &st.cart_device);
                    }
                    self.bus.retry();
                    if self.final_mon.is_none() {
                        self.final_mon_key = None;
                    }
                    self.w.cached_outs = crate::audio::output_devices();
                    self.w.cached_ins = crate::audio::input_devices();
                    self.w.cached_capture = crate::streaming::capture_devices();
                }
                ui.separator();
                heading(ui, t!("Détecteur de silence"));
                hint(ui, t!("Quand la chanson, le jingle ou le stream en cours de lecture ne donne plus aucun son, RT One passe à l'objet suivant de la playlist."));
                form(ui, t!("Détecteur"), |ui| check(ui, &mut st.silence_enabled, t!("Passer au suivant en cas de silence")));
                form(ui, t!("Durée du silence"), |ui| {
                    ui.add_enabled(st.silence_enabled, egui::Slider::new(&mut st.silence_secs, 3..=120).suffix(" s"));
                });
                hint(ui, t!("Actif en mode AUTOMATIQUE seulement, s'il reste un objet dans la playlist. Le compte repart à zéro dès qu'un son revient, et après une pause."));
                hint(ui, t!("Les objets « Attente » ne sont pas concernés. Un tapis, une voix ou une cartouche qu'on entend à l'antenne n'est pas un silence."));
                hint(ui, t!("Un stream coupé de sa source suit aussi le délai de sa propre fiche : le plus court des deux l'emporte."));
            }
            CfgPage::Music => {
                heading(ui, t!("Rotation de secours"));
                form(ui, t!("Playlist ou modèle"), |ui| {
                    let kind = |p: &SavedPlaylist| match p.kind {
                        PlaylistKind::Template => t!(" (modèle)"),
                        PlaylistKind::Archived => t!(" (archive)"),
                        PlaylistKind::Trashed => t!(" (corbeille)"),
                        PlaylistKind::Scheduled => "",
                    };
                    const NONE: &str = k!("Aucune : générateur automatique");
                    let cur = st.fallback_loop.map(|id| self.db.playlists.iter().find(|p| p.id == id));
                    let shown = match cur {
                        None => tr(NONE).to_string(),
                        Some(Some(p)) => format!("{}{}", p.title, kind(p)),
                        Some(None) => t!("Playlist supprimée").into(),
                    };
                    egui::ComboBox::from_id_salt("fallback").selected_text(shown).width(360.0).truncate().show_ui(ui, |ui| {
                        ui.selectable_value(&mut st.fallback_loop, None, tr(NONE));
                        for p in self.db.playlists.iter().filter(|p| p.kind != PlaylistKind::Trashed) {
                            ui.selectable_value(&mut st.fallback_loop, Some(p.id), format!("{}{}", p.title, kind(p)));
                        }
                    });
                    if matches!(cur, Some(None)) {
                        ui.colored_label(REC_HOVER(), t!("Cette playlist n'existe plus : le générateur automatique prendra le relais."));
                    }
                });
                hint(ui, t!("En AUTOMATIQUE, jouée en boucle quand il n'y a plus rien à diffuser et qu'aucune playlist en boucle ne tourne."));
                ui.separator();
                heading(ui, t!("Corbeille des playlists"));
                check(ui, &mut st.bin_expired, t!("Mettre automatiquement les playlists expirées à la corbeille"));
                if st.bin_expired {
                    hint(ui, t!("Vérifié chaque jour : celles dont la dernière date est passée. Elles vont dans la corbeille de l'éditeur de playlists."));
                }
                form(ui, t!("Supprimer définitivement après (0 = jamais)"), |ui| ui.add_sized(vec2(90.0, 28.0), egui::DragValue::new(&mut st.bin_days).range(0..=3650).suffix(t!(" jours"))));
                hint(ui, t!("Nombre de jours passés dans la corbeille avant qu'une playlist soit effacée automatiquement, sans retour possible. Vérifié au démarrage puis chaque jour ; celles qui servent encore (rotation de secours, événement, modèle intégré dans une liste) sont gardées."));
                ui.separator();
                heading(ui, t!("Playlist en retard"));
                check(ui, &mut st.catch_up, t!("Rattraper une playlist en retard après une coupure"));
                hint(ui, t!("Si RT One s'arrête puis revient alors qu'une playlist programmée devrait passer, elle reprend au titre dont l'heure prévue est la plus proche, et non au début. Exemple : prévue à 20:00, retour à 20:15, elle reprend au titre prévu vers 20:15."));
                hint(ui, t!("Jamais pour une playlist en boucle. RT One doit être en AUTOMATIQUE à son retour ; sinon, il vous demande quoi faire."));
                ui.separator();
                heading(ui, t!("Rotation Hits"));
                form(ui, t!("Durée par défaut"), |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut st.hit_rotation_days).range(1..=365).suffix(t!(" jours")));
                        let weeks = st.hit_rotation_days as f32 / 7.0;
                        small_label(ui, &tf!("(≈ {:.1} sem. — redevient ensuite une chanson normale)", weeks));
                    });
                });
                ui.separator();
                heading(ui, t!("Délais entre deux diffusions"));
                hint(ui, t!("En heures, décimales possibles (1.5 = 1 h 30). Zéro désactive la règle."));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    form(ui, t!("Même artiste pas avant"), |ui| delay_edit(ui, &mut st.artist_sep_min, 168.0));
                    form(ui, t!("Même album pas avant"), |ui| delay_edit(ui, &mut st.album_sep_min, 168.0));
                    form(ui, t!("Même titre pas avant"), |ui| delay_edit(ui, &mut st.title_sep_min, 168.0));
                });
                ui.separator();
                heading(ui, t!("Règle de la veille"));
                hint(ui, t!("Évite qu'une chanson repasse aux mêmes heures d'un jour à l'autre."));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    form(ui, t!("Avant l'heure de la veille"), |ui| delay_edit(ui, &mut st.eve_before_min, 11.0));
                    form(ui, t!("Après l'heure de la veille"), |ui| delay_edit(ui, &mut st.eve_after_min, 11.0));
                });
                let (before, after) = (st.eve_before_min as i64, st.eve_after_min as i64);
                if before > 0 || after > 0 {
                    let hm = |min: i64| engine::fmt_hm(min.rem_euclid(1440) as u32);
                    hint(ui, &tf!("Exemple : une chanson diffusée hier à 15:00 ne repasse pas aujourd'hui entre {} et {}.", hm(900 - before), hm(900 + after)));
                }
                ui.separator();
                heading(ui, t!("Solution de repli"));
                hint(ui, t!("Si aucune chanson ne respecte toutes les règles, les délais sont d'abord réduits de moitié, puis au quart. S'il n'y en a toujours pas, la solution de repli choisit la chanson."));
                check(ui, &mut st.rescue_on, t!("Utiliser une solution de repli"));
                if st.rescue_on {
                    rescue_edit(ui, &mut st.rescue, &styles, &self.db.songs);
                    hint(ui, t!("Ces chansons passent sans aucun délai ni règle de la veille. Seuls leurs propres mois, jours et heures autorisés restent respectés."));
                } else {
                    hint(ui, t!("Sans elle, les délais sont ignorés : la chanson garde le style demandé, mais peut repasser trop tôt."));
                }
                hint(ui, t!("Chaque tirage impossible est noté dans Configuration > Log, avec le jour, l'heure et les critères."));
            }
            CfgPage::Mixages => {
                ui.spacing_mut().slider_width = 220.0;
                heading(ui, t!("Fondus de sortie"));
                form(ui, t!("Courbe des fondus de sortie"), |ui| {
                    egui::ComboBox::from_id_salt("fc").selected_text(st.fade_curve.label()).width(220.0).show_ui(ui, |ui| {
                        for c in FadeCurve::ALL {
                            ui.selectable_value(&mut st.fade_curve, c, c.label());
                        }
                    });
                });
                // Aperçu de la courbe.
                let (r, _) = ui.allocate_exact_size(vec2(340.0, 110.0), Sense::hover());
                let p = ui.painter_at(r);
                p.rect_filled(r, 8.0, FIELD());
                let g = r.shrink(8.0);
                let pts: Vec<egui::Pos2> = (0..=60)
                    .map(|i| {
                        let t = i as f64 / 60.0;
                        pos2(g.left() + g.width() * t as f32, g.bottom() - g.height() * st.fade_curve.gain(t) as f32)
                    })
                    .collect();
                p.add(egui::Shape::line(pts, Stroke::new(2.0_f32, ACCENT_TEXT())));
                p.text(r.right_top() + vec2(-8.0, 6.0), Align2::RIGHT_TOP, t!("Aperçu du fondu de sortie"), reg(11.0), MUTED());
                form(ui, t!("Fade out par défaut"), |ui| ui.add(egui::Slider::new(&mut st.default_fade, 0.0..=10.0).step_by(0.1).suffix(" s")));
                small_hint(ui, t!("Appliqué automatiquement à toutes les chansons qui n'ont pas de fondu personnalisé."));
                ui.separator();
                heading(ui, t!("Voix et fond musical"));
                form(ui, t!("Volume de fond pendant un voice outro/track/intro"), |ui| ui.add(egui::Slider::new(&mut st.bg_volume, 0..=100).suffix(" %")));
                form(ui, t!("Durée du fade in/out du fondu en arrière-plan"), |ui| ui.add(egui::Slider::new(&mut st.bg_fade, 0.1..=5.0).step_by(0.1).suffix(" s")));
                form(ui, t!("Courbe de la baisse du fond sonore"), |ui| {
                    egui::ComboBox::from_id_salt("dc").selected_text(st.duck_curve.label()).width(220.0).show_ui(ui, |ui| {
                        for c in FadeCurve::ALL {
                            ui.selectable_value(&mut st.duck_curve, c, c.label());
                        }
                    });
                });
                ui.separator();
                crate::stretch::config(ui, st);
            }
            CfgPage::Publicite => {
                heading(ui, t!("Protection des publicités à l'antenne"));
                hint(ui, t!("Empêche les suppressions accidentelles ou non autorisées des publicités et séquences publicitaires dans la playlist à l'antenne."));
                ui.add_space(6.0);
                check(ui, &mut st.ads_as_block, t!("Traiter chaque séquence publicitaire comme un bloc unique"));
                small_hint(ui, t!("Il devient impossible de supprimer un seul spot ou jingle d'une séquence pub : seule la séquence entière peut être retirée."));
                ui.separator();
                check(ui, &mut st.ads_lock_delete, t!("Empêcher la suppression des publicités"));
                small_hint(ui, t!("Bloque la suppression des spots et séquences publicitaires à l'antenne (bouton ×, touche Suppr, menu contextuel). « Vider » conserve aussi les publicités."));
                ui.add_space(8.0);
                heading(ui, t!("Publicités en retard"));
                check(ui, &mut st.ads_single, t!("Empêcher les publicités multiples"));
                small_hint(ui, t!("Quand une publicité est appelée alors qu'une autre attend encore son tour, la nouvelle prend sa place. Exemple : une émission déborde, seules les publicités de 17 h passent, pas celles de 16 h puis celles de 17 h."));
                small_hint(ui, t!("Une publicité déjà commencée va jusqu'au bout. Celles que vous avez insérées à la main, ou qui font partie d'une playlist, restent en place."));
            }
            CfgPage::Rotation => {
                form(ui, t!("Appréciation jouée par le générateur"), |ui| rating_range(ui, st));
                ui.separator();
                heading(ui, t!("Horloge des catégories"));
                small_label(ui, t!("Ordre répété chaque heure"));
                let cats = st.categories.clone();
                let mut remove = None;
                egui::Grid::new("clock").num_columns(2).spacing(vec2(24.0, 6.0)).show(ui, |ui| {
                    for (i, c) in st.clock.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{:2}", i + 1)).font(mono(12.0)).color(MUTED()));
                            egui::ComboBox::from_id_salt(("clk", i)).selected_text(c.clone()).width(180.0).show_ui(ui, |ui| {
                                for o in &cats {
                                    ui.selectable_value(c, o.clone(), o);
                                }
                            });
                            if mini(ui, G_X, t!("Retirer cette position")) {
                                remove = Some(i);
                            }
                        });
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
                if let Some(i) = remove {
                    st.clock.remove(i);
                }
                if push(ui, &tf!("{G_PLUS}  Ajouter une position")) {
                    st.clock.push(cats.first().cloned().unwrap_or_default());
                }
            }
            CfgPage::Daypart => {
                heading(ui, t!("Délais entre deux diffusions"));
                hint(ui, t!("En heures, décimales possibles (1.5 = 1 h 30). Zéro désactive la règle."));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    form(ui, t!("Même artiste pas avant"), |ui| delay_edit(ui, &mut st.artist_sep_min, 168.0));
                    form(ui, t!("Même album pas avant"), |ui| delay_edit(ui, &mut st.album_sep_min, 168.0));
                    form(ui, t!("Même titre pas avant"), |ui| delay_edit(ui, &mut st.title_sep_min, 168.0));
                });
                ui.separator();
                heading(ui, t!("Règle de la veille"));
                hint(ui, t!("Évite qu'une chanson repasse aux mêmes heures d'un jour à l'autre."));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    form(ui, t!("Avant l'heure de la veille"), |ui| delay_edit(ui, &mut st.eve_before_min, 11.0));
                    form(ui, t!("Après l'heure de la veille"), |ui| delay_edit(ui, &mut st.eve_after_min, 11.0));
                });
                let (before, after) = (st.eve_before_min as i64, st.eve_after_min as i64);
                if before > 0 || after > 0 {
                    let hm = |min: i64| engine::fmt_hm(min.rem_euclid(1440) as u32);
                    hint(ui, &tf!("Exemple : une chanson diffusée hier à 15:00 ne repasse pas aujourd'hui entre {} et {}.", hm(900 - before), hm(900 + after)));
                }
                if hints() {
                    ui.separator();
                }
                hint(ui, t!("Si aucune chanson ne respecte toutes les règles, les délais sont réduits de moitié, puis au quart, puis ignorés, pour ne jamais laisser de blanc à l'antenne."));
            }
            CfgPage::Listes => {
                hint(ui, t!("Les styles musicaux se gèrent désormais directement dans les options d'une chanson (vous pouvez saisir un nouveau style à la volée, il apparaît ensuite partout)."));
                ui.add_space(8.0);
                let cw = (w * 0.5).clamp(240.0, 360.0);
                ui.vertical(|ui| {
                    ui.set_width(cw);
                    ui.spacing_mut().item_spacing = vec2(2.0, 4.0);
                    heading(ui, t!("Langues"));
                    let mut remove = None;
                    for (i, v) in st.languages.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            field(ui, v, cw - 32.0, "", false);
                            if mini(ui, G_X, t!("Retirer")) {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        st.languages.remove(i);
                    }
                    if push(ui, &tf!("{G_PLUS}  Ajouter")) {
                        st.languages.push(t!("Nouvelle").into());
                    }
                });
            }
            CfgPage::Dossiers => {
                heading(ui, t!("Dossiers des fichiers audio (recherche rapide)"));
                hint(ui, t!("Répertorie tous les dossiers contenant vos fichiers sonores (chansons, jingles, voice tracks, publicités). Si un fichier est déplacé, RT One le retrouve automatiquement ici. Si un fichier provient d'un dossier absent de la liste, ce dossier est réajouté automatiquement."));
                ui.add_space(4.0);
                let now_ts = crate::ntp::now().timestamp();
                let mut remove = None;
                let mut dirs_changed = false;
                let mut ordered: Vec<(usize, &String)> = st.music_folders.iter().enumerate().collect();
                ordered.sort_by_key(|(_, f)| folder_sort_key(f));
                for (i, f) in ordered {
                    let age = folder_used(st, f).map(|ts| {
                        let d = ((now_ts - ts) / 86_400).max(0);
                        if d == 0 { t!("aujourd'hui").to_string() } else { tf!("il y a {d} j") }
                    }).unwrap_or_else(|| t!("non utilisé").into());
                    ui.horizontal(|ui| {
                        path_box(ui, f, w - 134.0);
                        ui.label(RichText::new(age).font(mono(10.5)).color(MUTED()));
                        if mini(ui, G_X, t!("Retirer ce dossier de la liste")) {
                            remove = Some(i);
                        }
                    });
                }
                if st.music_folders.is_empty() {
                    note(ui, t!("Aucun dossier pour l'instant."));
                }
                if let Some(i) = remove {
                    let removed = st.music_folders.remove(i);
                    st.folder_last_used.remove(&removed);
                    dirs_changed = true;
                }
                ui.horizontal(|ui| {
                    if let Some(d) = crate::pick::new("music_folder").folder(push(ui, &tf!("{G_PLUS}  Ajouter un dossier"))) {
                        let s = d.to_string_lossy().to_string();
                        match add_folder(st, &s, now_ts) {
                            Some(root) => self.status = tf!("Dossier déjà compris dans « {root} » : rien à ajouter"),
                            None => dirs_changed = true,
                        }
                    }
                });
                ui.separator();
                if btn(ui, Look::Neutral, t!("Optimiser la liste"), vec2(0.0, 30.0), !st.music_folders.is_empty())
                    .on_hover_text(t!("Retire de la liste les dossiers qui n'ont pas servi depuis 60 jours, et les sous-dossiers d'un dossier déjà présent. Aucun fichier n'est effacé du disque"))
                    .clicked()
                {
                    let (n, m) = (optimize_folders(st, now_ts, FOLDER_DAYS).len(), merge_folders(st).len());
                    self.status = tf!("Optimisation : {n} dossier(s) inactif(s) et {m} sous-dossier(s) en double retiré(s)");
                    dirs_changed = true;
                }
                check(ui, &mut st.folders_auto, t!("Optimiser automatiquement toutes les 24 heures"));
                hint(ui, t!("Le tri automatique ne retire qu'un dossier inutilisé depuis plus de 400 jours : un dossier de saison reste d'une année à l'autre."));
                hint(ui, t!("Retire de cette liste les sous-dossiers d'un dossier déjà présent, puisqu'il est fouillé avec tout ce qu'il contient, et les dossiers qui n'ont pas servi depuis 60 jours. Aucun fichier n'est effacé du disque. Un dossier principal reste tant qu'un de ses sous-dossiers sert. RT One ne cherche plus de sons dans un dossier inactif retiré : ajoutez-le de nouveau s'il en faut."));
                if dirs_changed {
                    self.folders_changed();
                }
            }
            CfgPage::Webcast => {
                let station_name = self.db.settings.station.clone();
                let cur_pl = self.engine.current_playlist.clone();
                let wc = &mut self.db.webcast;
                webcast_source(ui, &wc.capture_device);
                ui.separator();
                heading(ui, t!("Titrage envoyé aux encodeurs"));
                form(ui, t!("Format du titrage (balises entre %)"), |ui| {
                    field(ui, &mut wc.metadata_template, 480.0, "%artist% - %title%", false);
                });
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                    for (tag, desc) in [
                        ("%artist%", t!("Interprète")),
                        ("%title%", t!("Titre")),
                        ("%album%", t!("Album")),
                        ("%year%", t!("Année")),
                        ("%style%", t!("Style")),
                        ("%playlist%", t!("Playlist en cours")),
                        ("%station%", t!("Station")),
                        ("%date%", t!("Date")),
                        ("%time%", t!("Heure")),
                        ("%datetime%", t!("Date et heure")),
                    ] {
                        if btn(ui, Look::Ghost, tag, vec2(0.0, 24.0), true).on_hover_text(desc).clicked() {
                            if !wc.metadata_template.is_empty() && !wc.metadata_template.ends_with(' ') {
                                wc.metadata_template.push(' ');
                            }
                            wc.metadata_template.push_str(tag);
                        }
                    }
                });
                let preview = crate::streaming::format_metadata(
                    &wc.metadata_template,
                    "Daft Punk",
                    "Instant Crush",
                    "Random Access Memories",
                    2013,
                    "Pop / Electro",
                    if cur_pl.is_empty() { t!("Matinale") } else { &cur_pl },
                    &station_name,
                );
                small_label(ui, &tf!("Aperçu : {preview}"));
                ui.separator();
                heading(ui, t!("Métadonnées du fichier ou du flux externe"));
                form(ui, t!("Nom de la chaîne"), |ui| field(ui, &mut wc.name, 480.0, "", false));
                form(ui, t!("Description"), |ui| field(ui, &mut wc.description, 480.0, "", false));
                form(ui, t!("Genre"), |ui| field(ui, &mut wc.genre, 480.0, "", false));
                form(ui, t!("Home page"), |ui| field(ui, &mut wc.homepage, 480.0, "", false));
                ui.separator();
                ffmpeg_box(ui, &mut wc.ffmpeg, w);
            }
            CfgPage::Monitor => {
                if self.w.cached_outs.is_empty() {
                    self.w.cached_outs = crate::audio::output_devices();
                }
                let outs = self.w.cached_outs.clone();
                let wc = &mut self.db.webcast;
                heading(ui, t!("Sortie de pré-écoute du signal final"));
                let mon_lbl = if wc.monitor_output_device.is_empty() {
                    t!("Aucune (désactivé)").to_string()
                } else {
                    wc.monitor_output_device.clone()
                };
                form(ui, t!("Carte son de pré-écoute de sortie (signal final mixé)"), |ui| {
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("wcmon").selected_text(mon_lbl).width(420.0).show_ui(ui, |ui| {
                            ui.selectable_value(&mut wc.monitor_output_device, String::new(), t!("Aucune (désactivé)"));
                            for d in &outs {
                                ui.selectable_value(&mut wc.monitor_output_device, d.clone(), device_label(d));
                            }
                        });
                        if btn(ui, Look::Neutral, t!("Rafraîchir"), vec2(0.0, 26.0), true).clicked() {
                            self.w.cached_outs = crate::audio::output_devices();
                            // Une carte rebranchée est reprise tout de suite.
                            if self.final_mon.is_none() {
                                self.final_mon_key = None;
                            }
                        }
                    });
                });
                hint(ui, t!("Fait entendre sur une carte dédiée le son de la carte d'acquisition webcast (page Audio)."));
                if !self.final_mon_err.is_empty() {
                    ui.colored_label(BAD(), &self.final_mon_err);
                }
                ui.add_space(6.0);
                check(ui, &mut wc.dsp.apply_monitor, t!("Appliquer le traitement VST (MasterMe / Stereo Tools)"));
                if wc.dsp.apply_monitor && self.final_mon.is_some() {
                    vst_status(ui, &self.bus.vst);
                }
            }
            CfgPage::Dsp => self.dsp_page(ui, w),
            CfgPage::Couleurs => self.colors_page(ui, w),
            CfgPage::Raccourcis => self.controls_page(ui, w),
            CfgPage::Actions => self.actions_page(ui, w),
            CfgPage::Ai => self.ai_page(ui, w),
            CfgPage::AiPrompts => self.ai_prompts_page(ui, w),
            CfgPage::Stretch => crate::stretch::config(ui, st),
            CfgPage::Silence => {
                heading(ui, t!("Silence à l'antenne"));
                hint(ui, t!("Quand la chanson, le jingle ou le stream en cours de lecture ne donne plus aucun son, RT One passe à l'objet suivant de la playlist."));
                form(ui, t!("Détecteur"), |ui| check(ui, &mut st.silence_enabled, t!("Passer au suivant en cas de silence")));
                form(ui, t!("Durée du silence"), |ui| {
                    ui.add_enabled(st.silence_enabled, egui::Slider::new(&mut st.silence_secs, 3..=120).suffix(" s"));
                });
                if hints() {
                    ui.separator();
                }
                hint(ui, t!("Actif en mode AUTOMATIQUE seulement, s'il reste un objet dans la playlist. Le compte repart à zéro dès qu'un son revient, et après une pause."));
                hint(ui, t!("Les objets « Attente » ne sont pas concernés. Un tapis, une voix ou une cartouche qu'on entend à l'antenne n'est pas un silence."));
                hint(ui, t!("Un stream coupé de sa source suit aussi le délai de sa propre fiche : le plus court des deux l'emporte."));
            }
            CfgPage::Encoders => self.encoders_page(ui, w),
            CfgPage::Audience => self.audience_page(ui, w),
            CfgPage::Quotas => self.quota_page(ui, w),
            CfgPage::Ftp => self.ftp_page(ui, w),
            CfgPage::Log => self.log_page(ui, w),
            CfgPage::Verrouillage => self.lock_page(ui, w),
            CfgPage::Remote => self.remote_page(ui, w),
            CfgPage::BugReport => self.bug_report_page(ui, w),
            CfgPage::APropos => {
                heading(ui, t!("À propos de RT One"));
                form(ui, t!("Application"), |ui| {
                    ui.label(RichText::new("RT One").font(bold(13.5)).color(TEXT()));
                });
                form(ui, t!("Version installée"), |ui| {
                    ui.label(
                        RichText::new(crate::updater::display_version(crate::updater::CURRENT_VERSION))
                            .font(bold(13.5))
                            .color(TEXT()),
                    );
                });
                form(ui, t!("Auteur"), |ui| {
                    ui.label(RichText::new(t!("Projet réalisé par Mr Mazure")).font(bold(13.0)).color(TEXT()));
                });
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                heading(ui, t!("Remerciements"));
                note(ui, t!("Merci à Cédric Rocky et ManéstRadio."));
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                heading(ui, t!("Composants et dépendances"));
                note(ui, t!("RT One s'appuie sur les outils et bibliothèques open-source suivants :"));
                ui.add_space(4.0);
                let deps: [(&str, &str); 6] = [
                    (t!("Langage & interface"), "Rust  ·  egui  ·  eframe"),
                    (t!("Time stretch"), "Signalsmith Stretch  ·  Signalsmith Linear"),
                    (t!("Audio & formats"), "FFmpeg  ·  rodio  ·  symphonia  ·  lofty  ·  hound"),
                    (t!("MIDI & plugins"), "midir  ·  vst3"),
                    (t!("Réseau & données"), "ureq  ·  suppaftp  ·  rustls  ·  webpki-roots  ·  serde  ·  serde_json  ·  zip  ·  chrono  ·  image  ·  rfd"),
                    (t!("Polices & icônes"), "Barlow  ·  IBM Plex Mono  ·  Noto Sans JP  ·  Phosphor Icons"),
                ];
                for (cat, list) in deps {
                    form(ui, cat, |ui| {
                        ui.label(RichText::new(list).font(reg(12.0)).color(SOFT()));
                    });
                }
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                heading(ui, t!("Mises à jour"));
                hint(
                    ui,
                    t!("RT One vérifie automatiquement au démarrage si une version plus récente est disponible sur le serveur. Vous pouvez également lancer une recherche manuelle ci-dessous."),
                );
                ui.add_space(6.0);
                let checking = self.updater.running();
                let btn_label = if checking {
                    tf!("{G_REFRESH}  Recherche en cours…")
                } else {
                    tf!("{G_REFRESH}  Rechercher une mise à jour")
                };
                if btn(ui, Look::Primary, &btn_label, vec2(0.0, 34.0), !checking).clicked() {
                    self.updater.check(true);
                }
                ui.add_space(8.0);
                match self.updater.state.clone() {
                    crate::updater::UpdateState::Idle => {
                        small_label(ui, t!("Aucune vérification effectuée pour le moment."));
                    }
                    crate::updater::UpdateState::Checking => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            small_label(ui, t!("Consultation du serveur radiotools.be…"));
                        });
                    }
                    crate::updater::UpdateState::UpToDate { checked_at } => {
                        ui.colored_label(
                            OK(),
                            tf!("{G_CHECK}  Vous utilisez la dernière version (vérifié à {checked_at})."),
                        );
                    }
                    crate::updater::UpdateState::Available { info, checked_at } => {
                        ui.colored_label(
                            ACCENT(),
                            tf!(
                                "Nouvelle version disponible : {} (vérifié à {checked_at})",
                                crate::updater::display_version(&info.version)
                            ),
                        );
                        let mut details = Vec::new();
                        if !info.file.is_empty() {
                            details.push(info.file.clone());
                        }
                        if let Some(sz) = info.size {
                            details.push(crate::updater::format_size(sz));
                        }
                        if let Some(date) = &info.date {
                            if !date.is_empty() {
                                details.push(tf!("publiée le {date}"));
                            }
                        }
                        if !details.is_empty() {
                            small_label(ui, &details.join("  —  "));
                        }
                        info.print(ui);
                        ui.add_space(4.0);
                        if btn(ui, Look::Primary, t!("Télécharger la mise à jour"), vec2(0.0, 34.0), true).clicked() {
                            crate::updater::open_download(&info.url);
                        }
                    }
                    crate::updater::UpdateState::Error(err) => {
                        ui.colored_label(BAD(), tf!("Impossible de vérifier les mises à jour : {err}"));
                    }
                }
            }
            CfgPage::Sauvegarde => {
                heading(ui, t!("Sauvegarde automatique des données"));
                hint(ui, t!("Archive toute la configuration : chansons, jingles, playlists, publicités, événements, agendas, réglages, plugins VST, réponses de l'IA, auditeurs. Les fichiers audio n'y sont pas."));
                hint(ui, t!("Elle se fait chaque jour à minuit. Si RT One est fermé à ce moment-là, elle se fait au lancement suivant."));
                ui.spacing_mut().slider_width = 260.0;
                form(ui, t!("Conserver pendant"), |ui| ui.add(egui::Slider::new(&mut st.backup_keep_days, 1..=365).suffix(t!(" jours"))));
                hint(ui, t!("Les archives plus anciennes sont supprimées après chaque nouvelle sauvegarde réussie."));
                let dir = crate::backup::dir();
                form(ui, t!("Dossier"), |ui| path_box(ui, &dir.to_string_lossy(), w));
                let busy = self.backup.running();
                let mut now = false;
                ui.horizontal(|ui| {
                    now = btn(ui, Look::Primary, if busy { t!("Sauvegarde en cours...") } else { t!("Sauvegarder maintenant") }, vec2(0.0, 34.0), !busy).clicked();
                    if btn(ui, Look::Neutral, &tf!("{G_FOLDER}  Ouvrir le dossier"), vec2(0.0, 34.0), true).clicked() {
                        crate::airlog::open_folder(&dir);
                    }
                });
                match self.backup.last {
                    Some(d) => small_label(ui, &tf!("Dernière sauvegarde : {}  ·  {} archive(s)", d.format("%d/%m/%Y à %H:%M"), self.backup.count)),
                    None => small_label(ui, t!("Aucune sauvegarde pour l'instant : la première se fait une minute après le lancement.")),
                };
                if !self.backup.error.is_empty() {
                    ui.colored_label(BAD(), tf!("Dernière tentative en échec : {}", self.backup.error));
                }
                ui.separator();
                let act = crate::restore::buttons(ui, busy);
                if now {
                    self.start_backup();
                }
                match act {
                    Some(true) => self.w.restore.ask_export(),
                    Some(false) => self.pick_restore(),
                    None => {}
                }
            }
            CfgPage::Pige => {
                let source = self.db.webcast.capture_device.clone();
                let codecs = crate::ffmpeg::Codecs::of(&self.db.webcast.ffmpeg);
                let lg = &mut self.db.webcast.logger;
                let running = self.logger.is_some();
                check(ui, &mut lg.enabled, t!("Activer (démarre avec le logiciel)"));
                webcast_source(ui, &source);
                ui.separator();
                form(ui, t!("Codec"), |ui| {
                    ui.horizontal(|ui| {
                        crate::recorder::codec_list(ui, "lgc", 130.0, &mut lg.codec, &Codec::ALL, |c| codecs.file_error(c), "");
                        if !lg.codec.lossless() {
                            egui::ComboBox::from_id_salt("lgb").selected_text(format!("{}k", lg.bitrate)).width(80.0).show_ui(ui, |ui| {
                                for b in [16, 24, 32, 48, 64, 96, 128, 192] {
                                    ui.selectable_value(&mut lg.bitrate, b, format!("{}k", b));
                                }
                            });
                        }
                        check(ui, &mut lg.mono, t!("Mono"));
                    });
                });
                let lack = codecs.file_error(lg.codec);
                if let Some(e) = &lack {
                    ui.colored_label(BAD(), e);
                }
                check(ui, &mut lg.apply_dsp, t!("Appliquer le traitement VST (MasterMe / Stereo Tools)"));
                ui.separator();
                form(ui, t!("Dossier"), |ui| {
                    ui.horizontal(|ui| {
                        path_box(ui, &lg.folder, w - 130.0);
                        if let Some(d) = crate::pick::new("pige").folder(push(ui, &tf!("{G_FOLDER}  Choisir..."))) {
                            lg.folder = d.to_string_lossy().to_string();
                        }
                    });
                });
                ui.spacing_mut().slider_width = 260.0;
                form(ui, t!("Fermer le fichier après"), |ui| ui.add(egui::Slider::new(&mut lg.split_hours, 1..=24).suffix(t!(" heure(s)"))));
                form(ui, t!("Conserver pendant"), |ui| ui.add(egui::Slider::new(&mut lg.keep_days, 1..=365).suffix(t!(" jours"))));
                hint(ui, t!("Un nouveau fichier est créé à chaque tranche horaire (ex. Pige_2026-12-24_14h00). Les fichiers plus anciens que la durée de conservation sont supprimés automatiquement."));
                ui.separator();
                let cfg = lg.clone();
                ui.horizontal(|ui| {
                    if running {
                        if btn(ui, Look::Danger, &tf!("{G_STOP}  Arrêter la pige"), vec2(0.0, 34.0), true).clicked() {
                            self.logger = None;
                        }
                    } else if btn(ui, Look::Primary, &tf!("{G_RECORD}  Démarrer la pige maintenant"), vec2(0.0, 34.0), lack.is_none()).clicked() {
                        self.start_logger();
                    }
                    if btn(ui, Look::Neutral, t!("Purger les anciens fichiers"), vec2(0.0, 34.0), true).clicked() {
                        self.w.confirm_purge_logger = true;
                    }
                    if btn(ui, Look::Neutral, &tf!("{G_FOLDER}  Ouvrir le dossier"), vec2(0.0, 34.0), true).clicked() {
                        crate::airlog::open_folder(std::path::Path::new(&cfg.folder));
                    }
                });
                if let Some(l) = &self.logger {
                    ui.colored_label(OK(), l.status.lock().unwrap_or_else(|e| e.into_inner()).clone());
                    if self.db.webcast.logger.apply_dsp {
                        vst_status(ui, &self.bus.vst);
                    }
                }
                if self.w.confirm_purge_logger {
                    let mut open = true;
                    let mut do_purge = false;
                    let mut close = false;
                    dialog(t!("Confirmer la purge de la pige"), vec2(440.0, 190.0))
                        .id(egui::Id::new("confirm_purge_logger"))
                        .open(&mut open)
                        .show(ui.ctx(), |ui| {
                            ui.set_width(400.0);
                            ui.label(RichText::new(tf!(
                                "Supprimer définitivement les fichiers de pige plus anciens que {} jour(s) dans :\n{}",
                                cfg.keep_days, cfg.folder
                            )).color(TEXT()));
                            ui.add_space(12.0);
                            ui.horizontal(|ui| {
                                right(ui, |ui| {
                                    if btn(ui, Look::Danger, t!("Purger définitivement"), vec2(0.0, 34.0), true).clicked() {
                                        do_purge = true;
                                        close = true;
                                    }
                                    if btn(ui, Look::Neutral, t!("Annuler"), vec2(0.0, 34.0), true).clicked() {
                                        close = true;
                                    }
                                });
                            });
                        });
                    if do_purge {
                        let n = crate::streaming::purge_old(&cfg);
                        self.status = tf!("{} fichier(s) de pige supprimé(s)", n);
                    }
                    if !open || close {
                        self.w.confirm_purge_logger = false;
                    }
                }
            }
        }
        restart_audio
    }

    fn net_box(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        ui.separator();
        heading(ui, t!("Liaison internet"));
        check(ui, &mut self.db.settings.net_watch, t!("Prévenir quand internet ne répond plus"));
        hint(ui, t!("RT One vérifie toutes les 12 secondes que l'une de trois adresses publiques répond (Cloudflare, Google, Quad9), sans rien leur envoyer. Au retour d'internet, les encodeurs se reconnectent aussitôt. Un encodeur qui n'a pas pu démarrer réessaie toutes les 15 secondes."));
    }

    fn encoders_page(&mut self, ui: &mut Ui, w: f32) {
        ffmpeg_box(ui, &mut self.db.webcast.ffmpeg, w);
        ui.separator();
        let n = self.db.webcast.encoders.len();
        while self.encoders.len() < n {
            self.encoders.push(None);
        }
        ui.horizontal(|ui| {
            heading(ui, t!("Encodeurs"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if push(ui, &tf!("{G_PLUS}  Ajouter un encodeur")) {
                    self.db.webcast.encoders.push(EncoderCfg::default());
                    self.encoders.push(None);
                    self.w.enc_sel = self.db.webcast.encoders.len() - 1;
                }
                if btn(ui, Look::Ghost, &tf!("{G_TRASH}  Supprimer"), vec2(0.0, 30.0), n > 0 && !self.encoder_on(self.w.enc_sel.min(n - 1))).on_disabled_hover_text(t!("Arrêtez d'abord cet encodeur")).clicked() {
                    let i = self.w.enc_sel.min(n - 1);
                    let gone = self.db.webcast.encoders.remove(i);
                    if self.encoders.remove(i).is_some() {
                        self.w.cfg_undo.cut.push(gone.server());
                    }
                    let retry = std::mem::take(&mut self.enc_watch.retry);
                    self.enc_watch.forget();
                    self.enc_watch.retry = retry.into_iter().filter(|r| r.0 != i).map(|(k, r)| (if k > i { k - 1 } else { k }, r)).collect();
                    self.w.enc_sel = 0;
                }
            });
        });
        let n = self.db.webcast.encoders.len();
        let widths = widgets::col_widths(&[34.0, 40.0, -1.0, -1.0, -1.3, 110.0, 52.0], w);
        widgets::header_row(ui, &["", "^#", t!("Type"), t!("Profil"), t!("Serveur"), t!("État"), "^VST"], &widths, None);
        let mut clicked = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for i in 0..n {
                let e = &self.db.webcast.encoders[i];
                let cells = [
                    Cell::icon((widgets::glyph(Icon::Antenna), self.encoder_color(i))),
                    Cell::num((i + 1).to_string()).center(),
                    Cell::new(e.kind.label()).bold(),
                    Cell::new(e.profile()),
                    Cell::new(e.server()).fg(MUTED()),
                    Cell::new(match self.encoders[i].as_ref().map(|r| r.link.state()) {
                        None if self.encoder_on(i) => t!("Non démarré"),
                        None => t!("Arrêté"),
                        Some(crate::source::State::Connecting) => t!("Connexion..."),
                        Some(crate::source::State::Connected) => t!("Connecté"),
                        Some(crate::source::State::Failed) => t!("Non connecté"),
                    })
                    .fg(self.encoder_color(i)),
                    if e.apply_dsp { Cell::icon((G_CHECK, OK())) } else { Cell::new("—").fg(FAINT()).center() },
                ];
                if widgets::grid_row(ui, &cells, &widths, self.w.enc_sel == i, ui.id().with(("enc", i))).clicked() {
                    clicked = Some(i);
                }
            }
        });
        if let Some(i) = clicked {
            self.w.enc_sel = i;
        }
        if n == 0 {
            note(ui, t!("Aucun encodeur. Ajoutez-en un pour diffuser vers un serveur."));
            self.net_box(ui);
            return;
        }
        let i = self.w.enc_sel.min(n - 1);
        let running = self.encoder_on(i);
        let codecs = crate::ffmpeg::Codecs::of(&self.db.webcast.ffmpeg);
        let lack = codecs.error(self.db.webcast.encoders[i].codec);
        let (mut toggle, mut again) = (false, false);
        // État de la liaison, juste sous le bouton : c'est la première chose à regarder.
        let state = self.encoders[i].as_ref().map(|r| {
            let text = r.link.text.lock().unwrap_or_else(|e| e.into_inner()).clone();
            (text, self.encoder_color(i), r.outdated(&self.db.webcast.encoders[i], &self.db.webcast))
        }).or_else(|| Some((self.encoder_waiting(i)?, BAD(), false)));
        ui.add_space(4.0);
        egui::Frame::none().fill(CARD()).rounding(8.0).inner_margin(12.0).show(ui, |ui| {
            ui.set_width(w - 24.0);
            let e = &mut self.db.webcast.encoders[i];
            ui.horizontal(|ui| {
                heading(ui, &tf!("Encodeur {}", i + 1));
                check(ui, &mut e.enabled, t!("Activer (démarre avec le logiciel)"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (l, look) = if running { (tf!("{G_STOP}  Arrêter l'encodeur"), Look::Danger) } else { (tf!("{G_BROADCAST}  Démarrer l'encodeur"), Look::Primary) };
                    toggle = btn(ui, look, &l, vec2(0.0, 32.0), running || lack.is_none()).clicked();
                });
            });
            if let Some((text, color, old)) = &state {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(widgets::glyph(Icon::Antenna)).font(icons(15.0)).color(*color));
                    ui.add(egui::Label::new(RichText::new(text).font(bold(12.5)).color(*color)).wrap());
                });
                again = *old && crate::views::restart_button(ui);
                ui.add_space(4.0);
            }
            if running {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(widgets::glyph(Icon::Lock)).font(icons(13.0)).color(MUTED()));
                    note(ui, t!("Réglages verrouillés pendant la diffusion : arrêtez l'encodeur pour les modifier."));
                });
                ui.disable();
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                form(ui, t!("Type"), |ui| {
                    egui::ComboBox::from_id_salt("ek").selected_text(e.kind.label()).width(160.0).show_ui(ui, |ui| {
                        for k in ServerKind::ALL {
                            ui.selectable_value(&mut e.kind, k, k.label());
                        }
                    });
                });
                form(ui, t!("Codec"), |ui| {
                    crate::recorder::codec_list(ui, "ec", 130.0, &mut e.codec, &Codec::ALL, |c| codecs.error(c), "");
                });
                if !e.codec.lossless() {
                    form(ui, t!("Débit"), |ui| {
                        egui::ComboBox::from_id_salt("eb").selected_text(format!("{}k", e.bitrate)).width(80.0).show_ui(ui, |ui| {
                            for b in [24, 32, 48, 64, 96, 128, 160, 192, 256, 320] {
                                ui.selectable_value(&mut e.bitrate, b, format!("{}k", b));
                            }
                        });
                    });
                }
                form(ui, "", |ui| check(ui, &mut e.mono, t!("Mono")));
            });
            if let Some(e) = &lack {
                ui.colored_label(BAD(), e);
            }
            check(ui, &mut e.apply_dsp, t!("Appliquer le traitement VST (MasterMe / Stereo Tools)"));
            let num = vec2(80.0, 28.0);
            if e.kind != ServerKind::Internal {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    form(ui, t!("Serveur"), |ui| field(ui, &mut e.host, 260.0, t!("adresse"), false));
                    form(ui, t!("Port"), |ui| ui.add_sized(num, egui::DragValue::new(&mut e.port).range(1..=65535)));
                    if e.kind == ServerKind::Icecast {
                        form(ui, t!("Point de montage"), |ui| field(ui, &mut e.mount, 160.0, "/stream", false));
                    }
                    if e.kind == ServerKind::Shoutcast2 {
                        form(ui, "Stream ID", |ui| ui.add_sized(num, egui::DragValue::new(&mut e.stream_id).range(1..=99)));
                    }
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if e.kind == ServerKind::Icecast {
                        form(ui, t!("Utilisateur source"), |ui| field(ui, &mut e.username, 150.0, "source", false));
                    }
                    form(ui, t!("Mot de passe source"), |ui| field(ui, &mut e.password, 170.0, "", true));
                    form(ui, "", |ui| check(ui, &mut e.https, "HTTPS / SSL"));
                });
                if e.https {
                    let mut any = e.any_cert();
                    if check(ui, &mut any, t!("Accepter le certificat de ce serveur même s'il n'est pas reconnu")).changed() {
                        e.trusted = Some(if any { e.cert_key() } else { String::new() });
                    }
                    if any {
                        ui.colored_label(WARN(), t!("Attention : l'identité du serveur n'est plus vérifiée. Un faux serveur pourrait recevoir votre mot de passe. À réserver à votre propre serveur."));
                    }
                }
                if e.kind == ServerKind::Icecast {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        form(ui, t!("Utilisateur administrateur"), |ui| field(ui, &mut e.admin_user, 150.0, "admin", false));
                        form(ui, t!("Mot de passe administrateur"), |ui| field(ui, &mut e.admin_password, 170.0, "", true));
                    });
                    hint(ui, t!("L'accès administrateur est nécessaire uniquement pour lire les statistiques d'audience lorsque la page publique Icecast est fermée."));
                }
            } else {
                form(ui, t!("Port d'écoute"), |ui| ui.add_sized(num, egui::DragValue::new(&mut e.port).range(1..=65535)));
                note(ui, t!("Les auditeurs se connectent à http://<adresse de ce PC>:port/"));
            }
        });
        if toggle {
            if running {
                self.stop_encoder(i);
            } else {
                self.start_encoder(i);
            }
        }
        if again {
            self.encoders[i] = None;
            self.start_encoder(i);
        }
        if self.encoders[i].is_some() {
            if self.db.webcast.encoders[i].apply_dsp {
                vst_status(ui, &self.bus.vst);
            }
        }
        self.net_box(ui);
    }

    fn bug_report_page(&mut self, ui: &mut Ui, w: f32) {
        heading(ui, t!("Signaler un bug / Contacter"));
        hint(
            ui,
            t!("Décrivez le problème rencontré et choisissez le jour où il s'est produit. RT One peut joindre les journaux de diagnostic de ce jour-là, et d'aucun autre, pour faciliter l'analyse."),
        );
        ui.add_space(6.0);

        let br = &mut self.bug_report;
        let busy = br.sending();
        form(ui, t!("Votre nom ou radio (optionnel)"), |ui| {
            field(ui, &mut br.name, (w - 220.0).clamp(200.0, 380.0), t!("Ex. Radio Exemple"), false);
        });
        form(ui, t!("E-mail pour vous répondre (optionnel)"), |ui| {
            field(ui, &mut br.email, (w - 220.0).clamp(200.0, 380.0), t!("Ex. contact@maradio.fr"), false);
        });
        form(ui, t!("Jour du problème (obligatoire)"), |ui| {
            ui.horizontal(|ui| {
                date_edit(ui, "bug_day", &mut br.day, 170.0, t!("AAAA-MM-JJ"));
                let today = crate::ntp::now().date_naive();
                for (label, day) in [(t!("Aujourd'hui"), Some(today)), (t!("Hier"), today.pred_opt())] {
                    if push(ui, label) {
                        br.day = day.unwrap_or(today).to_string();
                    }
                }
            });
        });
        form(ui, t!("Heure approximative (optionnelle)"), |ui| {
            field(ui, &mut br.time, 110.0, "HH:MM", false);
        });

        ui.add_space(4.0);
        small_label(ui, t!("Description du problème"));
        let desc_w = (w - 16.0).max(260.0);
        ui.add_enabled(
            !busy,
            egui::TextEdit::multiline(&mut br.description)
                .desired_width(desc_w)
                .desired_rows(6)
                .hint_text(t!("Expliquez ce qui s'est passé, ce que vous faisiez juste avant et si le problème se reproduit…")),
        );

        ui.add_space(6.0);
        let logs = br.picked().map(|d| (d.format("%d/%m/%Y"), crate::bug_report::log_files_seen(d)));
        let label = match &logs {
            Some((day, (count, bytes))) if *count > 0 => tf!("Joindre les journaux de diagnostic du {} (.zip) — {} fichier(s), {}", day, count, crate::updater::format_size(*bytes)),
            _ => t!("Joindre les journaux de diagnostic de ce jour-là (.zip)").to_string(),
        };
        check(ui, &mut br.include_logs, &label);
        if br.include_logs && logs.is_some_and(|l| l.1 .0 == 0) {
            ui.colored_label(CAUTION(), t!("Aucun journal pour ce jour : le rapport partira sans."));
        }
        ui.horizontal(|ui| {
            if push(ui, &tf!("{G_FOLDER}  Ouvrir le dossier des logs")) {
                crate::bug_report::open_logs_folder();
            }
            if !self.db.settings.log_enabled {
                small_label(ui, t!("(Journalisation actuellement désactivée dans Général)"));
            }
        });

        ui.add_space(10.0);
        let send_label = if busy {
            t!("Envoi en cours…").to_string()
        } else {
            tf!("{G_CHECK}  Envoyer le rapport")
        };
        if btn(ui, Look::Primary, &send_label, vec2(0.0, 36.0), !busy).clicked() {
            br.send();
        }

        ui.add_space(8.0);
        match &br.state {
            crate::bug_report::BugState::Idle => {}
            crate::bug_report::BugState::Sending => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    small_label(ui, t!("Compression des logs et envoi vers radiotools.be…"));
                });
            }
            crate::bug_report::BugState::Sent(msg) => {
                ui.colored_label(OK(), format!("{G_CHECK}  {msg}"));
            }
            crate::bug_report::BugState::Error(err) => {
                ui.colored_label(BAD(), err);
            }
        }
    }

    fn pin_prompt_window(&mut self, ctx: &egui::Context) {
        if !self.pin_prompt_open {
            return;
        }
        let mut open = true;
        let (mut submit, mut cancel) = (false, false);
        dialog(t!("Code d'accès requis"), vec2(360.0, 175.0))
            .id(egui::Id::new("pin_prompt_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                note(ui, t!("La configuration est verrouillée. Entrez le code d'accès :"));
                let resp = ui.add(egui::TextEdit::singleline(&mut self.pin_input).password(true).desired_width(320.0));
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancel = true;
                } else if !resp.has_focus() && ui.memory(|m| m.focused().is_none()) {
                    resp.request_focus();
                }
                if !self.pin_error.is_empty() {
                    ui.colored_label(BAD(), &self.pin_error);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if btn(ui, Look::Primary, t!("Déverrouiller"), vec2(120.0, 32.0), true).clicked() {
                            submit = true;
                        }
                        if btn(ui, Look::Neutral, t!("Annuler"), vec2(96.0, 32.0), true).clicked() {
                            self.pin_prompt_open = false;
                            self.pin_pending_page = None;
                        }
                    });
                });
            });
        if submit {
            let left = self.pin_wait.map_or(0, |t| t.saturating_duration_since(std::time::Instant::now()).as_secs());
            if left > 0 {
                self.pin_error = tf!("Trop d'essais : attendez encore {left} s");
                self.pin_input.clear();
            } else if self.pin_input.trim() == self.db.settings.lock.pin.trim() {
                (self.pin_wrong, self.pin_wait) = (0, None);
                self.cfg_unlocked = true;
                self.pin_prompt_open = false;
                self.pin_error.clear();
                self.pin_input.clear();
                if let Some(page) = self.pin_pending_page.take() {
                    self.w.cfg_page = page;
                }
                self.show(View::Config);
            } else {
                self.pin_error = t!("Code incorrect").into();
                self.pin_wrong += 1;
                // Trois essais libres, puis une attente qui double : 5 s, 10 s, 20 s... cinq minutes au plus.
                if self.pin_wrong >= 3 {
                    let secs = (5u64 << (self.pin_wrong - 3).min(6)).min(300);
                    self.pin_wait = Some(std::time::Instant::now() + std::time::Duration::from_secs(secs));
                    self.pin_error = tf!("Code incorrect : attendez {secs} s avant le prochain essai");
                    crate::logger::log("WARN", &format!("Code d'accès faux {} fois de suite", self.pin_wrong));
                }
                self.pin_input.clear();
            }
        } else if !open || cancel {
            self.pin_prompt_open = false;
            self.pin_pending_page = None;
        }
    }

    fn lock_page(&mut self, ui: &mut Ui, w: f32) {
        heading(ui, t!("Verrouillage global et permissions"));
        hint(
            ui,
            t!("Définissez un code d'accès pour protéger la configuration, et choisissez exactement quelles actions restent autorisées lorsque le verrouillage global est actif (sans gestion de comptes utilisateurs)."),
        );
        ui.add_space(6.0);
        let l = &mut self.db.settings.lock;
        check(ui, &mut l.enabled, t!("Activer le verrouillage global"));
        form(ui, t!("Code d'accès (PIN / mot de passe)"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut l.pin).password(true).desired_width((w - 10.0).min(240.0)).hint_text(t!("Ex: 1234")));
        });
        if l.enabled && l.pin.trim().is_empty() {
            ui.colored_label(WARN(), t!("⚠ Aucun code défini : n'importe qui peut encore ouvrir la configuration."));
        }
        ui.separator();
        heading(ui, t!("Autorisations quand le verrouillage est actif"));
        ui.horizontal(|ui| {
            if btn(ui, Look::Neutral, t!("Tout autoriser"), vec2(120.0, 28.0), true).clicked() {
                for p in [&mut l.songs, &mut l.jingles, &mut l.playlists, &mut l.ads, &mut l.news, &mut l.events, &mut l.streams, &mut l.recordings] {
                    p.set_all(true);
                }
                l.allow_clear_queue = true;
                l.allow_toggle_auto = true;
            }
            if btn(ui, Look::Ghost, t!("Tout bloquer"), vec2(120.0, 28.0), true).clicked() {
                for p in [&mut l.songs, &mut l.jingles, &mut l.playlists, &mut l.ads, &mut l.news, &mut l.events, &mut l.streams, &mut l.recordings] {
                    p.set_all(false);
                }
                l.allow_clear_queue = false;
                l.allow_toggle_auto = false;
            }
        });
        ui.add_space(6.0);
        egui::Frame::none()
            .fill(CARD())
            .stroke(Stroke::new(1.0_f32, LINE()))
            .rounding(8.0)
            .inner_margin(egui::Margin::same(12.0))
            .show(ui, |ui| {
                egui::Grid::new("lock_perm_matrix")
                    .num_columns(4)
                    .spacing(vec2(28.0, 8.0))
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label(RichText::new(t!("Section")).font(bold(12.5)).color(MUTED()));
                        ui.label(RichText::new(t!("Ajouter")).font(bold(12.5)).color(MUTED()));
                        ui.label(RichText::new(t!("Éditer")).font(bold(12.5)).color(MUTED()));
                        ui.label(RichText::new(t!("Supprimer")).font(bold(12.5)).color(MUTED()));
                        ui.end_row();
                        for (label, p) in [
                            (t!("Chansons"), &mut l.songs),
                            (t!("Jingles / Habillage"), &mut l.jingles),
                            (t!("Playlists & Modèles"), &mut l.playlists),
                            (t!("Publicité"), &mut l.ads),
                            (t!("Agenda / News"), &mut l.news),
                            (t!("Événements"), &mut l.events),
                            (t!("Streams externes"), &mut l.streams),
                            (t!("Enregistrements / Téléchargements"), &mut l.recordings),
                        ] {
                            ui.label(RichText::new(label).font(reg(13.0)).color(TEXT()));
                            ui.checkbox(&mut p.add, "");
                            ui.checkbox(&mut p.edit, "");
                            ui.checkbox(&mut p.delete, "");
                            ui.end_row();
                        }
                    });
            });
        ui.add_space(8.0);
        check(ui, &mut l.allow_clear_queue, t!("Autoriser le vidage de la playlist à l'antenne"));
        check(ui, &mut l.allow_toggle_auto, t!("Autoriser la désactivation des automatismes (Playlist / Pub / Événements)"));
    }

    fn remote_page(&mut self, ui: &mut Ui, w: f32) {
        heading(ui, t!("Contrôle à distance (RT One Remote)"));
        hint(
            ui,
            t!("Permet au logiciel compagnon « rtone-remote » de se connecter à RT One via le réseau local ou Internet (recommandé : Tailscale ou WireGuard) pour consulter l'antenne, synchroniser le catalogue, et envoyer des playlists ou des voice tracks."),
        );
        ui.add_space(6.0);
        let lists = remote_lists(&self.db);
        let cfg = &mut self.db.settings.remote;
        check(ui, &mut cfg.enabled, t!("Activer le serveur de contrôle à distance"));
        check(ui, &mut cfg.sealed_only, t!("Refuser les liaisons non chiffrées")).on_hover_text(t!("RT Link chiffre tout seul, sauf si son adresse commence par « http:// ». Les mots de passe et la voix ne circulent alors jamais en clair."));
        trusted_cert(ui, cfg, &self.local_ip);
        form(ui, t!("Port d'écoute"), |ui| {
            ui.add(egui::DragValue::new(&mut cfg.port).range(1024..=65535));
        });
        form(ui, t!("Jeton d'accès (obligatoire)"), |ui| {
            ui.horizontal(|ui| {
                field(ui, &mut cfg.token, (w - 150.0).max(160.0), t!("Mot de passe / jeton"), false);
                if btn(ui, Look::Neutral, t!("Générer"), vec2(110.0, 30.0), true).clicked() {
                    cfg.token = crate::remote::generate_token();
                }
            });
        });
        if cfg.enabled && cfg.token.trim().is_empty() && cfg.users.is_empty() {
            note(ui, t!("⚠ Renseignez ou générez un jeton d'accès : sans jeton, toute connexion sera refusée."));
        }
        ui.separator();
        // « … » : demandée ; « — » : pas de réponse, ou serveur arrêté.
        let le = crate::cert::info();
        let pub_ip = le.ip.map(|ip| ip.to_string()).or_else(|| self.public_ip.lock().map(|g| g.clone()).ok().filter(|ip| ip.parse::<std::net::IpAddr>().is_ok()));
        form(ui, t!("Adresse LAN"), |ui| {
            ui.label(RichText::new(format!("{}:{}", self.local_ip, cfg.port)).font(mono(12.0)).color(TEXT()));
        });
        form(ui, t!("Application web (téléphone)"), |ui| {
            match &pub_ip {
                Some(ip) => ui.add(egui::Label::new(RichText::new(if le.valid() { format!("https://{ip}") } else { format!("https://{ip}:{}", cfg.port) }).font(mono(12.0)).color(TEXT())).selectable(true)),
                None if !cfg.enabled => ui.label(RichText::new(t!("Affichée quand le serveur est activé")).font(reg(12.0)).color(MUTED())),
                None => ui.label(RichText::new(t!("Adresse IP publique introuvable pour l'instant")).font(reg(12.0)).color(MUTED())),
            };
        });
        if le.valid() {
            hint(ui, t!("À ouvrir dans le navigateur du téléphone. RT Link accepte aussi cette adresse."));
        } else {
            hint(
                ui,
                t!("À ouvrir dans le navigateur du téléphone. À la première visite, il avertit que le certificat n'est pas reconnu : c'est normal, choisissez « Avancé », puis « Continuer »."),
            );
        }
        let (st_txt, st_col) = match &self.remote_server {
            Some(s) if s.error.is_some() => (s.error.clone().unwrap_or_default(), BAD()),
            Some(s) => (tf!("Serveur actif sur le port {}", s.port), OK()),
            None if cfg.enabled => (t!("Démarrage...").to_string(), CAUTION()),
            None => (t!("Serveur arrêté").to_string(), MUTED()),
        };
        form(ui, t!("État"), |ui| {
            ui.label(RichText::new(st_txt).font(bold(12.0)).color(st_col));
        });
        ui.separator();
        heading(ui, t!("Dossiers de réception (depuis RT Link)"));
        hint(
            ui,
            t!("Définissez où seront enregistrés les fichiers envoyés depuis RT Link une fois rapatriés sur ce PC. Laissez vide pour utiliser le dossier par défaut. Dans chacun, un dossier au nom de l'utilisateur montre qui a envoyé quoi."),
        );
        ui.add_space(4.0);
        for (lbl, target, hint) in [
            (t!("Voice tracks"), &mut cfg.voice_upload_dir, t!("Par défaut : dossier VoiceTracks")),
            (t!("Musiques"), &mut cfg.music_upload_dir, t!("Par défaut : dossier Musiques")),
            (t!("Publicités"), &mut cfg.ads_upload_dir, t!("Par défaut : dossier Publicites")),
            (t!("Autres / Divers"), &mut cfg.other_upload_dir, t!("Fichiers externes, fonds sonores… (défaut : Divers)")),
        ] {
            form(ui, lbl, |ui| {
                ui.horizontal(|ui| {
                    field(ui, target, (w - 150.0).max(160.0), hint, false);
                    let go = btn(ui, Look::Neutral, t!("Parcourir"), vec2(110.0, 30.0), true).clicked();
                    let mut dlg = crate::pick::new(("recv", lbl));
                    if !target.trim().is_empty() {
                        dlg = dlg.set_directory(target.trim());
                    }
                    if let Some(d) = dlg.folder(go) {
                        *target = d.to_string_lossy().to_string();
                    }
                });
            });
        }
        ui.separator();
        heading(ui, t!("Utilisateurs distants"));
        hint(
            ui,
            t!("Créez des comptes (nom + mot de passe) avec leurs autorisations pour RT One Remote. Les événements et streams externes ne sont pas éditables à distance (insertion uniquement)."),
        );
        ui.add_space(4.0);
        if btn(ui, Look::Primary, &tf!("{G_PLUS}  Ajouter un utilisateur"), vec2(0.0, 30.0), true).clicked() {
            cfg.users.push(crate::remote::RemoteUser {
                username: tf!("user{}", cfg.users.len() + 1),
                password: crate::remote::generate_token().chars().take(10).collect(),
                playlists: Perm::default(),
                songs: Perm { add: false, edit: false, delete: false },
                ads: Perm { add: false, edit: false, delete: false },
                live: false,
                ai: true,
                news: None,
                only: vec![],
                reads: Default::default(),
            });
        }
        ui.add_space(4.0);
        let mut rm_user: Option<usize> = None;
        for (idx, u) in cfg.users.iter_mut().enumerate() {
            egui::Frame::none()
                .fill(CARD())
                .stroke(Stroke::new(1.0_f32, LINE()))
                .rounding(8.0)
                .inner_margin(egui::Margin::same(10.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(t!("Nom"));
                        field(ui, &mut u.username, 120.0, t!("Utilisateur"), false);
                        ui.label(t!("Mot de passe"));
                        ui.add(egui::TextEdit::singleline(&mut u.password).password(true).desired_width(120.0));
                        right(ui, |ui| {
                            if btn(ui, Look::Ghost, G_X, vec2(28.0, 26.0), true).clicked() {
                                rm_user = Some(idx);
                            }
                        });
                    });
                    ui.add_space(4.0);
                    let same = u.news();
                    egui::Grid::new(("rem_user_perm", idx)).num_columns(5).min_col_width(120.0).spacing(vec2(18.0, 6.0)).show(ui, |ui| {
                        for (lbl, reads, p, [add, edit, delete]) in [
                            (t!("Playlists"), &mut u.reads.playlists, &mut u.playlists, [t!("Créer des playlists"), t!("Les modifier"), t!("Les supprimer")]),
                            (t!("Base de chansons"), &mut u.reads.songs, &mut u.songs, [t!("Ajouter à la base"), t!("Modifier les fiches"), t!("Supprimer de la base")]),
                            (t!("Publicités"), &mut u.reads.ads, &mut u.ads, [t!("droit|Ajouter"), t!("droit|Modifier"), t!("droit|Supprimer")]),
                            (t!("Agenda / News"), &mut u.reads.news, u.news.get_or_insert(same), [t!("droit|Ajouter"), t!("droit|Modifier"), t!("droit|Supprimer")]),
                        ] {
                            ui.label(RichText::new(lbl).font(bold(12.0)).color(SOFT()));
                            check(ui, reads, t!("droit|Consulter"));
                            if !*reads {
                                // Rien à changer dans ce qu'on ne voit pas.
                                (0..3).for_each(|_| _ = ui.label(""));
                                ui.end_row();
                                continue;
                            }
                            check(ui, &mut p.add, add);
                            check(ui, &mut p.edit, edit);
                            check(ui, &mut p.delete, delete);
                            ui.end_row();
                        }
                    });
                    if u.playlists.edit || u.playlists.delete || !u.only.is_empty() {
                        ui.add_space(4.0);
                        ui.push_id(("rem_user_only", idx), |ui| only_edit(ui, &lists, &mut u.only));
                    }
                    ui.add_space(4.0);
                    check(ui, &mut u.live, t!("Prise d'antenne en direct (permet aussi d'ajouter des titres à l'antenne)"));
                    check(ui, &mut u.ai, t!("Recherches par IA (faites par RT One, avec votre clé)"));
                });
            ui.add_space(4.0);
        }
        if let Some(i) = rm_user {
            cfg.users.remove(i);
        }
    }

    fn log_page(&mut self, ui: &mut Ui, _w: f32) {
        let base_dir = crate::logger::logs_dir();
        let all_dir = base_dir.join("complet");
        let ads_dir = base_dir.join("publicites");
        let songs_dir = base_dir.join("chansons");
        heading(ui, t!("Journal de diagnostic (logs)"));
        let prev_log = self.db.settings.log_enabled;
        form(ui, t!("Logs quotidiens"), |ui| {
            check(ui, &mut self.db.settings.log_enabled, t!("Enregistrer un fichier de log par journée"))
        });
        if self.db.settings.log_enabled != prev_log {
            crate::logger::set_enabled(self.db.settings.log_enabled);
        }
        if check(ui, &mut self.db.settings.log_diag, t!("Ajouter le détail technique du son (fichiers bien plus gros, à cocher seulement pour chercher une panne)")).changed() {
            crate::logger::set_diag(self.db.settings.log_diag);
        }
        ui.separator();
        let prev_air = self.db.settings.air_log;
        form(ui, t!("Relevé d'antenne"), |ui| {
            check(
                ui,
                &mut self.db.settings.air_log,
                t!("Noter chaque jour les chansons et les publicités diffusées (fichiers CSV)"),
            )
        });
        if self.db.settings.air_log != prev_air {
            crate::airlog::set_enabled(self.db.settings.air_log);
        }
        ui.separator();
        ui.horizontal(|ui| {
            small_label(ui, &tf!("Dossier : {}", base_dir.display()));
            if btn(ui, Look::Neutral, &tf!("{G_FOLDER}  Ouvrir le dossier"), vec2(0.0, 26.0), true).clicked() {
                crate::airlog::open_folder(&base_dir);
            }
        });
        ui.separator();
        heading(ui, t!("Emplacements des journaux"));
        ui.add_space(4.0);
        egui::Frame::none()
            .fill(FIELD())
            .rounding(8.0)
            .inner_margin(egui::Margin::same(10.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                for (label, dir) in [
                    (t!("Log complet (tout ce qui passe à l'antenne)"), &all_dir),
                    (t!("Log de publicité"), &ads_dir),
                    (t!("Log de chanson"), &songs_dir),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(label).font(bold(12.5)).color(TEXT()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if btn(ui, Look::Neutral, &tf!("{G_FOLDER}  Ouvrir le dossier"), vec2(0.0, 26.0), true).clicked() {
                                crate::airlog::open_folder(dir);
                            }
                        });
                    });
                    let path_txt = dir.to_string_lossy().to_string();
                    ui.add(
                        egui::Label::new(RichText::new(path_txt).font(mono(11.5)).color(MUTED()))
                            .selectable(true)
                            .wrap(),
                    );
                }
            });
        ui.add_space(4.0);
        ui.separator();
        heading(ui, t!("Journal d'erreurs et d'alertes"));
        hint(
            ui,
            t!("Regroupe automatiquement toutes les erreurs (fichiers ou chansons introuvables, détecteur de silence, absence de signal encodeur/pige, erreurs audio, etc.) dans un fichier quotidien dédié logs/rt-one-errors-AAAA-MM-JJ.log, inclus dans la sauvegarde quotidienne."),
        );
        ui.add_space(6.0);

        let file_id = egui::Id::new("cfg_log_file");
        let cat_id = egui::Id::new("cfg_log_cat");
        let mut selected_file: String = ui.ctx().data(|d| d.get_temp(file_id).unwrap_or_default());
        let mut cat_filter: String = ui.ctx().data(|d| d.get_temp(cat_id).unwrap_or_default());
        // Le disque n'est relu qu'une fois par seconde.
        if self.w.log_view.as_ref().is_none_or(|v| v.0 != selected_file || v.1.elapsed().as_millis() > 1000) {
            let l = if selected_file.is_empty() { crate::logger::displayed_errors() } else { crate::logger::read_error_log_file(std::path::Path::new(&selected_file)) };
            self.w.log_view = Some((selected_file.clone(), std::time::Instant::now(), crate::logger::error_log_files(), l));
        }
        let view = self.w.log_view.take().unwrap();
        let (files, entries) = (&view.2, &view.3);
        let filtered: Vec<_> = entries
            .iter()
            .filter(|e| cat_filter.is_empty() || e.category.eq_ignore_ascii_case(&cat_filter))
            .collect();

        let mut purged = false;
        ui.horizontal_wrapped(|ui| {
            let cur_file_label = if selected_file.is_empty() {
                t!("En direct (affichage)").to_string()
            } else {
                std::path::Path::new(&selected_file)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&selected_file)
                    .to_string()
            };
            egui::ComboBox::from_id_salt("cfg_log_file_combo")
                .selected_text(cur_file_label)
                .width(230.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut selected_file, String::new(), t!("En direct (affichage)"));
                    for f in files {
                        let fs = f.to_string_lossy().to_string();
                        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or(&fs).to_string();
                        ui.selectable_value(&mut selected_file, fs, name);
                    }
                });

            let cur_cat_label = if cat_filter.is_empty() { t!("Toutes les catégories").to_string() } else { cat_filter.clone() };
            egui::ComboBox::from_id_salt("cfg_log_cat_combo")
                .selected_text(cur_cat_label)
                .width(150.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut cat_filter, String::new(), t!("Toutes les catégories"));
                    for c in ["ERROR", "SILENCE", "ALERT", "WARN"] {
                        ui.selectable_value(&mut cat_filter, c.to_string(), c);
                    }
                });

            let can_purge = selected_file.is_empty() && !entries.is_empty();
            if btn(ui, Look::Ghost, &tf!("{G_BROOM}  Purger l'affichage"), vec2(0.0, 30.0), can_purge)
                .on_hover_text(t!("Vide uniquement la liste affichée dans le logiciel. Le fichier log enregistré sur le disque n'est pas supprimé."))
                .clicked()
            {
                crate::logger::clear_displayed_errors();
                purged = true;
                self.status = t!("Affichage du log purgé (fichier conservé)").into();
            }
            if btn(ui, Look::Neutral, &tf!("{G_FOLDER}  Ouvrir le dossier"), vec2(0.0, 30.0), true).clicked() {
                let dir = crate::logger::logs_dir();
                crate::airlog::open_folder(&dir);
            }
            if btn(ui, Look::Neutral, &tf!("{G_IMPORT}  Exporter..."), vec2(0.0, 30.0), !filtered.is_empty()).clicked() {
                let mut out = String::new();
                for e in &filtered {
                    out.push_str(&format!("[{} {}] [{}] {}\n", e.date, e.time, e.category, e.message));
                }
                crate::pick::new("log").add_filter("Log", &["log", "txt"]).set_file_name("rt-one-errors-export.log").write(move |p| match std::fs::write(p, out) {
                    Ok(()) => tf!("Log exporté : {}", p.display()),
                    Err(e) => tf!("Erreur d'export : {e}"),
                });
            }
        });

        ui.ctx().data_mut(|d| {
            d.insert_temp(file_id, selected_file);
            d.insert_temp(cat_id, cat_filter);
        });

        ui.add_space(4.0);
        small_label(ui, &tf!("{} entrée(s) affichée(s)", filtered.len()));
        ui.add_space(4.0);

        let h = (ui.available_height() - 10.0).max(420.0);
        egui::Frame::none()
            .fill(FIELD())
            .rounding(8.0)
            .inner_margin(egui::Margin::same(10.0))
            .show(ui, |ui| {
                ui.set_min_height(h);
                egui::ScrollArea::vertical()
                    .id_salt("cfg_log_scroll")
                    .min_scrolled_height(h)
                    .max_height(h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if filtered.is_empty() {
                            note(ui, t!("Aucune erreur ou alerte à afficher."));
                        } else {
                            // Les plus récentes en haut pour un diagnostic immédiat.
                            // Au-delà, « Exporter » donne tout : des milliers de lignes ralentiraient l'antenne.
                            for e in filtered.iter().rev().take(LOG_SHOWN) {
                                let col = match e.category.to_ascii_uppercase().as_str() {
                                    "ERROR" => BAD(),
                                    "SILENCE" | "ALERT" | "ALERTE" => WARN(),
                                    _ => CAUTION(),
                                };
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.label(RichText::new(format!("{} {}", e.date, e.time)).font(mono(11.0)).color(MUTED()));
                                    ui.label(RichText::new(format!("[{}]", e.category)).font(mono(11.0)).color(col));
                                    ui.label(RichText::new(&e.message).font(reg(11.5)).color(TEXT()));
                                });
                            }
                        }
                    });
            });
        if !purged {
            self.w.log_view = Some(view);
        }
    }

    fn ftp_page(&mut self, ui: &mut Ui, w: f32) {
        let ftp = self.ftp.clone();
        let st = ftp.status();
        let c = &mut self.db.ftp;
        let before = c.clone();
        check(ui, &mut c.enabled, t!("Activer l'envoi vers le serveur FTP"));
        ui.separator();
        heading(ui, t!("Connexion"));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            form(ui, t!("Serveur"), |ui| field(ui, &mut c.host, 320.0, "ftp.monsite.fr", false));
            form(ui, t!("Port"), |ui| ui.add_sized(vec2(80.0, 28.0), egui::DragValue::new(&mut c.port).range(1..=65535)));
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            form(ui, t!("Identifiant"), |ui| field(ui, &mut c.user, 220.0, "", false));
            form(ui, t!("Mot de passe"), |ui| field(ui, &mut c.password, 220.0, "", true));
        });
        check(ui, &mut c.tls, t!("Connexion sécurisée (FTPS explicite)"));
        if c.tls {
            check(ui, &mut c.any_cert, t!("Accepter un certificat non reconnu (auto-signé ou d'un autre nom)"));
            if c.any_cert {
                ui.colored_label(WARN(), t!("Attention : l'identité du serveur n'est plus vérifiée. Un faux serveur pourrait recevoir votre mot de passe. À réserver à votre propre serveur."));
            }
        } else {
            ui.colored_label(WARN(), t!("Sans FTPS, le mot de passe circule en clair sur le réseau."));
        }
        ui.horizontal(|ui| {
            let label = if st.testing { t!("Test en cours...") } else { t!("Tester la connexion") };
            if btn(ui, Look::Neutral, label, vec2(0.0, 32.0), !st.testing).clicked() {
                ftp.start_test(c);
            }
            if let Some((ok, t)) = &st.test {
                ui.add(egui::Label::new(RichText::new(t).color(if *ok { OK() } else { BAD() })).wrap());
            }
        });
        ui.separator();
        heading(ui, t!("Chanson à l'antenne"));
        check(ui, &mut c.send_title, t!("Envoyer le titre en cours dans un fichier texte"));
        if c.send_title {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                form(ui, t!("Fichier texte"), |ui| field(ui, &mut c.title_file, 200.0, "titre.txt", false));
                form(ui, t!("Contenu (balises entre %)"), |ui| field(ui, &mut c.title_template, 360.0, "%artist% - %title%", false));
            });
            note(ui, t!("Balises : %artist%  %title%  %album%  %year%  %style%  %playlist%  %station%  %date%  %time%"));
            let sample = crate::ftp::NowPlaying {
                artist: "Daft Punk".into(),
                title: "Instant Crush".into(),
                album: "Random Access Memories".into(),
                year: 2013,
                style: "Pop / Electro".into(),
                playlist: t!("Matinale").into(),
                station: self.db.settings.station.clone(),
                path: String::new(),
            };
            small_label(ui, &tf!("Aperçu : {}", sample.text(&c.title_template)));
        }
        ui.separator();
        check(ui, &mut c.send_cover, t!("Envoyer la pochette"));
        if c.send_cover {
            form(ui, t!("Fichier image (.jpg ou .png)"), |ui| field(ui, &mut c.cover_file, 200.0, "pochette.jpg", false));
            form(ui, t!("Image de remplacement, si le fichier n'a pas de pochette"), |ui| {
                ui.horizontal(|ui| {
                    field(ui, &mut c.cover_default, (w - 130.0).min(480.0), t!("Aucune : la pochette est retirée du serveur"), false);
                    if let Some(f) = crate::pick::new("cover").add_filter(t!("Image"), &["jpg", "jpeg", "png"]).file(push(ui, &tf!("{G_FOLDER}  Choisir..."))) {
                        c.cover_default = f.to_string_lossy().to_string();
                    }
                });
            });
        }
        if c.send_title || c.send_cover {
            form(ui, t!("Dossier distant du titre et de la pochette"), |ui| field(ui, &mut c.now_dir, 320.0, t!("Accueil du compte"), false));
            ftp_outcome(ui, &st.now);
        }
        ui.separator();
        heading(ui, t!("Enregistrements"));
        check(ui, &mut c.send_pige, t!("Envoyer la pige (chaque fichier, une fois terminé)"));
        if c.send_pige {
            form(ui, t!("Dossier distant de la pige"), |ui| field(ui, &mut c.pige_dir, 320.0, t!("Accueil du compte"), false));
        }
        ui.separator();
        form(ui, t!("Dossier distant des enregistrements programmés"), |ui| field(ui, &mut c.rec_dir, 320.0, t!("Accueil du compte"), false));
        hint(ui, t!("L'envoi d'un enregistrement programmé s'active dans l'enregistrement lui-même. Les fichiers restent aussi sur cet ordinateur ; un envoi interrompu est repris automatiquement."));
        if let Some(s) = &st.sending {
            ui.colored_label(OK(), s);
        }
        ftp_outcome(ui, &st.files);
        if st.waiting > 0 {
            ui.horizontal(|ui| {
                ui.label(tf!("{} fichier(s) en attente d'envoi", st.waiting));
                if btn(ui, Look::Ghost, t!("Vider la file"), vec2(0.0, 28.0), true).on_hover_text(t!("Ne plus envoyer ces fichiers ; ils restent sur cet ordinateur")).clicked() {
                    ftp.clear_waiting();
                }
            });
        }
        if *c != before {
            // Le résultat affiché ne vaut plus pour ces réglages.
            ftp.clear_test();
        }
        if !ftp.applied(c) {
            note(ui, t!("Les modifications s'appliqueront en quittant la configuration."));
        }
    }

    fn dsp_page(&mut self, ui: &mut Ui, w: f32) {
        use crate::dsp::DspSlot;

        heading(ui, t!("Traitement de son VST"));
        hint(ui, t!("L'onglet sélectionné ci-dessous définit le seul plugin actif (VST3 uniquement, 64 bits). L'autre plugin est complètement désactivé et ne reçoit plus aucun flux audio ni ne consomme de ressources."));

        // Sélecteur exclusif en haut : Désactivé / MasterMe / Stereo Tools
        let mut active = self.db.webcast.dsp.active;
        let opts = [
            (DspSlot::None, t!("Désactivé")),
            (DspSlot::MasterMix, "MasterMe"),
            (DspSlot::StereoTools, "Stereo Tools"),
        ];
        ui.horizontal(|ui| {
            small_label(ui, t!("Plugin actif :"));
            let prev = active;
            segmented(ui, &opts, &mut active, 390.0, 3);
            if active != prev {
                self.db.webcast.dsp.active = active;
                self.bus.vst.set(self.db.webcast.dsp.active_plugin());
                if active != DspSlot::MasterMix {
                    self.w.vst_msg_mm = None;
                }
                if active != DspSlot::StereoTools {
                    self.w.vst_msg_st = None;
                }
                self.status = tf!("Traitement VST : {}", active.label());
            }
        });
        ui.add_space(6.0);

        let (slot, plugin, label, hint) = match self.db.webcast.dsp.active {
            DspSlot::None => {
                egui::Frame::none()
                    .fill(CARD())
                    .stroke(Stroke::new(1.0_f32, LINE()))
                    .rounding(8.0)
                    .inner_margin(14.0)
                    .show(ui, |ui| {
                        ui.set_width((w - 28.0).max(200.0));
                        small_label(ui, t!("Aucun traitement VST actif : le son passe sans traitement et aucun plugin ne tourne."));
                    });
                return;
            }
            DspSlot::MasterMix => (DspSlot::MasterMix, crate::vst::Plugin::MasterMe, "MasterMe", "master_me.vst3"),
            DspSlot::StereoTools => (DspSlot::StereoTools, crate::vst::Plugin::StereoTool, "Stereo Tools", if cfg!(target_os = "macos") { "stereo_tool_64.vst3" } else { "vst_stereo_tool_64.vst3" }),
        };

        egui::Frame::none()
            .fill(CARD())
            .stroke(Stroke::new(1.0_f32, ACCENT()))
            .rounding(8.0)
            .inner_margin(12.0)
            .show(ui, |ui| {
                ui.set_width((w - 24.0).max(200.0));
                ui.horizontal(|ui| {
                    heading(ui, label);
                    ui.colored_label(OK(), tf!("{G_CHECK}  Actif"));
                });
                let mut path_changed = false;
                let mut check_now = false;
                let mut open_now = false;
                let cur_path = match slot {
                    DspSlot::MasterMix => &mut self.db.webcast.dsp.master_mix.path,
                    DspSlot::StereoTools => &mut self.db.webcast.dsp.stereo_tools.path,
                    _ => unreachable!(),
                };
                ui.horizontal(|ui| {
                    if field(ui, cur_path, (w - 370.0).max(200.0), hint, false).changed() {
                        path_changed = true;
                    }
                    if let Some(f) = crate::vst::pick(slot.label(), push(ui, &tf!("{G_FOLDER}  Parcourir..."))) {
                        *cur_path = f.to_string_lossy().to_string();
                        path_changed = true;
                        check_now = true;
                    }
                    if btn(ui, Look::Primary, t!("Ouvrir la fenêtre"), vec2(0.0, 28.0), !cur_path.trim().is_empty())
                        .on_hover_text(t!("Affiche l'interface du plugin actif pour le configurer"))
                        .clicked()
                    {
                        open_now = true;
                    }
                    if btn(ui, Look::Ghost, t!("Effacer"), vec2(0.0, 28.0), !cur_path.is_empty()).clicked() {
                        cur_path.clear();
                        path_changed = true;
                        self.db.webcast.dsp.active = DspSlot::None;
                        self.bus.vst.set(None);
                    }
                });
                let path = cur_path.trim().to_string();
                let msg = match slot {
                    DspSlot::MasterMix => &mut self.w.vst_msg_mm,
                    DspSlot::StereoTools => &mut self.w.vst_msg_st,
                    _ => unreachable!(),
                };
                if path_changed {
                    *msg = None;
                    self.bus.vst.set(self.db.webcast.dsp.active_plugin());
                }
                if check_now {
                    *msg = Some(crate::vst::check(plugin, &path));
                }
                if open_now {
                    let feed = (self.db.webcast.dsp.active == slot)
                        .then(|| self.bus.subscribe(false).ok())
                        .flatten();
                    *msg = Some(crate::vst::open_editor(plugin, &path, feed));
                }
                if let Some(m) = msg {
                    match m.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                        Some((true, t)) => ui.colored_label(OK(), format!("{G_CHECK}  {t}")),
                        Some((false, t)) => ui.colored_label(WARN(), format!("{G_WARNING}  {t}")),
                        None => ui.colored_label(MUTED(), t!("Chargement du plugin…")),
                    };
                }
            });
    }
}

/// État du VST, pour une sortie en marche qui demande le son traité.
pub fn vst_status(ui: &mut Ui, slot: &crate::dsp::VstSlot) {
    let s = slot.status();
    if s.is_empty() {
        ui.colored_label(WARN(), t!("Aucun VST actif : le son passe sans traitement"));
    } else {
        ui.colored_label(if s.starts_with(t!("VST ignoré")) { WARN() } else { OK() }, s);
    }
}

fn ftp_outcome(ui: &mut Ui, o: &Option<(bool, String)>) {
    if let Some((ok, t)) = o {
        ui.add(egui::Label::new(RichText::new(t).color(if *ok { OK() } else { BAD() })).wrap());
    }
}

/// Rappel de la source commune aux sorties webcast, choisie dans la page Audio.
/// Ce que fait un délai de cette durée.
fn delay_note(secs: f64) -> &'static str {
    if secs > 0.0 { t!("La playlist repart toute seule à la fin du délai.") } else { t!("0 seconde : sans fin. La playlist attend que l'on appuie sur SUIVANT.") }
}

fn webcast_source(ui: &mut Ui, device: &str) {
    let device = device_label(device);
    note(ui, &tf!("Source : {device} (carte d'acquisition webcast, à choisir dans la page Audio)."));
}

/// Petit menu en liste, ouvert sous la souris. Chaque ligne porte le numéro de son action ;
/// `None` trace un séparateur. Rend l'action choisie, et vrai si le menu est refermé sans choix
/// (clic à côté ou Échap).
fn popup_list(ctx: &egui::Context, id: &str, title: &str, items: &[Option<(usize, &str, Icon)>], disabled: &[usize], tied: &[usize]) -> (Option<usize>, bool) {
    const W: f32 = 200.0;
    const PAD: f32 = 5.0;
    const SEP: f32 = 7.0;
    let key = egui::Id::new(("popup_list", id));
    let now = ctx.cumulative_pass_nr();
    // Position retenue à l'ouverture ; elle ne vaut que si le menu était affiché juste avant.
    let shown = ctx.data(|d| d.get_temp::<(egui::Pos2, u64)>(key)).filter(|(_, seen)| now.saturating_sub(*seen) <= 1);
    let pos = shown.map(|(p, _)| p).unwrap_or_else(|| {
        let screen = ctx.screen_rect();
        let h = 2.0 * PAD + MENU_H + items.iter().map(|i| if i.is_some() { MENU_H } else { SEP }).sum::<f32>();
        let m = ctx.input(|i| i.pointer.latest_pos()).unwrap_or(screen.center());
        // Près d'un bord, le menu recule pour rester entier à l'écran.
        pos2(m.x.min(screen.right() - W - 2.0 * PAD - 8.0).max(8.0), m.y.min(screen.bottom() - h - 8.0).max(8.0))
    });
    let mut pick = None;
    let area = egui::Area::new(key).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
        window_frame().rounding(8.0).inner_margin(egui::Margin::same(PAD)).show(ui, |ui| {
            compact_menu(ui, W);
            let (r, _) = ui.allocate_exact_size(vec2(W, MENU_H), Sense::hover());
            left(ui.painter(), r, title, bold(11.0), ACCENT_TEXT());
            // Lignes de `tied` : reliées par un trait, comme un fond sonore et ce qui passe dessus.
            let mut ends: Option<(f32, f32)> = None;
            for item in items {
                match item {
                    Some((action, label, ic)) => {
                        let y = ui.cursor().top() + MENU_H / 2.0;
                        if tied.contains(action) {
                            ends = Some((ends.map_or(y, |e| e.0), y));
                        }
                        if menu_row(ui, tinted(*ic), label, !disabled.contains(action)) {
                            pick = Some(*action);
                        }
                    }
                    None => {
                        let (r, _) = ui.allocate_exact_size(vec2(W, SEP), Sense::hover());
                        ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0_f32, LINE()));
                    }
                }
            }
            if let Some((a, b)) = ends.filter(|e| e.1 > e.0) {
                let (x, stroke) = (ui.min_rect().left(), Stroke::new(2.0_f32, K_AUDIO()));
                ui.painter().vline(x, a - 1.0..=b + 1.0, stroke);
                for y in [a, b] {
                    ui.painter().hline(x..=x + 5.0, y, stroke);
                }
            }
        });
    });
    let rect = area.response.rect;
    let closed = shown.is_some()
        && pick.is_none()
        && ctx.input(|i| i.key_pressed(egui::Key::Escape) || (i.pointer.any_pressed() && i.pointer.latest_pos().is_some_and(|p| !rect.contains(p))));
    if closed || pick.is_some() {
        ctx.data_mut(|d| d.remove::<(egui::Pos2, u64)>(key));
    } else {
        ctx.data_mut(|d| d.insert_temp(key, (pos, now)));
    }
    (pick, closed)
}

/// Délai enregistré en minutes, tapé en heures (`max` heures au plus).
fn delay_edit(ui: &mut Ui, min: &mut u32, max: f64) {
    ui.horizontal(|ui| {
        let shown = format!("{}", (*min as f64 / 60.0 * 100.0).round() / 100.0);
        if let Some(t) = digits_edit(ui, shown, 64.0, 5, true) {
            if t.is_empty() {
                *min = 0;
            } else if let Ok(h) = t.parse::<f64>() {
                *min = (h.min(max) * 60.0).round() as u32;
            }
        }
        ui.label("h");
    });
}

fn rating_range(ui: &mut Ui, st: &mut Settings) {
    ui.horizontal(|ui| {
        ui.add_sized(vec2(48.0, 28.0), egui::DragValue::new(&mut st.gen_rating_min).range(1..=10));
        ui.label(t!("plage|à"));
        ui.add_sized(vec2(48.0, 28.0), egui::DragValue::new(&mut st.gen_rating_max).range(1..=10));
    });
}

/// Styles et appréciation de la solution de repli, et le nombre de chansons qu'elle permet.
fn rescue_edit(ui: &mut Ui, r: &mut RandomRule, styles: &[String], songs: &[Song]) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 24.0;
        ui.vertical(|ui| {
            ui.set_width(300.0);
            crate::random_rule::picks(ui, 300.0, t!("Styles"), styles, &mut r.styles);
        });
        ui.vertical(|ui| {
            form(ui, t!("Appréciation"), |ui| {
                ui.horizontal(|ui| {
                    let (a, b) = (r.rating_min, r.rating_max);
                    ui.add_sized(vec2(48.0, 28.0), egui::DragValue::new(&mut r.rating_min).range(1..=10));
                    ui.label(t!("plage|à"));
                    ui.add_sized(vec2(48.0, 28.0), egui::DragValue::new(&mut r.rating_max).range(1..=10));
                    // Une borne pousse l'autre : jamais de plage à l'envers.
                    if r.rating_min > a {
                        r.rating_max = r.rating_max.max(r.rating_min);
                    } else if r.rating_max < b {
                        r.rating_min = r.rating_min.min(r.rating_max);
                    }
                });
            });
            // Compté seulement quand un critère change, et de temps en temps : la base peut être longue.
            let (key, now) = (egui::Id::new("rescue_count"), ui.input(|i| i.time));
            let n = match ui.data(|d| d.get_temp::<(RandomRule, crate::random_rule::Count, f64)>(key)) {
                Some((old, n, at)) if old == *r && now - at < 5.0 => n,
                _ => {
                    let n = crate::random_rule::count(r, songs.iter().filter(|s| s.category != "Jingle").map(|s| s.traits()));
                    ui.data_mut(|d| d.insert_temp(key, (r.clone(), n, now)));
                    n
                }
            };
            ui.add_space(8.0);
            let c = if n.found == 0 { BAD() } else if n.found < 10 { WARN() } else { OK() };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new(n.found.to_string()).font(bold(20.0)).color(c));
                ui.label(RichText::new(tf!("chanson(s) possible(s) sur {}", n.active)).font(reg(12.5)).color(SOFT()));
            });
            if n.found == 0 {
                ui.label(RichText::new(t!("Enlevez un critère")).font(bold(12.0)).color(c));
            } else if n.found < 10 {
                ui.label(RichText::new(t!("Peu de choix : elles reviendront souvent")).font(bold(12.0)).color(c));
            }
        });
    });
}

/// Chemin affiché dans un champ non modifiable.
fn path_box(ui: &mut Ui, path: &str, w: f32) {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
    ui.painter().rect_filled(r, 6.0, FIELD());
    left(ui.painter(), r.shrink2(vec2(2.0, 0.0)), path, mono(11.5), SOFT());
    resp.on_hover_text(path);
}

/// Clé de tri des dossiers : disques locaux (C:, D:, E:…) en premier, puis chemins réseau (UNC),
/// puis le reste, en ordre alphabétique insensible à la casse.
fn folder_sort_key(path: &str) -> (u8, String) {
    let norm = path.replace('\\', "/").to_lowercase();
    let b = norm.as_bytes();
    let group = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        0
    } else if norm.starts_with("//") {
        1
    } else {
        2
    };
    (group, norm)
}

fn cfg_title(p: CfgPage) -> &'static str {
    match p {
        CfgPage::General => t!("Général"),
        CfgPage::Audio => t!("Audio"),
        CfgPage::Music => t!("Musique / Playlist"),
        CfgPage::Mixages => t!("Mixages / Time stretch"),
        CfgPage::Publicite => t!("Publicité"),
        CfgPage::Quotas => t!("Quotas de diffusion"),
        CfgPage::Daypart => t!("Day part"),
        CfgPage::Rotation => t!("Rotation"),
        CfgPage::Listes => t!("Langues"),
        CfgPage::Dossiers => t!("Dossiers"),
        CfgPage::Couleurs => t!("Personnalisation"),
        CfgPage::Raccourcis => t!("Raccourcis clavier et MIDI"),
        CfgPage::Actions => t!("Actions enregistrées"),
        CfgPage::Ai => t!("Intelligence artificielle"),
        CfgPage::AiPrompts => t!("Prompts personnalisés"),
        CfgPage::Silence => t!("Détecteur de silence"),
        CfgPage::Stretch => t!("Time stretch"),
        CfgPage::Sauvegarde => t!("Sauvegarde des données"),
        CfgPage::Log => t!("Log d'erreurs"),
        CfgPage::Verrouillage => t!("Verrouillage"),
        CfgPage::Remote => t!("Contrôle à distance"),
        CfgPage::Webcast => t!("Stream / Pige / VST"),
        CfgPage::Encoders => t!("Encodeurs"),
        CfgPage::Audience => t!("Audience des encodeurs"),
        CfgPage::Pige => t!("Pige"),
        CfgPage::Ftp => t!("Serveur FTP"),
        CfgPage::Monitor => t!("Sortie pré-écoute"),
        CfgPage::Dsp => t!("Traitement VST"),
        CfgPage::BugReport => t!("Signaler un bug"),
        CfgPage::APropos => t!("À propos"),
    }
}

/// Lignes du journal montrées à la fois.
const LOG_SHOWN: usize = 500;

/// Fichiers d'une liste M3U. Un chemin relatif part du dossier de la liste.
/// Fichier M3U prêt à charger comme une playlist, une fois la durée de ses titres lue en arrière-plan.
pub struct M3u {
    rx: std::sync::mpsc::Receiver<SavedPlaylist>,
    list: Option<SavedPlaylist>,
}

/// Numéro du fichier M3U parmi les playlists de la fenêtre.
const M3U_ID: u64 = u64::MAX;

impl M3u {
    fn open(file: &std::path::Path) -> Result<Self, String> {
        let b = std::fs::read(file).map_err(|e| e.to_string())?;
        let paths = m3u_paths(&crate::csv_io::decode_bytes(&b), file.parent().unwrap_or(std::path::Path::new("")));
        if paths.is_empty() {
            return Err(t!("Ce fichier M3U ne contient aucun titre.").into());
        }
        let title = crate::files::stem(&file.to_string_lossy());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let item = |path: String| {
                let kind = if path.contains("://") { ItemKind::Stream } else { ItemKind::File };
                // Un fichier absent ne compte pas dans l'heure de fin : il sera sauté.
                let end = if kind == ItemKind::File && crate::files::exists(&path) { crate::audio::quick_duration(&path).unwrap_or(0.0) } else { 0.0 };
                PlaylistItem { kind, title: short_name(&path), path, marks: Marks { end, ..Default::default() }, ..Default::default() }
            };
            let items = paths.into_iter().map(item).collect();
            drop(tx.send(SavedPlaylist { id: M3U_ID, title, items, ..Default::default() }));
        });
        Ok(M3u { rx, list: None })
    }
}

fn m3u_paths(text: &str, dir: &std::path::Path) -> Vec<String> {
    let lines = text.lines().map(|l| l.trim().trim_start_matches('\u{feff}')).filter(|l| !l.is_empty() && !l.starts_with('#'));
    lines.map(|l| if l.contains("://") { l.to_string() } else { dir.join(l).to_string_lossy().into() }).collect()
}

#[cfg(test)]
mod m3u_tests {
    #[test]
    fn chemins_relatifs() {
        let dir = std::env::temp_dir();
        let full = dir.join("x.mp3").to_string_lossy().to_string();
        let l = super::m3u_paths(&format!("\u{feff}#EXTM3U\r\nx.mp3\r\n\r\n{full}\r\nhttp://radio/flux"), &dir);
        assert_eq!(l, [full.clone(), full, "http://radio/flux".into()]);
    }
}

#[cfg(test)]
mod heure_tests {
    use super::*;
    use egui::{pos2, Event, Key, Modifiers, PointerButton};

    /// Une heure se tape à la main : validée par Entrée ou par un clic ailleurs, bornée à 23.
    #[test]
    fn heure_tapee_a_la_main() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut secs = 8 * 3600 + 30;
        let mut t = 0.0;
        let mut frame = |secs: &mut u32, events: Vec<Event>| {
            t += 0.1;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))), time: Some(t), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| time_edit(ui, secs, true));
            });
        };
        let button = |at, pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let field = pos2(22.0, 20.0);
        for (text, enter, want) in [("11", true, 11 * 3600 + 30), ("7", false, 7 * 3600 + 30), ("45", true, 23 * 3600 + 30), ("abc", true, 23 * 3600 + 30)] {
            frame(&mut secs, vec![Event::PointerMoved(field)]);
            frame(&mut secs, vec![button(field, true)]);
            frame(&mut secs, vec![button(field, false)]);
            frame(&mut secs, vec![]);
            let before = secs;
            frame(&mut secs, vec![Event::Text(text.into())]);
            assert_eq!(secs, before, "rien ne change pendant la saisie");
            if enter {
                frame(&mut secs, vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
            } else {
                let away = pos2(300.0, 250.0);
                frame(&mut secs, vec![Event::PointerMoved(away)]);
                frame(&mut secs, vec![button(away, true)]);
                frame(&mut secs, vec![button(away, false)]);
            }
            frame(&mut secs, vec![]);
            frame(&mut secs, vec![]);
            assert_eq!(secs, want, "« {text} »");
        }
    }
}
