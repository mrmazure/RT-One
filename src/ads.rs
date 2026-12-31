//! Publicité par client : fichiers, périodes de diffusion et programmation date par date
//! dans les séquences horaires (au hasard ou en cliquant dans le tableau).

use crate::i18n::tr;
use crate::lock::{self, Can, Key};
use crate::app::App;
use crate::editors::{action, fmt_date, right};
use crate::engine::date_in;
use crate::model::*;
use crate::theme::*;
use crate::widgets::{col_widths, compact_menu, menu_row, tinted, Icon, grid_row, header_row, list_row, Cell, ROW_H};
use crate::windows::{client_kinds, editable_combo, date_edit, days_edit, hours_edit};
use chrono::{Datelike, Duration, NaiveDate, Timelike};
use egui::{pos2, vec2, Align2, Color32, Rect, RichText, Sense, Ui};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Longueur maximale de la période affichée dans le tableau.
const MAX_DAYS: i64 = 366;

/// État de la programmation dans la fiche client.
#[derive(Default)]
pub struct PlanState {
    /// 0 = fichiers, 1 = programmation, 2 = fiche client
    pub page: usize,
    /// Nom des séquences affichées ; vide = toutes.
    pub name: String,
    pub from: String,
    pub to: String,
    /// Client pour lequel « Fichier au hasard » est choisi à la place d'un fichier.
    pub random: Option<u64>,
    pub count: u32,
    pub total: bool,
    /// Fichier et dates pour lesquels la période a été proposée.
    key: (u64, String, String),
    /// Dernière case cliquée, départ d'un bloc avec Maj : fichier, séquence, date, cochée ou vidée.
    anchor: Option<(u64, u64, String, bool)>,
    /// Client dont la suppression attend une confirmation.
    pub confirm: Option<u64>,
    /// Passages du fichier avant la dernière action groupée.
    undo: Option<(u64, Vec<Placement>)>,
    pub week: i64,
}

// ---------------------------------------------------------------- sélection multiple

/// Lignes sélectionnées dans les listes, et réglages à appliquer à toutes.
#[derive(Default)]
pub struct Multi {
    pub seqs: HashSet<u64>,
    pub spots: HashSet<u64>,
    /// Suppression en attente de confirmation : elle ne vaut que pour cette sélection exacte.
    pub ask: Option<HashSet<u64>>,
    /// La même, pour les objets échus.
    pub old: Option<HashSet<u64>>,
    seq: Sequence,
    seq_on: [bool; 8],
    spot: Spot,
    spot_on: [bool; 6],
}

/// Garde la sélection cohérente avec les lignes visibles : rien de caché ne reste sélectionné.
/// `main` est la ligne ouverte dans le panneau. Ctrl+A sélectionne tout, hors saisie de texte.
pub fn keep_selection(ui: &Ui, main: &mut Option<u64>, set: &mut HashSet<u64>, order: &[u64]) {
    *main = main.filter(|id| order.contains(id));
    set.retain(|id| order.contains(id));
    match *main {
        // Une ligne ouverte par ailleurs (création, copie...) devient la sélection.
        Some(id) if !set.contains(&id) => *set = HashSet::from([id]),
        None => set.clear(),
        _ => {}
    }
    if ui.memory(|m| m.focused().is_none()) && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::A)) {
        set.extend(order);
        *main = main.or(order.first().copied());
    }
}

/// Clic sur une ligne : seul, Ctrl (ajoute ou retire) ou Maj (jusqu'à la dernière ligne cliquée).
pub fn pick(ui: &Ui, main: &mut Option<u64>, set: &mut HashSet<u64>, order: &[u64], id: u64) {
    let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
    select(main, set, order, id, ctrl, shift);
}

fn select(main: &mut Option<u64>, set: &mut HashSet<u64>, order: &[u64], id: u64, ctrl: bool, shift: bool) {
    let at = |x: u64| order.iter().position(|o| *o == x);
    if let Some((a, b)) = main.filter(|_| shift).and_then(at).zip(at(id)) {
        set.extend(&order[a.min(b)..=a.max(b)]);
    } else if ctrl && set.remove(&id) {
        *main = main.filter(|m| *m != id).or(order.iter().copied().find(|o| set.contains(o)));
        return;
    } else {
        if !ctrl {
            set.clear();
        }
        set.insert(id);
    }
    *main = Some(id);
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum RowAct {
    Duplicate,
    /// Séquence copiée avec ses passages programmés à venir.
    DuplicatePlanned,
    Delete,
}

/// Clic droit sur une ligne : dupliquer ou supprimer, pour toute la sélection si la ligne en fait partie.
pub fn row_menu(resp: &egui::Response, set: &HashSet<u64>, id: u64, can: Can) -> Option<RowAct> {
    menu_of(resp, set, id, can, &[(Icon::Copy, t!("Dupliquer"), RowAct::Duplicate), (Icon::Cross, t!("Supprimer"), RowAct::Delete)])
}

/// Menu d'une séquence : la copie peut reprendre les passages programmés date par date.
pub fn seq_menu(resp: &egui::Response, set: &HashSet<u64>, id: u64, planned: bool, can: Can) -> Option<RowAct> {
    if !planned {
        return row_menu(resp, set, id, can);
    }
    let rows = [
        (Icon::Copy, t!("Dupliquer avec ses publicités programmées"), RowAct::DuplicatePlanned),
        (Icon::Copy, t!("Dupliquer sans la programmation"), RowAct::Duplicate),
        (Icon::Cross, t!("Supprimer"), RowAct::Delete),
    ];
    menu_of(resp, set, id, can, &rows)
}

fn menu_of(resp: &egui::Response, set: &HashSet<u64>, id: u64, can: Can, rows: &[(Icon, &str, RowAct)]) -> Option<RowAct> {
    let mut act = None;
    resp.context_menu(|ui| {
        compact_menu(ui, if rows.len() > 2 { 330.0 } else { 170.0 });
        let n = if set.contains(&id) { set.len() } else { 1 };
        let sfx = if n > 1 { format!(" ({n})") } else { String::new() };
        for &(icon, label, a) in rows {
            if menu_row(ui, tinted(icon), &format!("{label}{sfx}"), if a == RowAct::Delete { can.delete } else { can.add }) {
                act = Some(a);
                ui.close_menu();
            }
        }
    });
    act
}

/// Bouton de suppression ; à plusieurs lignes (ou si `always`), il demande confirmation.
pub fn delete_button(ui: &mut Ui, ask: &mut Option<HashSet<u64>>, ids: &HashSet<u64>, label: &str, what: &str, always: bool, can: Key) -> bool {
    let n = ids.len();
    if n > 0 && ask.as_ref() == Some(ids) {
        let sure = if n > 1 { tf!("Supprimer {n} {what} et leur programmation") } else { t!("Supprimer avec sa programmation").into() };
        let yes = action(ui, Look::Danger, G_TRASH, &sure, can);
        if yes || btn(ui, Look::Ghost, t!("Garder"), vec2(0.0, 34.0), true).clicked() {
            *ask = None;
        }
        return yes;
    }
    let label = if n > 1 { format!("{label} ({n})") } else { label.to_string() };
    let hit = action(ui, Look::Ghost, G_TRASH, &label, can.when(n > 0));
    if hit && (always || n > 1) {
        *ask = Some(ids.clone());
        return false;
    }
    hit
}

/// Réglage facultatif : la case dit s'il faut le changer partout.
fn option(ui: &mut Ui, on: &mut bool, label: &str, add: impl FnOnce(&mut Ui)) {
    check(ui, on, label);
    if *on {
        add(ui);
        ui.add_space(4.0);
    }
}

fn yes_no(ui: &mut Ui, v: &mut bool) {
    segmented(ui, &[(true, t!("Oui")), (false, t!("Non"))], v, 160.0, 2);
}

fn two_dates(ui: &mut Ui, w: f32, from: &mut String, to: &mut String) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let half = (w - 8.0) / 2.0;
        form(ui, t!("Du"), |ui| date_edit(ui, "m_from", from, half, t!("Sans limite")));
        form(ui, t!("Au (inclus)"), |ui| date_edit(ui, "m_to", to, half, t!("Sans limite")));
    });
}

/// Réglages communs à plusieurs séquences. Rend le message à afficher après une action.
pub fn seq_bulk(ui: &mut Ui, w: f32, db: &mut Database, m: &mut Multi, spots: &[(u64, String, f64)]) -> Option<String> {
    let n = m.seqs.len();
    let (on, t) = (&mut m.seq_on, &mut m.seq);
    // Tant que rien n'est coché, on part des valeurs de la première séquence sélectionnée.
    if !on.contains(&true) {
        if let Some(s) = db.sequences.iter().find(|s| m.seqs.contains(&s.id)) {
            *t = s.clone();
        }
    }
    heading(ui, &tf!("{n} séquences sélectionnées"));
    hint(ui, t!("Cochez ce qu'il faut changer partout ; le reste ne bouge pas."));
    ui.add_space(4.0);
    option(ui, &mut on[0], t!("Titre"), |ui| _ = field(ui, &mut t.title, w, "", false));
    option(ui, &mut on[1], t!("Commentaire"), |ui| _ = field(ui, &mut t.comment, w, "", false));
    option(ui, &mut on[2], t!("Dates"), |ui| two_dates(ui, w, &mut t.start_date, &mut t.end_date));
    option(ui, &mut on[3], t!("Jours"), |ui| days_edit(ui, &mut t.days));
    option(ui, &mut on[4], t!("Jingles avant et après"), |ui| {
        field(ui, &mut t.jingle_before, w, t!("Aucun jingle avant"), false);
        field(ui, &mut t.jingle_after, w, t!("Aucun jingle après"), false);
    });
    option(ui, &mut on[5], t!("Active"), |ui| yes_no(ui, &mut t.enabled));
    option(ui, &mut on[6], t!("Diffusion forcée"), |ui| yes_no(ui, &mut t.forced));
    option(ui, &mut on[7], t!("Rotation interne (ordre des spots)"), |ui| {
        yes_no(ui, &mut t.rotation);
        small_hint(ui, t!("Fait tourner aléatoirement l'ordre des spots dans chaque séquence."));
    });
    let mut msg = None;
    if btn(ui, Look::Primary, &tf!("Appliquer aux {n} séquences"), vec2(w, 34.0), on.contains(&true)).clicked() {
        for s in db.sequences.iter_mut().filter(|s| m.seqs.contains(&s.id)) {
            if on[0] { s.title = t.title.clone(); }
            if on[1] { s.comment = t.comment.clone(); }
            if on[2] { s.start_date = t.start_date.clone(); s.end_date = t.end_date.clone(); }
            if on[3] { s.days = t.days.clone(); }
            if on[4] { s.jingle_before = t.jingle_before.clone(); s.jingle_after = t.jingle_after.clone(); }
            if on[5] { s.enabled = t.enabled; }
            if on[6] { s.forced = t.forced; }
            if on[7] { s.rotation = t.rotation; }
        }
        *on = Default::default();
        msg = Some(tf!("{n} séquences modifiées"));
    }
    ui.add_space(8.0);
    heading(ui, t!("Objets diffusés à chaque passage"));
    let used: HashSet<u64> = db.sequences.iter().filter(|s| m.seqs.contains(&s.id)).flat_map(|s| s.spot_ids.iter().copied()).collect();
    let (mut add, mut remove) = (None, None);
    egui::ComboBox::from_id_salt("bulk_add").selected_text(t!("Ajouter un objet à toutes...")).width(w).show_ui(ui, |ui| {
        for (id, name, d) in spots {
            if ui.selectable_label(false, format!("{name}  {}", dur(*d))).clicked() {
                add = Some(*id);
            }
        }
    });
    egui::ComboBox::from_id_salt("bulk_rm").selected_text(t!("Retirer un objet de toutes...")).width(w).show_ui(ui, |ui| {
        if used.len() > 1 && ui.selectable_label(false, t!("Tous les objets")).clicked() {
            remove = Some(used.clone());
        }
        for (id, name, _) in spots.iter().filter(|s| used.contains(&s.0)) {
            if ui.selectable_label(false, name).clicked() {
                remove = Some(HashSet::from([*id]));
            }
        }
    });
    if add.is_some() || remove.is_some() {
        let mut k = 0;
        for s in db.sequences.iter_mut().filter(|s| m.seqs.contains(&s.id)) {
            let before = s.spot_ids.len();
            if let Some(id) = add.filter(|id| !s.spot_ids.contains(id)) {
                s.spot_ids.push(id);
            }
            if let Some(r) = &remove {
                s.spot_ids.retain(|id| !r.contains(id));
            }
            k += (s.spot_ids.len() != before) as usize;
        }
        msg = Some(tf!("Objets mis à jour dans {k} séquence(s)"));
    }
    msg
}

/// Réglages communs à plusieurs fichiers publicitaires.
pub fn spot_bulk(ui: &mut Ui, w: f32, db: &mut Database, m: &mut Multi) -> Option<String> {
    let n = m.spots.len();
    let (on, t) = (&mut m.spot_on, &mut m.spot);
    if !on.contains(&true) {
        if let Some(s) = db.spots.iter().find(|s| m.spots.contains(&s.id)) {
            *t = s.clone();
        }
    }
    heading(ui, &tf!("{n} fichiers sélectionnés"));
    hint(ui, t!("Cochez ce qu'il faut changer partout ; le reste ne bouge pas."));
    ui.add_space(4.0);
    option(ui, &mut on[0], t!("Dates de diffusion"), |ui| two_dates(ui, w, &mut t.start_date, &mut t.end_date));
    option(ui, &mut on[1], t!("Client"), |ui| {
        egui::ComboBox::from_id_salt("bulk_client").selected_text(db.client_name(t.client_id)).width(w).show_ui(ui, |ui| {
            for c in &db.clients {
                ui.selectable_value(&mut t.client_id, c.id, &c.name);
            }
        });
    });
    option(ui, &mut on[2], t!("Jours"), |ui| days_edit(ui, &mut t.days));
    option(ui, &mut on[3], t!("Heures autorisées"), |ui| hours_edit(ui, &mut t.hours));
    option(ui, &mut on[4], t!("Diffusions quotidiennes max. (0 = sans limite)"), |ui| _ = ui.add_sized(vec2(90.0, 28.0), egui::DragValue::new(&mut t.max_per_day).range(0..=200)));
    option(ui, &mut on[5], t!("Position dans la séquence"), |ui| {
        _ = segmented(ui, &[(0u8, t!("Premier")), (1, t!("Dernier")), (2, t!("Aléatoire")), (3, t!("Libre"))], &mut t.position, w, 4);
    });
    if !btn(ui, Look::Primary, &tf!("Appliquer aux {n} fichiers"), vec2(w, 34.0), on.contains(&true)).clicked() {
        return None;
    }
    for s in db.spots.iter_mut().filter(|s| m.spots.contains(&s.id)) {
        if on[0] { s.start_date = t.start_date.clone(); s.end_date = t.end_date.clone(); }
        if on[1] { s.client_id = t.client_id; }
        if on[2] { s.days = t.days.clone(); }
        if on[3] { s.hours = t.hours.clone(); }
        if on[4] { s.max_per_day = t.max_per_day; }
        if on[5] { s.position = t.position; }
    }
    *on = Default::default();
    Some(tf!("{n} fichiers modifiés"))
}

// ---------------------------------------------------------------- règles

pub fn day_key(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub fn weekday(d: NaiveDate) -> usize {
    d.weekday().num_days_from_monday() as usize
}

pub fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

pub fn seq_open(s: &Sequence, key: &str, wd: usize) -> bool {
    s.enabled && s.days.get(wd).copied().unwrap_or(true) && date_in(key, &s.start_date, &s.end_date)
}

pub fn spot_open(s: &Spot, key: &str, wd: usize, hour: usize) -> bool {
    date_in(key, &s.start_date, &s.end_date) && s.days.get(wd).copied().unwrap_or(true) && s.hours.get(hour).copied().unwrap_or(true)
}

/// Un passage « fichier au hasard » porte ce repère et le numéro du client à la place d'un spot.
const RANDOM: u64 = 1 << 62;
pub const RANDOM_LABEL: &str = k!("Fichier au hasard");

pub fn random_id(client_id: u64) -> u64 {
    RANDOM | client_id
}

/// Client d'un passage « fichier au hasard ».
pub fn random_client(id: u64) -> Option<u64> {
    (id & RANDOM != 0).then_some(id & !RANDOM)
}

/// Ce qu'on programme : un fichier, ou n'importe lequel de ceux du client.
struct Target<'a> {
    id: u64,
    files: Vec<&'a Spot>,
}

impl Target<'_> {
    fn open(&self, key: &str, wd: usize, hour: usize) -> bool {
        self.files.iter().any(|s| spot_open(s, key, wd, hour))
    }

    /// Dates couvertes par tous les fichiers ; vide = sans limite.
    fn dates(&self) -> (String, String) {
        let bound = |v: Vec<&String>, last: bool| {
            if v.iter().any(|d| d.is_empty()) {
                return String::new();
            }
            let d = if last { v.into_iter().max() } else { v.into_iter().min() };
            d.cloned().unwrap_or_default()
        };
        (bound(self.files.iter().map(|s| &s.start_date).collect(), false), bound(self.files.iter().map(|s| &s.end_date).collect(), true))
    }
}

impl Database {
    fn target(&self, id: u64) -> Option<Target> {
        let client = random_client(id);
        let files: Vec<&Spot> = self.spots.iter().filter(|s| s.id == id || Some(s.client_id) == client).collect();
        (!files.is_empty()).then_some(Target { id, files })
    }

    /// Client d'un spot ou d'un passage « fichier au hasard ».
    fn ad_client(&self, id: u64) -> Option<u64> {
        random_client(id).or_else(|| self.spots.iter().find(|s| s.id == id).map(|s| s.client_id))
    }

    fn ad_title(&self, id: u64) -> String {
        if random_client(id).is_some() {
            return tr(RANDOM_LABEL).into();
        }
        self.spots.iter().find(|s| s.id == id).map(|s| s.title.clone()).unwrap_or_else(|| t!("(supprimé)").into())
    }

    /// « Client - titre », comme à l'antenne.
    pub fn ad_label(&self, id: u64) -> String {
        match self.ad_client(id) {
            Some(c) => format!("{} - {}", self.client_name(c), self.ad_title(id)),
            None => t!("(supprimé)").into(),
        }
    }

    /// Durée d'une publicité ; pour un fichier au hasard, la moyenne de ceux valables à cette date.
    pub fn ad_seconds(&self, id: u64, key: &str) -> f64 {
        let Some(t) = self.target(id) else { return 0.0 };
        let mut files = t.files;
        if random_client(id).is_some() {
            files.retain(|s| date_in(key, &s.start_date, &s.end_date));
        }
        files.iter().map(|s| s.length()).sum::<f64>() / files.len().max(1) as f64
    }

    /// Fichiers d'un client diffusables à ce moment.
    pub fn open_files(&self, client_id: u64, key: &str, wd: usize, hour: usize) -> Vec<&Spot> {
        self.spots.iter().filter(|s| s.client_id == client_id && spot_open(s, key, wd, hour)).collect()
    }

    /// Spots programmés dans une séquence à une date.
    pub fn placed_in(&self, seq_id: u64, date: &str) -> Vec<u64> {
        self.spot_plan.iter().filter(|p| p.seq_id == seq_id && p.date == date).map(|p| p.spot_id).collect()
    }

    /// Spots d'une séquence valables à cette date : les permanents, puis les programmés, sans doublon.
    /// Un passage « fichier au hasard » y reste tel quel : le tirage se fait à la diffusion.
    pub fn sequence_spots(&self, seq: &Sequence, placed: &[u64], key: &str, wd: usize, hour: usize) -> Vec<u64> {
        let mut out: Vec<u64> = vec![];
        for (k, id) in seq.spot_ids.iter().chain(placed).enumerate() {
            // Un spot permanent peut être mis plusieurs fois exprès ; un programmé ne s'y ajoute pas.
            if k >= seq.spot_ids.len() && out.contains(id) {
                continue;
            }
            if self.target(*id).is_some_and(|t| t.open(key, wd, hour)) {
                out.push(*id);
            }
        }
        out
    }

    /// Durée d'un habillage (avant, entre ou après les pubs).
    /// Pour une règle de jingle aléatoire, prend la moyenne des jingles actifs de la famille.
    pub fn packaging_duration(&self, list: &[PlaylistItem]) -> f64 {
        list.iter()
            .enumerate()
            .map(|(i, it)| {
                if it.kind == ItemKind::Jingle {
                    if let Some(rule) = &it.rule {
                        let cands: Vec<&Jingle> = self
                            .jingles
                            .iter()
                            .filter(|j| j.enabled && rule.accepts_jingle(&j.family, &j.group))
                            .collect();
                        if !cands.is_empty() {
                            let sum: f64 = cands
                                .iter()
                                .map(|j| {
                                    let mp = if j.marks.outro > j.marks.start { j.marks.outro } else { j.marks.end };
                                    (mp - j.marks.start).max(0.0)
                                })
                                .sum();
                            return sum / cands.len() as f64;
                        }
                    }
                }
                crate::app::advance(it, &list[i + 1..])
            })
            .sum()
    }

    /// Ce fichier a-t-il déjà eu tous ses passages de ce jour ?
    pub fn ad_full(&self, id: u64, key: &str) -> bool {
        self.spots.iter().any(|s| s.id == id && s.max_per_day > 0 && s.plays_date == key && s.plays_today >= s.max_per_day)
    }

    /// Durée estimée d'une séquence publicitaire à une date précise, habillage compris.
    pub fn sequence_duration_on(&self, seq: &Sequence, date: NaiveDate) -> f64 {
        let key = day_key(date);
        let wd = weekday(date);
        let hour = (seq.time / 3600) as usize;
        let src = self.sequence_source(seq, date);
        let placed = self.placed_in(src.id, &key);
        let mut ids = self.sequence_spots(src, &placed, &key, wd, hour);
        // Le maximum du jour n'écarte pas un passage programmé.
        ids.retain(|id| placed.contains(id) || !self.ad_full(*id, &key));
        if ids.is_empty() {
            return 0.0;
        }
        let spots_dur: f64 = ids.iter().map(|id| self.ad_seconds(*id, &key)).sum();
        let pkg = self.packaging_by_id(seq.packaging_id);
        let before = if !pkg.before.is_empty() {
            self.packaging_duration(&pkg.before)
        } else if !seq.jingle_before.is_empty() {
            4.0
        } else {
            0.0
        };
        let between = if ids.len() > 1 && !pkg.between.is_empty() {
            (ids.len() - 1) as f64 * self.packaging_duration(&pkg.between)
        } else {
            0.0
        };
        let after = if !pkg.after.is_empty() {
            self.packaging_duration(&pkg.after)
        } else if !seq.jingle_after.is_empty() {
            4.0
        } else {
            0.0
        };
        before + spots_dur + between + after
    }

    /// Date de référence pour estimer la durée d'une séquence dans une playlist ou un modèle :
    /// - Modèle ou playlist sans date : occurrence ouverte la plus proche à partir d'aujourd'hui.
    /// - Date unique (date de début seule, ou début == fin) : cette date exacte.
    /// - Plage de dates (début et fin différentes) : occurrence ouverte la plus proche dans la plage.
    pub fn sequence_ref_date(&self, seq: &Sequence, playlist: &SavedPlaylist, today: NaiveDate) -> NaiveDate {
        let parse = |s: &str| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok();
        let nearest = |from: NaiveDate, until: NaiveDate, use_pl_days: bool| -> Option<NaiveDate> {
            let mut d = from;
            let mut fallback = None;
            while d <= until {
                let wd = weekday(d);
                if seq_open(seq, &day_key(d), wd) {
                    if !use_pl_days || playlist.days.get(wd).copied().unwrap_or(true) {
                        return Some(d);
                    }
                    if fallback.is_none() {
                        fallback = Some(d);
                    }
                }
                d = d.succ_opt()?;
            }
            fallback
        };
        if playlist.kind == PlaylistKind::Template {
            return nearest(today, today + Duration::days(MAX_DAYS), false).unwrap_or(today);
        }
        let start = parse(&playlist.start_date);
        let end = parse(&playlist.end_date);
        match (start, end) {
            (Some(s), None) => s,
            (Some(s), Some(e)) if s == e => s,
            (Some(s), Some(e)) => {
                let (lo, hi) = if s <= e { (s, e) } else { (e, s) };
                if today >= lo && today <= hi {
                    nearest(today, hi, true)
                        .or_else(|| nearest(lo, hi, true))
                        .unwrap_or(today)
                } else {
                    nearest(lo, hi, true).unwrap_or(lo)
                }
            }
            (None, Some(e)) => {
                if today <= e {
                    nearest(today, e, true).unwrap_or(today)
                } else {
                    e
                }
            }
            (None, None) => nearest(today, today + Duration::days(MAX_DAYS), true).unwrap_or(today),
        }
    }

    /// Date de référence et durée estimée (habillage inclus) pour une séquence dans une playlist/modèle.
    pub fn sequence_estimate(&self, seq: &Sequence, playlist: &SavedPlaylist, today: NaiveDate) -> (NaiveDate, f64) {
        let date = self.sequence_ref_date(seq, playlist, today);
        (date, self.sequence_duration_on(seq, date))
    }
}

/// Vrai si la ligne `i` est un repère de séquence pub sans éléments enfants déjà développés juste après.
pub fn is_standalone_seq_marker(items: &[PlaylistItem], i: usize) -> bool {
    let it = &items[i];
    if it.kind != ItemKind::SequenceMarker {
        return false;
    }
    let Some(sid) = it.sequence_id else {
        return false;
    };
    !items.get(i + 1).is_some_and(|next| next.sequence_id == Some(sid))
}

impl Database {

    /// Copie des séquences, chacune au prochain quart d'heure sans séquence, avec les passages programmés
    /// à partir de la date `planned` si elle est donnée. Renvoie les nouveaux numéros.
    pub fn duplicate_sequences(&mut self, ids: &HashSet<u64>, planned: Option<&str>) -> Vec<u64> {
        let src: Vec<Sequence> = self.sequences.iter().filter(|s| ids.contains(&s.id)).cloned().collect();
        let mut made = vec![];
        for mut c in src {
            let from = c.time;
            let free = (1..96).map(|k| (from + k * 900) % 86_400).find(|t| !self.sequences.iter().any(|s| s.time == *t));
            c.time = free.unwrap_or((from + 900) % 86_400);
            let old = std::mem::replace(&mut c.id, self.new_id());
            if let Some(day) = planned {
                // Un objet qui ne passe jamais à la nouvelle heure n'y est pas recopié.
                let hour = c.time as usize / 3600;
                let open = |id: u64| self.target(id).is_some_and(|t| t.files.iter().any(|s| s.hours.get(hour).copied().unwrap_or(true)));
                let same = self.spot_plan.iter().filter(|p| p.seq_id == old && p.date.as_str() >= day && open(p.spot_id));
                let copies: Vec<Placement> = same.map(|p| Placement { seq_id: c.id, ..p.clone() }).collect();
                self.spot_plan.extend(copies);
            }
            // Sinon la copie d'une séquence déjà passée ne serait pas diffusée aujourd'hui.
            c.last_fired.clear();
            made.push(c.id);
            self.sequences.push(c);
        }
        self.sequences.sort_by_key(|s| s.time);
        made
    }

    /// Copie des objets, chacun sous l'original, compteurs à zéro et sans programmation.
    pub fn duplicate_spots(&mut self, ids: &HashSet<u64>) -> Vec<u64> {
        let src: Vec<Spot> = self.spots.iter().filter(|s| ids.contains(&s.id)).cloned().collect();
        let mut made = vec![];
        for old in src {
            let id = self.new_id();
            let copy = Spot { id, title: tf!("{} (copie)", old.title), plays_today: 0, plays_total: 0, plays_date: String::new(), ..old.clone() };
            let at = self.spots.iter().position(|s| s.id == old.id).map_or(self.spots.len(), |i| i + 1);
            self.spots.insert(at, copy);
            made.push(id);
        }
        made
    }

    pub fn client_kind(&self, id: u64) -> String {
        self.clients.iter().find(|c| c.id == id).map(|c| c.kind.trim().to_string()).unwrap_or_default()
    }

    /// Copie la fiche d'un client et ses fichiers, sans leur programmation.
    pub fn duplicate_client(&mut self, id: u64) -> Option<u64> {
        let at = self.clients.iter().position(|c| c.id == id)?;
        let old = self.clients[at].clone();
        let new = self.new_id();
        self.clients.insert(at + 1, Client { id: new, name: tf!("{} (copie)", old.name), ..old });
        let files: Vec<Spot> = self.spots.iter().filter(|s| s.client_id == id).cloned().collect();
        for f in files {
            let spot_id = self.new_id();
            self.spots.push(Spot { id: spot_id, client_id: new, plays_today: 0, plays_total: 0, plays_date: String::new(), ..f });
        }
        Some(new)
    }

    /// Supprime un client, ses fichiers et leur programmation.
    pub fn remove_client(&mut self, id: u64) {
        let files: Vec<u64> = self.spots.iter().filter(|s| s.client_id == id).map(|s| s.id).collect();
        self.remove_spots(&files);
        self.remove_spots(&[random_id(id)]);
        self.clients.retain(|c| c.id != id);
    }

    /// Supprime des séquences et les passages qui y étaient programmés.
    pub fn remove_sequences(&mut self, ids: &HashSet<u64>) {
        self.sequences.retain(|s| !ids.contains(&s.id));
        self.spot_plan.retain(|p| !ids.contains(&p.seq_id));
    }

    /// Supprime des spots, partout où ils étaient placés.
    pub fn remove_spots(&mut self, ids: &[u64]) {
        self.spots.retain(|s| !ids.contains(&s.id));
        self.spot_plan.retain(|p| !ids.contains(&p.spot_id));
        for q in self.sequences.iter_mut() {
            q.spot_ids.retain(|x| !ids.contains(x));
        }
    }

    /// Séquences portant ce nom (toutes si vide), dans l'ordre des horaires.
    fn named_sequences(&self, name: &str) -> Vec<&Sequence> {
        let mut v: Vec<&Sequence> = self.sequences.iter().filter(|s| name.is_empty() || same_name(&s.title, name)).collect();
        v.sort_by_key(|s| s.time);
        v
    }

    fn sequence_names(&self) -> Vec<(String, usize)> {
        let mut v: Vec<(String, usize)> = vec![];
        for s in &self.sequences {
            match v.iter_mut().find(|n| same_name(&n.0, &s.title)) {
                Some(n) => n.1 += 1,
                None => v.push((s.title.trim().to_string(), 1)),
            }
        }
        v.sort_by_key(|n| n.0.to_lowercase());
        v
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Slot {
    /// Séquence ou fichier non valable à cette date.
    Closed,
    /// Horaire déjà passé.
    Past,
    /// Le fichier passe à chaque diffusion de cette séquence.
    Fixed,
    Free,
    Placed { past: bool, open: bool },
}

/// Instant présent : date et secondes depuis minuit.
type Now = (NaiveDate, u32);

fn slot(spot: &Target, seq: &Sequence, d: NaiveDate, key: &str, placed: bool, now: Now) -> Slot {
    let past = d < now.0 || (d == now.0 && seq.time <= now.1);
    let wd = weekday(d);
    let open = seq_open(seq, key, wd) && spot.open(key, wd, (seq.time / 3600) as usize);
    if placed {
        Slot::Placed { past, open }
    } else if !open {
        Slot::Closed
    } else if seq.spot_ids.contains(&spot.id) {
        Slot::Fixed
    } else if past {
        Slot::Past
    } else {
        Slot::Free
    }
}

/// Place le fichier au hasard jusqu'à `count` passages, par jour ou sur toute la période. La journée
/// est découpée en parts égales pour que les passages ne se suivent pas. Les passages déjà choisis
/// comptent. Les cases sans autre fichier du même client sont prises en premier ; puis, avec `apart`,
/// les heures sans publicité d'un client du même type. Rend les passages ajoutés, ceux restés sans
/// place, ceux posés malgré tout près d'un même type, et ceux posés avec un autre fichier du client.
fn spread(db: &mut Database, rng: &mut Rng, spot_id: u64, name: &str, dates: &[NaiveDate], (count, total, apart): (usize, bool, bool), now: Now) -> (usize, usize, usize, usize) {
    let Some(spot) = db.target(spot_id) else { return (0, 0, 0, 0) };
    let seqs = db.named_sequences(name);
    let mine: std::collections::HashSet<(u64, &str)> = db.spot_plan.iter().filter(|p| p.spot_id == spot_id).map(|p| (p.seq_id, p.date.as_str())).collect();
    // Un groupe par jour : passages déjà là, horaires libres.
    let mut groups: Vec<(usize, Vec<(u64, String)>)> = vec![];
    for d in dates {
        let key = day_key(*d);
        let (mut have, mut free) = (0, vec![]);
        for q in &seqs {
            match slot(&spot, q, *d, &key, mine.contains(&(q.id, key.as_str())), now) {
                Slot::Placed { open: true, .. } => have += 1,
                Slot::Free => free.push((q.id, key.clone())),
                _ => {}
            }
        }
        // Un jour entièrement fermé ou passé ne compte pas comme un manque.
        if have > 0 || !free.is_empty() {
            groups.push((have, free));
        }
    }
    if total {
        let have = groups.iter().map(|g| g.0).sum();
        groups = vec![(have, groups.into_iter().flat_map(|g| g.1).collect())];
    }
    let (mut add, mut missing) = (vec![], 0);
    let clash = if apart { rivals(db, spot_id, dates) } else { Rivals::default() };
    // Heure où passe ce qui est placé dans une séquence : les jours d'alternance, c'est celle d'une autre.
    let hours: HashMap<u64, u32> = seqs.iter().map(|q| (q.id, q.time / 3600)).collect();
    let mut moved: HashMap<(u64, String), u32> = HashMap::new();
    for d in dates {
        let (key, wd) = (day_key(*d), weekday(*d));
        for q in seqs.iter().filter(|q| q.group_rotation && seq_open(q, &key, wd)) {
            moved.insert((db.sequence_source(q, *d).id, key.clone()), q.time / 3600);
        }
    }
    let own = own_ads(db, spot_id, dates);
    let (mut together, mut doubled) = (0, 0);
    for (have, free) in groups {
        let want = count.saturating_sub(have);
        let mut n = want.min(free.len());
        missing += want - n;
        // Des horaires les moins gênants aux plus gênants ; sans l'option, un seul groupe.
        let mut levels: BTreeMap<(usize, usize), Vec<(u64, String)>> = BTreeMap::new();
        for f in free {
            let mine = own.seqs.get(&(f.1.clone(), f.0)).copied().unwrap_or(0);
            levels.entry((mine, clash.weight(f.0, &f.1, moved.get(&f).copied().unwrap_or(hours[&f.0])))).or_default().push(f);
        }
        for ((mine, weight), free) in levels {
            let take = n.min(free.len());
            for k in 0..take {
                let (lo, hi) = (k * free.len() / take, (k + 1) * free.len() / take);
                let (seq_id, date) = free[lo + rng.range(hi - lo)].clone();
                add.push(Placement { date, seq_id, spot_id });
            }
            together += if weight > 0 { take } else { 0 };
            doubled += if mine > 0 { take } else { 0 };
            n -= take;
        }
    }
    let added = add.len();
    db.spot_plan.extend(add);
    (added, missing, together, doubled)
}

/// Publicités à éviter : par date et heure de passage, et par date et séquence où elles sont placées.
#[derive(Default)]
struct Rivals {
    hours: HashMap<(String, u32), usize>,
    seqs: HashMap<(String, u64), usize>,
}

impl Rivals {
    /// 0 = aucune dans cette heure. Dans la même séquence, elle compte double.
    fn weight(&self, seq: u64, date: &str, hour: u32) -> usize {
        self.hours.get(&(date.to_string(), hour)).unwrap_or(&0) + self.seqs.get(&(date.to_string(), seq)).unwrap_or(&0)
    }
}

fn rivals(db: &Database, spot_id: u64, dates: &[NaiveDate]) -> Rivals {
    let out = Rivals::default();
    let Some(me) = db.ad_client(spot_id) else { return out };
    let kind = db.client_kind(me);
    if kind.is_empty() {
        return out;
    }
    let same: HashSet<u64> = db.clients.iter().filter(|c| c.id != me && same_name(&c.kind, &kind)).map(|c| c.id).collect();
    let files = db.spots.iter().filter(|s| same.contains(&s.client_id)).map(|s| s.id);
    let ads: HashSet<u64> = files.chain(same.iter().map(|c| random_id(*c))).collect();
    if same.is_empty() {
        return out;
    }
    count_ads(db, &ads, dates)
}

/// Autres fichiers du même client.
fn own_ads(db: &Database, spot_id: u64, dates: &[NaiveDate]) -> Rivals {
    let Some(me) = db.ad_client(spot_id) else { return Rivals::default() };
    let files = db.spots.iter().filter(|s| s.client_id == me).map(|s| s.id);
    let ads: HashSet<u64> = files.chain([random_id(me)]).filter(|id| *id != spot_id).collect();
    count_ads(db, &ads, dates)
}

/// Compte ces publicités dans les séquences ouvertes, permanentes et programmées.
fn count_ads(db: &Database, ads: &HashSet<u64>, dates: &[NaiveDate]) -> Rivals {
    let mut out = Rivals::default();
    let mut placed: HashMap<(u64, &str), Vec<u64>> = HashMap::new();
    for p in db.spot_plan.iter().filter(|p| ads.contains(&p.spot_id)) {
        placed.entry((p.seq_id, &p.date)).or_default().push(p.spot_id);
    }
    for d in dates {
        let (key, wd) = (day_key(*d), weekday(*d));
        for q in db.sequences.iter().filter(|q| seq_open(q, &key, wd)) {
            let h = q.time / 3600;
            let src = db.sequence_source(q, *d);
            let p = placed.get(&(src.id, key.as_str())).map(Vec::as_slice).unwrap_or(&[]);
            let n = db.sequence_spots(src, p, &key, wd, h as usize).iter().filter(|id| ads.contains(id)).count();
            if n > 0 {
                *out.hours.entry((key.clone(), h)).or_default() += n;
                *out.seqs.entry((key.clone(), src.id)).or_default() += n;
            }
        }
    }
    out
}

fn period(from: &str, to: &str) -> Vec<NaiveDate> {
    let day = |s: &str| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok();
    let Some((a, b)) = day(from).zip(day(to)) else { return vec![] };
    a.iter_days().take_while(|d| *d <= b).take(MAX_DAYS as usize).collect()
}

fn now() -> Now {
    let n = crate::ntp::now();
    (n.date_naive(), n.num_seconds_from_midnight())
}

fn hour_label(t: u32) -> String {
    let s = fmt_hms(t as i64);
    if t % 60 == 0 { s[..5].to_string() } else { s }
}

// ---------------------------------------------------------------- tableau

/// Cases à cocher (vrai) ou à vider (faux) : séquence et date.
struct GridEdit {
    cells: Vec<(u64, String)>,
    on: bool,
    /// Clic sur un horaire ou une date entière.
    many: bool,
    /// Case cliquée, départ du prochain bloc.
    last: Option<(u64, String)>,
}

type Anchor = Option<(u64, u64, String, bool)>;

/// Fond d'une case où passe déjà un autre fichier du client.
fn taken_fill(free: bool, hover: bool) -> Color32 {
    K_AUDIO().gamma_multiply(if !free { 0.10 } else if hover { 0.34 } else { 0.22 })
}

fn plan_grid(ui: &mut Ui, db: &Database, spot: &Target, seqs: &[&Sequence], dates: &[NaiveDate], now: Now, height: f32, anchor: &Anchor, (put, take): (Key, Key)) -> Option<GridEdit> {
    const LEFT: f32 = 82.0;
    const HEAD: f32 = 52.0;
    const RH: f32 = 25.0;
    let area = ui.available_rect_before_wrap();
    let area = area.with_max_y(area.top() + height);
    let body = Rect::from_min_max(area.min + vec2(LEFT, HEAD), area.max);
    let cw = ((body.width() - 14.0) / dates.len() as f32).clamp(50.0, 96.0);
    let keys: Vec<String> = dates.iter().map(|d| day_key(*d)).collect();
    let col: HashMap<&str, usize> = keys.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect();
    let mut placed: HashMap<(u64, usize), Vec<u64>> = HashMap::new();
    for p in &db.spot_plan {
        if let Some(c) = col.get(p.date.as_str()) {
            placed.entry((p.seq_id, *c)).or_default().push(p.spot_id);
        }
    }
    let at = |r: usize, c: usize| {
        let mine = placed.get(&(seqs[r].id, c)).is_some_and(|v| v.contains(&spot.id));
        slot(spot, seqs[r], dates[c], &keys[c], mine, now)
    };
    let ads_at = |r: usize, c: usize| -> Vec<u64> {
        let (q, wd) = (seqs[r], weekday(dates[c]));
        if !seq_open(q, &keys[c], wd) {
            return vec![];
        }
        let p = placed.get(&(q.id, c)).map(Vec::as_slice).unwrap_or(&[]);
        db.sequence_spots(q, p, &keys[c], wd, (q.time / 3600) as usize)
    };
    let load = |ids: &[u64], c: usize| -> f64 { ids.iter().map(|id| db.ad_seconds(*id, &keys[c])).sum() };
    // Autres publicités du même client déjà à cet horaire.
    let client = db.ad_client(spot.id);
    let others = |ids: &[u64]| -> Vec<u64> { ids.iter().copied().filter(|id| *id != spot.id && db.ad_client(*id) == client).collect() };
    let mut edit = None;
    let total = vec2(cw * dates.len() as f32, RH * seqs.len() as f32);
    let mut hot = None;
    let out = ui
        .allocate_new_ui(egui::UiBuilder::new().id_salt("plan_body").max_rect(body), |ui| {
            egui::ScrollArea::both().id_salt("plan_grid").auto_shrink([false, false]).show_viewport(ui, |ui, vp| {
                // Un peu de marge pour que les barres de défilement ne cachent pas la dernière case.
                let (r, resp) = ui.allocate_exact_size(total + vec2(12.0, 12.0), Sense::click());
                let cell_at = |p: egui::Pos2| {
                    let v = p - r.min;
                    let (c, w) = ((v.x / cw).floor(), (v.y / RH).floor());
                    (c >= 0.0 && w >= 0.0 && (c as usize) < dates.len() && (w as usize) < seqs.len()).then_some((w as usize, c as usize))
                };
                hot = resp.hover_pos().and_then(cell_at);
                if resp.clicked() {
                    if let Some((w, c)) = resp.interact_pointer_pos().and_then(cell_at) {
                        let last = Some((seqs[w].id, keys[c].clone()));
                        // Maj : même action que le dernier clic, sur tout le bloc entre les deux cases.
                        let from = anchor.as_ref().filter(|a| a.0 == spot.id && ui.input(|i| i.modifiers.shift));
                        let from = from.and_then(|a| Some((seqs.iter().position(|q| q.id == a.1)?, *col.get(a.2.as_str())?, a.3)));
                        if let Some((w0, c0, on)) = from {
                            let mut cells = vec![];
                            for y in w.min(w0)..=w.max(w0) {
                                for x in c.min(c0)..=c.max(c0) {
                                    let s = at(y, x);
                                    if if on { s == Slot::Free } else { matches!(s, Slot::Placed { past: false, .. }) } {
                                        cells.push((seqs[y].id, keys[x].clone()));
                                    }
                                }
                            }
                            edit = Some(GridEdit { cells, on, many: true, last });
                            return;
                        }
                        let on = match at(w, c) {
                            Slot::Free => Some(true),
                            Slot::Placed { past: false, .. } => Some(false),
                            _ => None,
                        };
                        edit = on.map(|on| GridEdit { cells: vec![(seqs[w].id, keys[c].clone())], on, many: false, last });
                    }
                }
                let p = ui.painter();
                let cols = (vp.left() / cw).max(0.0) as usize..((vp.right() / cw).ceil().max(0.0) as usize).min(dates.len());
                for w in (vp.top() / RH).max(0.0) as usize..((vp.bottom() / RH).ceil().max(0.0) as usize).min(seqs.len()) {
                    for c in cols.clone() {
                        let cr = Rect::from_min_size(r.min + vec2(c as f32 * cw, w as f32 * RH), vec2(cw, RH)).shrink(1.5);
                        let s = at(w, c);
                        let hover = hot == Some((w, c)) && if matches!(s, Slot::Placed { .. }) { take.0 } else { put.0 };
                        let (fill, fg) = match s {
                            Slot::Closed => (BG(), FAINT()),
                            Slot::Past => (PANEL().gamma_multiply(0.6), FAINT()),
                            Slot::Fixed => (SEL_ROW(), ACCENT_TEXT()),
                            Slot::Free => (if hover { RAISED_HOVER() } else { CARD() }, MUTED()),
                            Slot::Placed { open: false, .. } => (WARN(), INK()),
                            Slot::Placed { past: true, .. } => (ACCENT().gamma_multiply(0.45), SOFT()),
                            Slot::Placed { .. } => (if hover { ACCENT_HOVER() } else { ACCENT() }, ON_ACCENT()),
                        };
                        let ids = ads_at(w, c);
                        let taken = !others(&ids).is_empty();
                        let mark = matches!(s, Slot::Fixed | Slot::Placed { .. });
                        let (fill, fg) = if taken && !mark { (taken_fill(s == Slot::Free, hover), K_AUDIO()) } else { (fill, fg) };
                        p.rect_filled(cr, 4.0, fill);
                        if taken {
                            p.rect_filled(cr.with_max_x(cr.left() + 3.0), 1.5, K_AUDIO());
                            if !mark {
                                p.text(pos2(cr.left() + 11.0, cr.center().y), Align2::CENTER_CENTER, G_NOTES, icons(12.0), fg);
                            }
                        }
                        let secs = load(&ids, c);
                        if mark {
                            p.text(pos2(cr.left() + if taken { 11.0 } else { 9.0 }, cr.center().y), Align2::CENTER_CENTER, G_CHECK, bold(11.0), fg);
                        }
                        if secs > 0.0 {
                            p.text(pos2(cr.right() - 4.0, cr.center().y), Align2::RIGHT_CENTER, dur(secs), mono(10.0), fg);
                        }
                    }
                }
                if let Some((w, c)) = hot {
                    let what = match at(w, c) {
                        Slot::Free if !put.0 => lock::why(),
                        Slot::Placed { past: false, .. } if !take.0 => lock::why(),
                        Slot::Closed => t!("Séquence ou fichier non valable à cette date"),
                        Slot::Past => t!("Horaire déjà passé"),
                        Slot::Fixed => t!("Déjà diffusé à chaque passage de cette séquence (onglet Séquences)"),
                        Slot::Free => t!("Cliquer pour programmer ; Maj + clic pour tout le bloc depuis la dernière case"),
                        Slot::Placed { past: true, .. } => t!("Programmé, horaire passé"),
                        Slot::Placed { open: false, .. } => t!("Programmé, mais le fichier ou la séquence n'est plus valable : ne sera pas diffusé. Cliquer pour retirer"),
                        Slot::Placed { .. } => t!("Programmé : cliquer pour retirer"),
                    };
                    let ids = ads_at(w, c);
                    let secs = load(&ids, c);
                    let same: Vec<String> = others(&ids).into_iter().map(|id| db.ad_title(id)).collect();
                    resp.on_hover_ui_at_pointer(|ui| {
                        ui.label(RichText::new(format!("{} {}  ·  {}  ·  {}", tr(DAYS_SHORT[weekday(dates[c])]), fmt_date(&keys[c]), hour_label(seqs[w].time), seqs[w].title)).font(bold(12.0)).color(TEXT()));
                        note(ui, what);
                        if !same.is_empty() {
                            ui.label(RichText::new(tf!("Autre fichier de ce client à cet horaire : {}", same.join(", "))).font(reg(11.5)).color(K_AUDIO()));
                        }
                        note(ui, &tf!("Durée de l'écran : {}", fmt_ms(secs)));
                    });
                }
            })
        })
        .inner;
    let off = out.state.offset;
    // Clic sur un en-tête : tout cocher, ou tout vider si tout l'est déjà.
    let many = |cells: Vec<(usize, usize)>| {
        let pick = |on: bool| -> Vec<(u64, String)> {
            let want = |s: Slot| if on { s == Slot::Free } else { matches!(s, Slot::Placed { past: false, .. }) };
            cells.iter().filter(|(w, c)| want(at(*w, *c))).map(|(w, c)| (seqs[*w].id, keys[*c].clone())).collect()
        };
        let free = pick(true);
        let on = !free.is_empty();
        let cells = if on { free } else { pick(false) };
        (!cells.is_empty()).then_some(GridEdit { cells, on, many: true, last: None })
    };
    let mine = |w: usize, c: usize| matches!(at(w, c), Slot::Placed { .. });
    let top = Rect::from_min_max(pos2(body.left(), area.top()), pos2(body.right(), body.top()));
    let p = ui.painter().with_clip_rect(top.intersect(ui.clip_rect()));
    for c in 0..dates.len() {
        let r = Rect::from_min_size(pos2(top.left() + c as f32 * cw - off.x, top.top()), vec2(cw, HEAD)).shrink2(vec2(1.5, 2.0));
        let seen = r.intersect(top);
        if seen.width() <= 0.0 {
            continue;
        }
        let resp = ui.interact(seen, ui.id().with(("plan_col", c)), Sense::click()).on_hover_text(t!("Cocher ou vider toute la journée"));
        let fg = if dates[c] == now.0 { ACCENT_TEXT() } else if weekday(dates[c]) > 4 { MUTED() } else { TEXT() };
        p.rect_filled(r, 4.0, if resp.hovered() { RAISED() } else if hot.is_some_and(|h| h.1 == c) { CARD() } else { Color32::TRANSPARENT });
        p.text(pos2(r.center().x, r.top() + 9.0), Align2::CENTER_CENTER, tr(DAYS_SHORT[weekday(dates[c])]), bold(11.0), fg);
        p.text(pos2(r.center().x, r.top() + 24.0), Align2::CENTER_CENTER, dates[c].format("%d/%m").to_string(), mono(11.0), fg);
        let n = (0..seqs.len()).filter(|w| mine(*w, c)).count();
        if n > 0 {
            p.text(pos2(r.center().x, r.top() + 39.0), Align2::CENTER_CENTER, format!("× {n}"), mono(10.5), ACCENT_TEXT());
        }
        if resp.clicked() {
            edit = many((0..seqs.len()).map(|w| (w, c)).collect());
        }
    }
    let side = Rect::from_min_max(pos2(area.left(), body.top()), pos2(body.left(), body.bottom()));
    let p = ui.painter().with_clip_rect(side.intersect(ui.clip_rect()));
    for (w, q) in seqs.iter().enumerate() {
        let r = Rect::from_min_size(pos2(side.left(), side.top() + w as f32 * RH - off.y), vec2(LEFT, RH)).shrink2(vec2(2.0, 1.5));
        let seen = r.intersect(side);
        if seen.height() <= 0.0 {
            continue;
        }
        let resp = ui.interact(seen, ui.id().with(("plan_row", q.id)), Sense::click()).on_hover_text(tf!("{} : cocher ou vider cet horaire sur toute la période", q.title));
        p.rect_filled(r, 4.0, if resp.hovered() { RAISED() } else if hot.is_some_and(|h| h.0 == w) { CARD() } else { Color32::TRANSPARENT });
        p.text(pos2(r.left() + 6.0, r.center().y), Align2::LEFT_CENTER, hour_label(q.time), mono(11.5), if q.enabled { TEXT() } else { FAINT() });
        if resp.clicked() {
            edit = many((0..dates.len()).map(|c| (w, c)).collect());
        }
    }
    edit
}

// ---------------------------------------------------------------- vues

impl App {
    pub(crate) fn spot_clients(&mut self, ui: &mut Ui) {
        let sel = self.w.spot.sel_client.filter(|id| self.db.clients.iter().any(|c| c.id == *id));
        let area = ui.available_rect_before_wrap();
        let list_w = (area.width() * 0.22).clamp(190.0, 280.0);
        let mut clicked = None;
        let mut act = None;
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("cl_list").max_rect(area.with_max_x(area.left() + list_w)), |ui| {
            if btn(ui, Look::Primary, &tf!("{G_USERS}  Nouveau client"), vec2(list_w, 34.0), self.can(|l| l.ads).add).clicked() {
                let id = self.db.new_id();
                self.note_made(id);
                self.db.clients.push(Client { id, name: t!("Nouveau client").into(), ..Default::default() });
                self.w.spot.plan.page = 2;
                clicked = Some(id);
            }
            ui.add_space(4.0);
            let has_q = !self.w.spot.client_search.trim().is_empty();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let fw = if has_q { list_w - 28.0 } else { list_w };
                field(ui, &mut self.w.spot.client_search, fw, t!("Rechercher..."), false);
                if has_q && btn(ui, Look::Ghost, G_X, vec2(24.0, 24.0), true).clicked() {
                    self.w.spot.client_search.clear();
                }
            });
            ui.add_space(2.0);
            let query = crate::width::fold(self.w.spot.client_search.trim());
            egui::ScrollArea::vertical().id_salt("clients").auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let today = day_key(now().0);
                let mut shown = 0usize;
                // Compté une fois pour tous les clients : le programme garde des mois de placements.
                let mut coming: std::collections::HashMap<u64, usize> = Default::default();
                self.db.spot_plan.iter().filter(|p| p.date >= today).for_each(|p| *coming.entry(p.spot_id).or_default() += 1);
                let mut owned: std::collections::HashMap<u64, Vec<u64>> = Default::default();
                self.db.spots.iter().for_each(|s| owned.entry(s.client_id).or_default().push(s.id));
                for c in self
                    .db
                    .clients
                    .iter()
                    .filter(|c| query.is_empty() || crate::width::fold(&c.name).contains(&query) || crate::width::fold(&c.kind).contains(&query))
                {
                    shown += 1;
                    let files = owned.get(&c.id).map_or(&[][..], Vec::as_slice);
                    let next: usize = files.iter().chain([&random_id(c.id)]).filter_map(|id| coming.get(id)).sum();
                    let kind = if c.kind.trim().is_empty() { String::new() } else { format!("{}  ·  ", c.kind.trim()) };
                    let sub = tf!("{kind}{} fichier(s)  ·  {} programmé(s)", files.len(), next);
                    let resp = list_row(ui, ui.id().with(("cl", c.id)), sel == Some(c.id), Some((G_USERS, K_AUDIO())), ("", &c.name), &sub, "");
                    if resp.clicked() || resp.secondary_clicked() {
                        clicked = Some(c.id);
                    }
                    if let Some(a) = row_menu(&resp, &HashSet::new(), c.id, self.can_on(c.id, |l| l.ads)) {
                        act = Some((c.id, a));
                    }
                }
                if shown == 0 {
                    let msg = if self.db.clients.is_empty() {
                        t!("Aucun client pour l'instant.")
                    } else {
                        t!("Aucun résultat.")
                    };
                    note(ui, msg);
                }
            });
        });
        let panel = area.with_min_x(area.left() + list_w + 12.0);
        ui.painter().rect_filled(panel, 10.0, PANEL());
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("cl_detail").max_rect(panel.shrink(14.0)), |ui| {
            let Some(c) = sel.and_then(|id| self.db.clients.iter_mut().find(|c| c.id == id)) else {
                note(ui, t!("Choisissez un client dans la liste, ou créez-en un."));
                return;
            };
            ui.horizontal(|ui| {
                heading(ui, &c.name);
                right(ui, |ui| {
                    segmented(ui, &[(0usize, t!("Fichiers")), (1, t!("Programmation")), (2, t!("Fiche client"))], &mut self.w.spot.plan.page, 400.0, 3);
                });
            });
            ui.add_space(4.0);
            let id = c.id;
            match self.w.spot.plan.page {
                0 => self.client_files(ui, id),
                1 => self.client_plan(ui, id),
                _ => self.client_card(ui, id),
            }
        });
        if let Some(id) = clicked {
            self.w.spot.sel_client = Some(id);
        }
        match act {
            Some((id, RowAct::Duplicate | RowAct::DuplicatePlanned)) => {
                let new = self.db.duplicate_client(id);
                if let Some(c) = new {
                    let made: Vec<u64> = self.db.spots.iter().filter(|s| s.client_id == c).map(|s| s.id).chain([c]).collect();
                    made.into_iter().for_each(|id| self.note_made(id));
                }
                self.w.spot.sel_client = new;
                self.w.spot.plan.page = 2;
                self.status = t!("Client dupliqué avec ses fichiers, sans leur programmation").into();
            }
            Some((id, RowAct::Delete)) => self.w.spot.plan.confirm = Some(id),
            None => {}
        }
        self.delete_client_window(ui.ctx());
    }

    fn delete_client_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.w.spot.plan.confirm else { return };
        let files: Vec<u64> = self.db.spots.iter().filter(|s| s.client_id == id).map(|s| s.id).collect();
        let today = day_key(now().0);
        let next = self.db.spot_plan.iter().filter(|p| p.date >= today && (files.contains(&p.spot_id) || p.spot_id == random_id(id))).count();
        let name = self.db.client_name(id);
        let may = self.can_on(id, |l| l.ads).delete;
        let mut open = true;
        let mut answer = None;
        crate::dialog::dialog(t!("Supprimer un client"), vec2(460.0, 180.0)).id(egui::Id::new("del_client")).open(&mut open).show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(G_WARNING).font(icons(22.0)).color(WARN()));
                ui.add(egui::Label::new(RichText::new(tf!("Supprimer totalement « {name} » ?")).font(bold(14.5)).color(TEXT())).wrap());
            });
            let body = tf!("Sa fiche, ses {} publicité(s) et leurs {next} passage(s) à venir seront effacés. Les fichiers audio restent sur le disque.", files.len());
            ui.label(RichText::new(body).font(reg(13.0)).color(SOFT()));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                right(ui, |ui| {
                    if btn(ui, Look::Danger, t!("Supprimer"), vec2(120.0, 34.0), may).clicked() {
                        answer = Some(true);
                    }
                    if btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 34.0), true).clicked() {
                        answer = Some(false);
                    }
                });
            });
        });
        if answer == Some(true) && self.lock_says(may) {
            self.db.remove_client(id);
            self.w.spot.sel_client = None;
            self.w.spot.filter_client = None;
            self.status = tf!("Client « {name} » supprimé");
        }
        if answer.is_some() || !open {
            self.w.spot.plan.confirm = None;
        }
    }

    /// Fiche du client : coordonnées, type et suppression.
    fn client_card(&mut self, ui: &mut Ui, id: u64) {
        egui::ScrollArea::vertical().id_salt("cl_card").auto_shrink([false, false]).show(ui, |ui| {
            let kinds = client_kinds(&self.db, id);
            let can = self.can_on(id, |l| l.ads);
            let Some(c) = self.db.clients.iter_mut().find(|c| c.id == id) else { return };
            let w = ui.available_width().min(460.0);
            lock::sheet(ui, can.edit, |ui| {
            form(ui, t!("Nom"), |ui| field(ui, &mut c.name, w, "", false));
            form(ui, t!("Type de client (corps de métier : garage, boulangerie...)"), |ui| editable_combo(ui, "cl_kind", &mut c.kind, &kinds, w - 6.0));
            for (l, v) in [(t!("Adresse"), &mut c.address), (t!("Téléphone"), &mut c.phone), (t!("Email"), &mut c.email), (t!("Siret"), &mut c.siret), (t!("Notes"), &mut c.notes)] {
                form(ui, l, |ui| field(ui, v, w, "", false));
            }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if action(ui, Look::Ghost, G_TRASH, t!("Supprimer ce client"), can.delete) {
                    self.w.spot.plan.confirm = Some(id);
                }
            });
        });
    }

    /// Fichier choisi, s'il appartient à ce client ; à défaut le premier du client.
    fn client_spot(&mut self, client_id: u64) -> Option<u64> {
        let mut mine = self.db.spots.iter().filter(|s| s.client_id == client_id).map(|s| s.id);
        let first = mine.clone().next();
        let sel = self.w.spot.sel_spot.filter(|id| mine.any(|m| m == *id)).or(first);
        self.w.spot.sel_spot = sel;
        sel
    }

    /// Fichiers d'un client et dates du fichier choisi.
    fn client_files(&mut self, ui: &mut Ui, client_id: u64) {
        let today = day_key(now().0);
        let sel = self.client_spot(client_id);
        let order: Vec<u64> = self.db.spots.iter().filter(|s| s.client_id == client_id).map(|s| s.id).collect();
        keep_selection(ui, &mut self.w.spot.sel_spot, &mut self.w.spot.multi.spots, &order);
        let count = self.w.spot.multi.spots.len();
        let can = self.can_on_all(self.w.spot.multi.spots.iter().copied(), |l| l.ads);
        ui.horizontal(|ui| {
            let go = action(ui, Look::Primary, G_PLUS, t!("Ajouter des fichiers"), can.add);
            if let Some(files) = crate::pick::audio(("client_files", client_id)).files(go) {
                for f in files {
                    let path = f.to_string_lossy().to_string();
                    let id = self.db.new_id();
                    self.note_made(id);
                    self.db.spots.push(Spot {
                        id,
                        client_id,
                        title: f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
                        duration: crate::audio::quick_duration(&path).unwrap_or(30.0),
                        path,
                        start_date: today.clone(),
                        ..Default::default()
                    });
                    self.w.spot.sel_spot = Some(id);
                    self.w.spot.plan.random = None;
                }
            }
            let m = &mut self.w.spot.multi;
            if delete_button(ui, &mut m.ask, &m.spots, t!("Retirer"), t!("fichiers"), true, can.delete) {
                self.db.remove_spots(&m.spots.iter().copied().collect::<Vec<_>>());
            }
            if btn(ui, Look::Ghost, &tf!("{G_PROPS}  Autres réglages"), vec2(0.0, 34.0), sel.is_some()).on_hover_text(t!("Jours, heures autorisées, maximum quotidien, position dans la séquence")).clicked() {
                self.w.spot.filter_client = Some(client_id);
                self.w.spot.tab = 1;
            }
        });
        let files: Vec<&Spot> = self.db.spots.iter().filter(|s| s.client_id == client_id).collect();
        if files.is_empty() {
            ui.add_space(8.0);
            note(ui, t!("Aucun fichier. Ajoutez les spots de ce client pour choisir leurs dates et leurs horaires."));
            return;
        }
        let widths = col_widths(&[-1.6, -1.4, 58.0, 76.0, 76.0, 80.0, 90.0, 70.0], ui.available_width() - 14.0);
        header_row(ui, &[t!("Titre"), t!("Fichier"), t!("^Durée"), t!("^Du"), t!("^Au"), t!("^État"), t!("^Programmés"), t!("^Diffusés")], &widths, None);
        let mut clicked = None;
        // La liste prend la hauteur qu'il lui faut, en gardant la place des réglages du fichier.
        let rows_h = (files.len() as f32 * ROW_H).min(ui.available_height() - if count > 1 { 230.0 } else { 110.0 }).max(ROW_H);
        let mut coming: std::collections::HashMap<u64, usize> = Default::default();
        self.db.spot_plan.iter().filter(|p| p.date >= today).for_each(|p| *coming.entry(p.spot_id).or_default() += 1);
        egui::ScrollArea::vertical().id_salt("cl_files").auto_shrink([false, false]).max_height(rows_h).min_scrolled_height(ROW_H).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for s in &files {
                let (state, fg) = if !s.end_date.is_empty() && s.end_date < today {
                    (t!("Terminé"), FAINT())
                } else if s.start_date > today {
                    (t!("À venir"), CAUTION())
                } else {
                    (t!("En cours"), OK())
                };
                let next = coming.get(&s.id).copied().unwrap_or(0);
                let date = |d: &str| if d.is_empty() { "—".to_string() } else { fmt_date(d) };
                let cells = [
                    Cell::new(s.title.clone()).bold(),
                    Cell::new(if s.path.is_empty() { "—".into() } else { short_name(&s.path) }).fg(MUTED()),
                    Cell::num(dur(s.length())).center(),
                    Cell::num(date(&s.start_date)).center(),
                    Cell::num(date(&s.end_date)).center(),
                    Cell::new(state).fg(fg).center(),
                    Cell::num(next.to_string()).fg(ACCENT_TEXT()).center(),
                    Cell::num(s.plays_total.to_string()).center(),
                ];
                if grid_row(ui, &cells, &widths, self.w.spot.multi.spots.contains(&s.id), ui.id().with(("clf", s.id))).clicked() {
                    clicked = Some(s.id);
                }
            }
        });
        if let Some(id) = clicked {
            pick(ui, &mut self.w.spot.sel_spot, &mut self.w.spot.multi.spots, &order, id);
            self.w.spot.plan.random = None;
        }
        ui.add_space(8.0);
        if count > 1 {
            egui::ScrollArea::vertical().id_salt("cl_bulk").auto_shrink([false, false]).show(ui, |ui| {
                let w = ui.available_width().min(460.0);
                if let Some(m) = lock::sheet(ui, can.edit, |ui| spot_bulk(ui, w, &mut self.db, &mut self.w.spot.multi)) {
                    self.status = m;
                }
            });
            return;
        }
        let Some(sp) = sel.and_then(|id| self.db.spots.iter_mut().find(|s| s.id == id)) else { return };
        ui.push_id(sp.id, |ui| lock::sheet(ui, can.edit, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let w = (ui.available_width() - 2.0 * 152.0 - 190.0).clamp(150.0, 380.0);
                form(ui, t!("Titre du fichier"), |ui| field(ui, &mut sp.title, w, "", false));
                form(ui, t!("Diffusé à partir du"), |ui| date_edit(ui, "f_from", &mut sp.start_date, 146.0, t!("Sans limite")));
                form(ui, t!("Jusqu'au (inclus)"), |ui| date_edit(ui, "f_to", &mut sp.end_date, 146.0, t!("Sans limite")));
                form(ui, t!("Son"), |ui| {
                    if let Some(f) = crate::pick::audio(("client_file", sp.id)).file(push(ui, &tf!("{G_FOLDER}  Remplacer..."))) {
                        sp.replace_file(f.to_string_lossy().to_string());
                    }
                });
            });
        }));
        ui.add_space(4.0);
        if action(ui, Look::Primary, G_CALENDAR, t!("Programmer les passages de ce fichier"), true) {
            self.w.spot.plan.random = None;
            self.w.spot.plan.page = 1;
        }
    }

    /// Programmation d'un fichier : au hasard dans les séquences d'un nom, ou case par case.
    fn client_plan(&mut self, ui: &mut Ui, client_id: u64) {
        if self.client_spot(client_id).is_none() {
            note(ui, t!("Ajoutez d'abord les fichiers de ce client dans la page Fichiers."));
            return;
        }
        // Sur un petit écran, la page défile pour laisser une hauteur utile au tableau.
        let height = ui.available_height();
        egui::ScrollArea::vertical().id_salt("cl_plan").auto_shrink([false, false]).show(ui, |ui| self.file_plan(ui, client_id, height));
    }

    fn file_plan(&mut self, ui: &mut Ui, client_id: u64, height: f32) {
        let top = ui.cursor().top();
        let now = now();
        let names = self.db.sequence_names();
        let files: Vec<(u64, String)> = self.db.spots.iter().filter(|s| s.client_id == client_id).map(|s| (s.id, s.title.clone())).collect();
        let chosen = if self.w.spot.plan.random == Some(client_id) { Some(random_id(client_id)) } else { self.w.spot.sel_spot };
        let Some(target) = chosen.and_then(|id| self.db.target(id)) else { return };
        let id = target.id;
        // Un passage se pose avec « ajouter » ou « éditer », et se retire avec « supprimer » ou « éditer ».
        let can = self.can_on(id, |l| l.ads);
        let (put, take) = (can.add.or(can.edit), can.delete.or(can.edit));
        let title = self.db.ad_title(id);
        let (start_date, end_date) = target.dates();
        let coming = self.db.spot_plan.iter().filter(|p| p.spot_id == id && p.date >= day_key(now.0)).count();
        // La période du tableau suit les dates du fichier ; sans date de fin, deux semaines.
        let plan = &mut self.w.spot.plan;
        let key = (id, start_date.clone(), end_date.clone());
        if plan.key != key {
            let day = |s: &str| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok();
            let (start, end) = (day(&start_date), day(&end_date));
            let mut from = start.map_or(now.0, |s| s.max(now.0));
            if let (Some(s), Some(e)) = (start, end) {
                if e < from {
                    from = s;
                }
            }
            plan.from = day_key(from);
            plan.to = day_key(end.filter(|e| *e >= from).unwrap_or(from + Duration::days(13)));
            plan.key = key;
        }
        if plan.count == 0 {
            plan.count = 4;
        }
        if !names.iter().any(|n| same_name(&n.0, &plan.name)) {
            plan.name.clear();
        }
        let mut other = id;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let cw = ((ui.available_width() - 2.0 * 158.0 - 40.0) / 2.0).clamp(130.0, 260.0);
            form(ui, t!("Fichier"), |ui| {
                egui::ComboBox::from_id_salt("plan_file").selected_text(title.as_str()).width(cw).truncate().show_ui(ui, |ui| {
                    ui.selectable_value(&mut other, random_id(client_id), format!("{G_DICE}  {}", tr(RANDOM_LABEL))).on_hover_text(t!("Un fichier du client est tiré au sort à chaque passage à l'antenne"));
                    for (i, t) in &files {
                        ui.selectable_value(&mut other, *i, t);
                    }
                });
            });
            form(ui, t!("Nom de la séquence"), |ui| {
                let shown = |n: &str, c: usize| format!("{n}  ({c})");
                let all: usize = names.iter().map(|n| n.1).sum();
                let cur = names.iter().find(|n| !plan.name.is_empty() && same_name(&n.0, &plan.name)).map(|n| shown(&n.0, n.1)).unwrap_or_else(|| shown(t!("Toutes les séquences"), all));
                egui::ComboBox::from_id_salt("plan_name").selected_text(cur).width(cw).truncate().show_ui(ui, |ui| {
                    ui.selectable_value(&mut plan.name, String::new(), shown(t!("Toutes les séquences"), all));
                    for (n, c) in names.iter().filter(|n| !n.0.is_empty()) {
                        ui.selectable_value(&mut plan.name, n.clone(), shown(n, *c));
                    }
                });
            });
            form(ui, t!("Afficher du"), |ui| date_edit(ui, "p_from", &mut plan.from, 146.0, t!("AAAA-MM-JJ")));
            form(ui, t!("au"), |ui| date_edit(ui, "p_to", &mut plan.to, 146.0, t!("AAAA-MM-JJ")));
        });
        if other != id {
            self.w.spot.plan.random = random_client(other);
            if self.w.spot.plan.random.is_none() {
                self.w.spot.sel_spot = Some(other);
            }
            return;
        }
        let dates = period(&plan.from, &plan.to);
        let (mut fill, mut clear, mut undo) = (false, false, false);
        ui.horizontal_wrapped(|ui| {
            lock::gate(ui, put, |ui| {
                ui.label(t!("Placer au hasard"));
                ui.add_sized(vec2(56.0, 28.0), egui::DragValue::new(&mut plan.count).range(1..=999));
                ui.label(t!("passage(s)"));
                segmented(ui, &[(false, t!("par jour")), (true, t!("au total"))], &mut plan.total, 170.0, 2);
            });
            fill = btn(ui, Look::Primary, &tf!("{G_DICE}  Répartir"), vec2(0.0, 30.0), put.when(!dates.is_empty()))
                .on_hover_text(t!("Complète jusqu'à ce nombre, dans les séquences et la période affichées, en gardant les passages déjà choisis et en prenant d'abord les cases sans autre fichier de ce client"))
                .clicked();
            clear = btn(ui, Look::Ghost, &tf!("{G_BROOM}  Tout vider"), vec2(0.0, 30.0), take.when(!dates.is_empty()))
                .on_hover_text(t!("Retire les passages à venir de ce fichier, dans les séquences et la période affichées"))
                .clicked();
            if plan.undo.as_ref().is_some_and(|u| u.0 == id) {
                undo = btn(ui, Look::Ghost, t!("Annuler"), vec2(0.0, 30.0), put.and(take)).on_hover_text(t!("Revient avant la dernière action groupée")).clicked();
            }
            small_label(ui, &tf!("{coming} passage(s) à venir"));
        });
        let kind = self.db.client_kind(client_id);
        if random_client(id).is_some() {
            hint(ui, &tf!("À chaque passage à l'antenne, un des {} fichiers du client est tiré au sort parmi ceux valables à ce moment.", files.len()));
        }
        ui.horizontal_wrapped(|ui| {
            lock::gate(ui, self.can(|l| l.ads).edit, |ui| check(ui, &mut self.db.settings.ads_apart, t!("Éviter deux clients de même type dans la même heure")));
            small_label(ui, &if kind.is_empty() { t!("Type à indiquer dans la Fiche client").to_string() } else { tf!("Type : {kind}") });
            ui.add_space(10.0);
            let (r, _) = ui.allocate_exact_size(vec2(16.0, 14.0), Sense::hover());
            ui.painter().rect_filled(r, 3.0, taken_fill(true, false));
            ui.painter().rect_filled(r.with_max_x(r.left() + 3.0), 1.5, K_AUDIO());
            small_label(ui, t!("Autre fichier de ce client déjà à cet horaire"));
        });
        if dates.is_empty() {
            note(ui, t!("Indiquez une période valable : la date de fin doit suivre la date de début."));
            return;
        }
        let name = self.w.spot.plan.name.clone();
        let opts = (self.w.spot.plan.count as usize, self.w.spot.plan.total, self.db.settings.ads_apart);
        let before = |db: &Database| Some((id, db.spot_plan.iter().filter(|p| p.spot_id == id).cloned().collect::<Vec<_>>()));
        if undo {
            if let Some((_, old)) = self.w.spot.plan.undo.take() {
                self.db.spot_plan.retain(|p| p.spot_id != id);
                let seqs: std::collections::HashSet<u64> = self.db.sequences.iter().map(|s| s.id).collect();
                self.db.spot_plan.extend(old.into_iter().filter(|p| seqs.contains(&p.seq_id)));
            }
        }
        if fill {
            self.w.spot.plan.undo = before(&self.db);
            let (n, missing, together, doubled) = spread(&mut self.db, &mut self.engine.rng, id, &name, &dates, opts, now);
            self.status = match (n, missing) {
                (0, 0) => t!("Le nombre de passages demandé est déjà atteint, ou aucun horaire n'est ouvert").into(),
                (n, 0) => tf!("{n} passage(s) programmé(s)"),
                (n, m) => tf!("{n} passage(s) programmé(s), {m} sans horaire libre"),
            };
            if doubled > 0 {
                self.status += &tf!(" ; {doubled} avec un autre fichier de ce client, faute de case vide");
            }
            if together > 0 {
                self.status += &tf!(" ; {together} dans la même heure qu'un autre client « {kind} », faute de place ailleurs");
            }
        }
        if clear {
            self.w.spot.plan.undo = before(&self.db);
            let seqs: HashMap<u64, u32> = self.db.named_sequences(&name).iter().map(|s| (s.id, s.time)).collect();
            let days: HashMap<String, NaiveDate> = dates.iter().map(|d| (day_key(*d), *d)).collect();
            let n = self.db.spot_plan.len();
            self.db.spot_plan.retain(|p| {
                let coming = seqs.get(&p.seq_id).zip(days.get(&p.date)).is_some_and(|(t, d)| (*d, *t) > now);
                p.spot_id != id || !coming
            });
            self.status = tf!("{} passage(s) retiré(s)", n - self.db.spot_plan.len());
        }
        let seqs = self.db.named_sequences(&name);
        if seqs.is_empty() {
            note(ui, t!("Aucune séquence. Créez d'abord vos horaires dans l'onglet Séquences."));
            return;
        }
        let Some(target) = self.db.target(id) else { return };
        let edit = lock::faded(ui, put.or(take), |ui| {
            let room = (height - (ui.cursor().top() - top) - 2.0).max(230.0);
            plan_grid(ui, &self.db, &target, &seqs, &dates, now, room, &self.w.spot.plan.anchor, (put, take))
        });
        if let Some(e) = edit.filter(|e| self.lock_says(if e.on { put } else { take })) {
            self.w.spot.plan.anchor = e.last.map(|(q, d)| (id, q, d, e.on));
            self.w.spot.plan.undo = if e.many { before(&self.db) } else { None };
            if e.on {
                self.db.spot_plan.extend(e.cells.into_iter().map(|(seq_id, date)| Placement { date, seq_id, spot_id: id }));
            } else {
                let gone: std::collections::HashSet<(u64, String)> = e.cells.into_iter().collect();
                self.db.spot_plan.retain(|p| p.spot_id != id || !gone.contains(&(p.seq_id, p.date.clone())));
            }
        }
    }

    pub(crate) fn spot_planning(&mut self, ui: &mut Ui) {
        let today = now().0;
        let week = &mut self.w.spot.plan.week;
        let monday = today - Duration::days(weekday(today) as i64) + Duration::days(7 * *week);
        ui.horizontal(|ui| {
            if mini(ui, G_LEFT, t!("Semaine précédente")) {
                *week -= 1;
            }
            if mini(ui, G_RIGHT, t!("Semaine suivante")) {
                *week += 1;
            }
            if btn(ui, Look::Ghost, t!("Cette semaine"), vec2(0.0, 26.0), *week != 0).clicked() {
                *week = 0;
            }
            heading(ui, &tf!("Semaine du {} au {}", monday.format("%d/%m/%Y"), (monday + Duration::days(6)).format("%d/%m/%Y")));
            small_label(ui, t!("Nombre de publicités et durée par heure, passages programmés compris"));
        });
        let days: Vec<(NaiveDate, String)> = (0..7).map(|i| monday + Duration::days(i)).map(|d| (d, day_key(d))).collect();
        let mut placed: HashMap<(u64, &str), Vec<u64>> = HashMap::new();
        for p in self.db.spot_plan.iter().filter(|p| p.date >= days[0].1 && p.date <= days[6].1) {
            placed.entry((p.seq_id, &p.date)).or_default().push(p.spot_id);
        }
        let mut load = [[(0usize, 0.0f64); 7]; 24];
        for q in &self.db.sequences {
            let h = (q.time / 3600).min(23) as usize;
            for (wd, (_, key)) in days.iter().enumerate().filter(|(wd, (_, key))| seq_open(q, key, *wd)) {
                let src = self.db.sequence_source(q, days[wd].0);
                let p = placed.get(&(src.id, key.as_str())).map(Vec::as_slice).unwrap_or(&[]);
                for id in self.db.sequence_spots(src, p, key, wd, h) {
                    load[h][wd].0 += 1;
                    load[h][wd].1 += self.db.ad_seconds(id, key);
                }
            }
        }
        let cw = ((ui.available_width() - 60.0) / 7.0 - 4.0).floor();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.allocate_exact_size(vec2(40.0, 20.0), Sense::hover());
            for (wd, (d, _)) in days.iter().enumerate() {
                let (r, _) = ui.allocate_exact_size(vec2(cw, 20.0), Sense::hover());
                center(ui.painter(), r, &format!("{} {}", tr(DAYS_SHORT[wd]), d.format("%d/%m")), bold(11.5), if *d == today { ACCENT_TEXT() } else { SOFT() });
            }
        });
        egui::ScrollArea::vertical().id_salt("plan").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            for (h, row) in load.iter().enumerate() {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(40.0, 24.0), Sense::hover());
                    center(ui.painter(), r, &format!("{h:02}h"), mono(11.5), MUTED());
                    for (n, d) in row {
                        let (r, _) = ui.allocate_exact_size(vec2(cw, 24.0), Sense::hover());
                        ui.painter().rect_filled(r, 5.0, PANEL());
                        if *n > 0 {
                            // Plus l'heure est chargée en publicité, plus le mauve est soutenu.
                            let heavy = (d / 600.0).min(1.0) as f32;
                            ui.painter().rect_filled(r, 5.0, ACCENT().gamma_multiply(0.14 + 0.5 * heavy));
                            center(ui.painter(), r, &tf!("{} spots  {}", n, fmt_ms(*d)), mono(11.0), TEXT());
                        }
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copie_de_sequence_et_client_supprime() {
        let mut hours = vec![true; 24];
        hours[9] = false;
        let mut db = Database { next_id: 100, ..Default::default() };
        db.clients = vec![Client { id: 7, ..Default::default() }];
        db.spots = vec![Spot { id: 1, client_id: 7, hours, ..Default::default() }, Spot { id: 2, client_id: 8, ..Default::default() }];
        db.sequences = vec![Sequence { id: 10, time: 8 * 3600 + 2700, spot_ids: vec![random_id(7), 2], ..Default::default() }];
        db.spot_plan = [1, 2].map(|spot_id| Placement { seq_id: 10, spot_id, date: "2027-01-04".into(), ..Default::default() }).to_vec();
        // La copie tombe à 9 h, où le premier objet ne passe pas.
        let made = db.duplicate_sequences(&HashSet::from([10]), Some("2027-01-01"));
        let copied: Vec<u64> = db.spot_plan.iter().filter(|p| p.seq_id == made[0]).map(|p| p.spot_id).collect();
        assert_eq!(copied, [2]);
        db.remove_client(7);
        assert!(db.sequences.iter().all(|s| s.spot_ids == [2]));
    }
    use crate::engine::Engine;

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    /// Une séquence MATIN par quart d'heure de 6h à 10h, une SOIR à 20h, un spot valable du 4 au 10 janvier 2027.
    fn station() -> Database {
        let mut db = Database::default();
        for k in 0..16 {
            db.sequences.push(Sequence { id: 100 + k, time: 6 * 3600 + k as u32 * 900, title: if k % 2 == 0 { "MATIN".into() } else { "matin ".into() }, ..Default::default() });
        }
        db.sequences.push(Sequence { id: 200, time: 20 * 3600, title: "SOIR".into(), ..Default::default() });
        db.spots.push(Spot { id: 1, title: "A".into(), start_date: "2027-01-04".into(), end_date: "2027-01-10".into(), ..Default::default() });
        db.next_id = 1000;
        db
    }

    #[test]
    fn repartition_par_jour_et_au_total() {
        let mut db = station();
        let now = (day("2027-01-01"), 0);
        // La période déborde des dates du fichier : seuls ses sept jours servent.
        let dates = period("2027-01-01", "2027-01-15");
        assert_eq!(dates.len(), 15);
        assert_eq!(spread(&mut db, &mut Rng(7), 1, "Matin", &dates, (4, false, false), now), (28, 0, 0, 0));
        for d in 4..=10 {
            let key = format!("2027-01-{d:02}");
            assert_eq!(db.spot_plan.iter().filter(|p| p.date == key).count(), 4);
        }
        assert!(db.spot_plan.iter().all(|p| p.seq_id < 200));
        let uniq: std::collections::HashSet<_> = db.spot_plan.iter().collect();
        assert_eq!(uniq.len(), 28);
        // Relancer ne double pas ; demander plus complète.
        assert_eq!(spread(&mut db, &mut Rng(7), 1, "Matin", &dates, (4, false, false), now), (0, 0, 0, 0));
        assert_eq!(spread(&mut db, &mut Rng(7), 1, "Matin", &dates, (30, true, false), now), (2, 0, 0, 0));
        // Une seule séquence le soir : deux passages par jour demandés, un seul possible.
        assert_eq!(spread(&mut db, &mut Rng(7), 1, "SOIR", &dates, (2, false, false), now), (7, 7, 0, 0));
    }

    /// Horaires en alternance : une publicité compte à l'heure où elle passe vraiment ce jour-là.
    #[test]
    fn alternance_comptee_a_la_bonne_heure() {
        let mut db = station();
        db.sequences = (0..3).map(|k| Sequence { id: 100 + k, time: (6 + k as u32) * 3600, title: "MATIN".into(), group_rotation: true, ..Default::default() }).collect();
        db.sequences[0].spot_ids = vec![1];
        let ads = HashSet::from([1]);
        let mut seen = HashSet::new();
        for d in period("2027-01-04", "2027-01-06") {
            let hour = db.sequences.iter().find(|q| db.sequence_source(q, d).id == 100).unwrap().time / 3600;
            assert_eq!(count_ads(&db, &ads, &[d]).hours.into_iter().collect::<Vec<_>>(), [((day_key(d), hour), 1)]);
            seen.insert(hour);
        }
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn pas_de_passage_dans_le_passe() {
        let mut db = station();
        let now = (day("2027-01-05"), 9 * 3600);
        let (n, ..) = spread(&mut db, &mut Rng(3), 1, "MATIN", &period("2027-01-04", "2027-01-05"), (50, false, false), now);
        // Le 5 à 9h pile, restent 9h15, 9h30 et 9h45.
        assert_eq!(n, 3);
        assert!(db.spot_plan.iter().all(|p| p.date == "2027-01-05" && p.seq_id >= 113));
    }

    #[test]
    fn le_moteur_diffuse_les_passages_de_la_date() {
        let mut db = station();
        db.spots[0].max_per_day = 1;
        db.spots[0].plays_today = 1;
        db.spots[0].plays_date = "2027-01-04".into();
        db.spots.push(Spot { id: 2, title: "B".into(), ..Default::default() });
        db.sequences[0].spot_ids = vec![2];
        for date in ["2027-01-04", "2027-01-12"] {
            db.spot_plan.push(Placement { date: date.into(), seq_id: 100, spot_id: 1 });
        }
        let seq = db.sequences[0].clone();
        let mut e = Engine::new();
        let mut titles = |db: &mut Database, date: &str| -> Vec<String> {
            let items = e.build_sequence_items(db, &seq, date, 6, weekday(day(date)));
            items.into_iter().filter(|i| i.kind == ItemKind::Spot).map(|i| i.title).collect()
        };
        // Programmé : diffusé malgré le maximum quotidien, après le spot permanent.
        assert_eq!(titles(&mut db, "2027-01-04"), ["— - B", "— - A"]);
        // Un autre jour, ou hors des dates du fichier : seulement le spot permanent.
        assert_eq!(titles(&mut db, "2027-01-05"), ["— - B"]);
        assert_eq!(titles(&mut db, "2027-01-12"), ["— - B"]);
        db.remove_spots(&[1]);
        assert!(db.spot_plan.is_empty());
    }

    /// Clics simulés dans le tableau : une case, un horaire entier, une journée entière.
    #[test]
    fn clics_dans_le_tableau() {
        let mut db = station();
        let ctx = egui::Context::default();
        install(&ctx);
        let dates = period("2027-01-04", "2027-01-10");
        let now = (day("2027-01-04"), 7 * 3600);
        let click = |db: &mut Database, x: f32, y: f32, anchor: Anchor| {
            let shift = egui::Modifiers { shift: anchor.is_some(), ..Default::default() };
            let mut edit = None;
            let at = pos2(x, y);
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: shift };
            for events in [vec![], vec![egui::Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))), modifiers: shift, events, ..Default::default() };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::none()).show(ctx, |ui| {
                        let e = plan_grid(ui, db, &db.target(1).unwrap(), &db.named_sequences("matin"), &dates, now, 600.0, &anchor, (Key(true), Key(true)));
                        edit = edit.take().or(e);
                    });
                });
            }
            edit.map(|e| (e.cells, e.on))
        };
        // Colonnes de 96 px à partir de x = 82, lignes de 25 px à partir de y = 52.
        assert_eq!(click(&mut db, 82.0 + 96.0 + 40.0, 52.0 + 30.0, None), Some((vec![(101, "2027-01-05".into())], true)));
        assert_eq!(click(&mut db, 90.0, 60.0, None), None, "horaire déjà passé");
        db.spot_plan.push(Placement { date: "2027-01-05".into(), seq_id: 101, spot_id: 1 });
        assert_eq!(click(&mut db, 82.0 + 96.0 + 40.0, 52.0 + 30.0, None), Some((vec![(101, "2027-01-05".into())], false)));
        // 6h15 : passé le 4, déjà coché le 5, donc cinq jours à cocher.
        assert_eq!(click(&mut db, 40.0, 52.0 + 30.0, None).map(|e| (e.0.len(), e.1)), Some((5, true)));
        // Maj + clic : du 5 à 6h15 (déjà coché) au 7 à 6h45, trois jours sur trois horaires.
        let from = |on| Some((1, 101, "2027-01-05".to_string(), on));
        let end = (82.0 + 3.0 * 96.0 + 40.0, 52.0 + 3.0 * 25.0 + 10.0);
        assert_eq!(click(&mut db, end.0, end.1, from(true)).map(|e| (e.0.len(), e.1)), Some((8, true)));
        assert_eq!(click(&mut db, end.0, end.1, from(false)).map(|e| (e.0.len(), e.1)), Some((1, false)));
        // Le 4 à 7h : restent les onze horaires suivants.
        assert_eq!(click(&mut db, 82.0 + 40.0, 20.0, None).map(|e| (e.0.len(), e.1)), Some((11, true)));
    }

    /// « Fichier au hasard » : le tirage se fait à chaque passage, parmi les fichiers valables.
    #[test]
    fn fichier_au_hasard() {
        let mut db = station();
        db.clients = vec![Client { id: 10, name: "A".into(), ..Default::default() }];
        db.spots[0].client_id = 10;
        for (id, title) in [(2, "B"), (3, "C"), (4, "Absent"), (5, "Fini")] {
            db.spots.push(Spot { id, client_id: 10, title: title.into(), ..Default::default() });
        }
        db.spots[3].path = "absent.mp3".into();
        db.spots[4].end_date = "2027-01-01".into();
        let me = random_id(10);
        assert_eq!(db.target(me).unwrap().dates(), (String::new(), String::new()));
        let now = (day("2027-01-01"), 0);
        assert_eq!(spread(&mut db, &mut Rng(7), me, "Matin", &period("2027-01-04", "2027-01-05"), (4, false, false), now), (8, 0, 0, 0));
        assert!(db.spot_plan.iter().all(|p| p.spot_id == me));
        // Le passage reste « au hasard » dans le fichier enregistré.
        let saved: Vec<Placement> = serde_json::from_str(&serde_json::to_string(&db.spot_plan).unwrap()).unwrap();
        assert_eq!(saved, db.spot_plan);
        let seq_id = db.spot_plan[0].seq_id;
        let seq = db.sequences.iter().find(|s| s.id == seq_id).unwrap().clone();
        let mut e = Engine::new();
        let mut draw = |db: &mut Database, seq: &Sequence| -> Vec<String> {
            let items = e.build_sequence_items(db, seq, "2027-01-04", 6, 0);
            items.into_iter().filter(|i| i.kind == ItemKind::Spot).map(|i| i.title).collect()
        };
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut last = vec![];
        for _ in 0..300 {
            let t = draw(&mut db, &seq);
            assert_eq!(t.len(), 1);
            assert_ne!(t, last, "deux fois de suite le même");
            *seen.entry(t[0].clone()).or_default() += 1;
            last = t;
        }
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!(["A - A", "A - B", "A - C"].iter().all(|t| seen[*t] > 60), "{seen:?}");
        assert_eq!(db.spots.iter().map(|s| s.plays_total).sum::<u32>(), 0, "rien n'est encore passé à l'antenne");
        assert!(db.spot_plan.iter().all(|p| p.spot_id == me), "le tirage ne fixe rien");
        // Un fichier déjà dans l'écran n'est pas tiré une deuxième fois.
        let seq = Sequence { spot_ids: vec![2], ..seq };
        for _ in 0..50 {
            let t = draw(&mut db, &seq);
            assert!(t.len() == 2 && t[0] == "A - B" && t[1] != "A - B", "{t:?}");
        }
        // Un seul fichier valable : il passe à chaque fois.
        db.remove_spots(&[1, 3, 4]);
        let seq = Sequence { spot_ids: vec![], ..seq };
        assert_eq!((draw(&mut db, &seq), draw(&mut db, &seq)), (vec!["A - B".to_string()], vec!["A - B".to_string()]));
        db.remove_client(10);
        assert!(db.spot_plan.is_empty());
    }

    /// Les cases déjà prises par un autre fichier du client, fixe, programmé ou au hasard, viennent en dernier.
    #[test]
    fn repartir_evite_les_cases_du_client() {
        let mut db = station();
        db.clients = vec![Client { id: 10, ..Default::default() }, Client { id: 11, ..Default::default() }];
        db.spots[0].client_id = 10;
        db.spots.push(Spot { id: 2, client_id: 10, ..Default::default() });
        db.spots.push(Spot { id: 3, client_id: 11, ..Default::default() });
        let date = "2027-01-04";
        // Prises par le client : 100 (fixe), 101 à 108 (programmé), 109 (au hasard). L'autre client en 110 ne gêne pas.
        db.sequences[0].spot_ids = vec![2];
        let put = |seq_id, spot_id| Placement { date: date.into(), seq_id, spot_id };
        db.spot_plan.extend((101..=108).map(|q| put(q, 2)));
        db.spot_plan.extend([put(109, random_id(10)), put(110, 3)]);
        let now = (day("2027-01-01"), 0);
        let dates = period(date, date);
        let base = db.clone();
        for seed in 1..20 {
            db = base.clone();
            assert_eq!(spread(&mut db, &mut Rng(seed), 1, "Matin", &dates, (6, false, false), now), (6, 0, 0, 0));
            assert!(db.spot_plan.iter().filter(|p| p.spot_id == 1).all(|p| p.seq_id >= 110));
            // Six cases vides seulement : les deux autres passages vont dans des cases déjà prises.
            db = base.clone();
            assert_eq!(spread(&mut db, &mut Rng(seed), 1, "Matin", &dates, (8, false, false), now), (8, 0, 0, 2));
            assert_eq!(db.spot_plan.iter().filter(|p| p.spot_id == 1 && p.seq_id >= 110).count(), 6);
        }
    }

    /// Avec l'option, les heures où passe un client du même type ne servent qu'en dernier recours.
    #[test]
    fn clients_de_meme_type_eloignes() {
        let mut db = station();
        db.clients = vec![
            Client { id: 10, name: "A".into(), kind: "Garage".into(), ..Default::default() },
            Client { id: 11, name: "B".into(), kind: "garage ".into(), ..Default::default() },
            Client { id: 12, name: "C".into(), kind: "Boulangerie".into(), ..Default::default() },
        ];
        db.spots[0].client_id = 10;
        db.spots.push(Spot { id: 2, client_id: 11, ..Default::default() });
        db.spots.push(Spot { id: 3, client_id: 12, ..Default::default() });
        // Le garage B : à 6h en permanence, à 7h le 4 seulement. La boulangerie à 8h ne gêne pas.
        db.sequences[0].spot_ids = vec![2];
        db.spot_plan.push(Placement { date: "2027-01-04".into(), seq_id: 105, spot_id: 2 });
        db.sequences[8].spot_ids = vec![3];
        let now = (day("2027-01-01"), 0);
        let dates = period("2027-01-04", "2027-01-04");
        let base = db.clone();
        let hours = |db: &Database| {
            let mut v: Vec<u32> = db.spot_plan.iter().filter(|p| p.spot_id == 1).map(|p| db.sequences.iter().find(|s| s.id == p.seq_id).unwrap().time / 3600).collect();
            v.sort();
            v
        };
        for seed in 1..20 {
            db = base.clone();
            assert_eq!(spread(&mut db, &mut Rng(seed), 1, "Matin", &dates, (4, false, true), now), (4, 0, 0, 0));
            assert!(hours(&db).iter().all(|h| *h >= 8), "{:?}", hours(&db));
        }
        // Dix passages : les huit horaires de 8h et 9h, puis deux ailleurs, jamais dans la séquence du concurrent.
        db = base.clone();
        assert_eq!(spread(&mut db, &mut Rng(5), 1, "Matin", &dates, (10, false, true), now), (10, 0, 2, 0));
        assert_eq!(hours(&db).iter().filter(|h| **h >= 8).count(), 8);
        assert!(!db.spot_plan.iter().any(|p| p.spot_id == 1 && [100, 105].contains(&p.seq_id)));
        // Le lendemain, 7h est libre.
        assert_eq!(spread(&mut db, &mut Rng(5), 1, "Matin", &period("2027-01-05", "2027-01-05"), (12, false, true), now), (12, 0, 0, 0));
    }

    #[test]
    fn dupliquer_et_supprimer_un_client() {
        let mut db = station();
        db.clients = vec![Client { id: 10, name: "A".into(), kind: "Garage".into(), ..Default::default() }];
        db.spots[0].client_id = 10;
        db.sequences[0].spot_ids = vec![1];
        db.spot_plan.push(Placement { date: "2027-01-04".into(), seq_id: 105, spot_id: 1 });
        let new = db.duplicate_client(10).unwrap();
        assert_eq!((db.clients[1].id, db.clients[1].name.as_str(), db.clients[1].kind.as_str()), (new, "A (copie)", "Garage"));
        assert_eq!(db.spots.iter().filter(|s| s.client_id == new).count(), 1);
        db.remove_client(10);
        assert!(db.spot_plan.is_empty() && db.sequences[0].spot_ids.is_empty());
        assert_eq!((db.clients.len(), db.spots.len()), (1, 1));
    }

    /// Clic droit sur une ligne, puis clic sur l'entrée `row` du menu.
    #[test]
    fn menu_du_clic_droit() {
        use egui::{Event, PointerButton};
        let pressed = |row: f32| {
            let ctx = egui::Context::default();
            install(&ctx);
            let mut act = None;
            let mut menu = egui::Pos2::ZERO;
            let mut frame = |events: Vec<Event>| {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), events, ..Default::default() };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let resp = grid_row(ui, &[Cell::new("PUBLICITÉ")], &[400.0], false, egui::Id::new("ligne"));
                        menu = resp.rect.min + vec2(50.0, 10.0);
                        act = row_menu(&resp, &HashSet::new(), 1, Can::ALL).or(act);
                    });
                });
                (menu, act)
            };
            let (p, _) = frame(vec![]);
            let click = |p, button| [true, false].map(|pressed| vec![Event::PointerMoved(p), Event::PointerButton { pos: p, button, pressed, modifiers: Default::default() }]);
            for e in click(p, PointerButton::Secondary) {
                frame(e);
            }
            frame(vec![]);
            let to = p + vec2(40.0, 6.0 + crate::widgets::MENU_H * (row + 0.5));
            for e in click(to, PointerButton::Primary) {
                frame(e);
            }
            frame(vec![]).1
        };
        assert_eq!(pressed(0.0), Some(RowAct::Duplicate));
        assert_eq!(pressed(1.0), Some(RowAct::Delete));
    }

    #[test]
    fn dupliquer_sequence_et_objet() {
        let mut db = station();
        db.sequences[0].last_fired = "2027-01-04".into();
        db.sequences[0].spot_ids = vec![1];
        db.spots[0].plays_total = 7;
        // Tous les quarts d'heure de 6h à 9h45 sont pris : la copie va à 10h.
        let made = db.duplicate_sequences(&HashSet::from([100]), None);
        let c = db.sequences.iter().find(|s| s.id == made[0]).unwrap();
        assert_eq!((c.time, c.spot_ids.clone(), c.last_fired.as_str()), (10 * 3600, vec![1], ""));
        assert!(db.sequences.windows(2).all(|w| w[0].time <= w[1].time) && db.spot_plan.is_empty());
        // Avec la programmation : les passages à venir seulement, l'original garde les siens.
        for d in ["2027-01-03", "2027-01-05"] {
            db.spot_plan.push(Placement { seq_id: 101, spot_id: 1, date: d.into() });
        }
        let full = db.duplicate_sequences(&HashSet::from([101]), Some("2027-01-04"));
        assert_eq!((db.placed_in(full[0], "2027-01-03"), db.placed_in(full[0], "2027-01-05")), (vec![], vec![1]));
        assert_eq!(db.spot_plan.len(), 3);
        db.spot_plan.clear();
        let made = db.duplicate_spots(&HashSet::from([1]));
        assert_eq!((db.spots[1].id, db.spots[1].title.as_str(), db.spots[1].plays_total), (made[0], "A (copie)", 0));
        assert_eq!(db.spots[0].plays_total, 7);
        db.spot_plan.push(Placement { seq_id: 100, spot_id: 1, date: "2027-01-05".into() });
        db.remove_sequences(&HashSet::from([100]));
        assert!(db.spot_plan.is_empty() && db.sequences.iter().all(|s| s.id != 100));
    }

    #[test]
    fn selection_ctrl_et_maj() {
        let order = [10, 20, 30, 40, 50];
        let (mut main, mut set) = (None, HashSet::new());
        let mut go = |id, ctrl, shift| {
            select(&mut main, &mut set, &order, id, ctrl, shift);
            let mut v: Vec<u64> = set.iter().copied().collect();
            v.sort();
            (main, v)
        };
        assert_eq!(go(20, false, false), (Some(20), vec![20]));
        assert_eq!(go(40, false, true), (Some(40), vec![20, 30, 40]));
        assert_eq!(go(30, true, false), (Some(40), vec![20, 40]));
        // Retirer la ligne ouverte en ouvre une autre encore sélectionnée.
        assert_eq!(go(40, true, false), (Some(20), vec![20]));
        assert_eq!(go(50, true, false), (Some(50), vec![20, 50]));
        assert_eq!(go(10, false, false), (Some(10), vec![10]));
        assert_eq!(go(10, true, false), (None, vec![]));
    }

    #[test]
    fn sequence_estimate_avec_habillage_et_dates() {
        let mut db = Database::default();
        let today = NaiveDate::from_ymd_opt(2027, 1, 4).unwrap(); // lundi
        let wed = NaiveDate::from_ymd_opt(2027, 1, 6).unwrap();
        let thu = NaiveDate::from_ymd_opt(2027, 1, 7).unwrap();

        let s1 = Spot { id: 1, title: "A".into(), duration: 20.0, ..Default::default() };
        let s2 = Spot { id: 2, title: "B".into(), duration: 30.0, ..Default::default() };
        db.spots = vec![s1, s2];
        let seq = Sequence {
            id: 10,
            time: 9 * 3600,
            title: "PUB 09H".into(),
            days: vec![false, false, true, true, false, false, false], // mer + jeu
            spot_ids: vec![1],
            enabled: true,
            ..Default::default()
        };
        db.sequences = vec![seq.clone()];
        db.spot_plan.push(Placement { seq_id: 10, spot_id: 2, date: "2027-01-07".into() });

        // Habillage : 3s avant, 2s entre chaque spot, 4s après.
        db.ad_packaging.before.push(PlaylistItem { kind: ItemKind::Jingle, marks: Marks { end: 3.0, ..Default::default() }, ..Default::default() });
        db.ad_packaging.between.push(PlaylistItem { kind: ItemKind::Jingle, marks: Marks { end: 2.0, ..Default::default() }, ..Default::default() });
        db.ad_packaging.after.push(PlaylistItem { kind: ItemKind::Jingle, marks: Marks { end: 4.0, ..Default::default() }, ..Default::default() });

        // Modèle : plus proche occurrence ouverte = mercredi 2027-01-06 (1 spot = 20s + 3 + 4 = 27s)
        let tpl = SavedPlaylist { kind: PlaylistKind::Template, ..Default::default() };
        assert_eq!(db.sequence_estimate(&seq, &tpl, today), (wed, 27.0));

        // Playlist sans date : même résultat (mercredi)
        let no_date = SavedPlaylist { kind: PlaylistKind::Scheduled, ..Default::default() };
        assert_eq!(db.sequence_estimate(&seq, &no_date, today), (wed, 27.0));

        // Playlist date unique = jeudi 2027-01-07 (2 spots = 20 + 30 + 3 + 2 + 4 = 59s)
        let single = SavedPlaylist { kind: PlaylistKind::Scheduled, start_date: "2027-01-07".into(), ..Default::default() };
        assert_eq!(db.sequence_estimate(&seq, &single, today), (thu, 59.0));

        // Playlist plage [2027-01-07 .. 2027-01-10] : plus proche = jeudi 2027-01-07
        let range = SavedPlaylist {
            kind: PlaylistKind::Scheduled,
            start_date: "2027-01-07".into(),
            end_date: "2027-01-10".into(),
            ..Default::default()
        };
        assert_eq!(db.sequence_estimate(&seq, &range, today), (thu, 59.0));

        // Repère isolé vs repère suivi de spots enfants
        let marker = PlaylistItem { kind: ItemKind::SequenceMarker, sequence_id: Some(10), ..Default::default() };
        let child = PlaylistItem { kind: ItemKind::Spot, sequence_id: Some(10), ..Default::default() };
        assert!(is_standalone_seq_marker(&[marker.clone()], 0));
        assert!(!is_standalone_seq_marker(&[marker, child], 0));
    }
}
