//! Modules d'édition : Chansons (base musicale), Propriétés / points de mix,
//! Edition Playlist (playlists à horaire fixe), Publicité (séquences, objets, clients), Événements.

use crate::automix::{Class, Points};
use crate::i18n::tr;
use crate::lock::{self, Key};
use crate::width::fold;
use crate::ads::RowAct;
use crate::app::{App, View};
use crate::dialog::dialog;
use crate::dupes::{Choice, Dupe, Found, Recent};
pub(crate) use crate::dupes_ui::day;
use crate::engine;
use crate::send::{in_order, jingle_item, send_menu};
use crate::model::*;
use crate::theme::*;
use crate::widgets::{self, col_widths, compact_menu, grid_row, header_row, kind_icon, list_row_tags, menu_row, tinted, Cell, Icon, ROW_H};
use crate::windows::{all_languages, all_styles, combo_str, date_edit, days_edit, days_label, editable_combo, hours_edit, time_edit, Preview};
use chrono::Local;
use egui::{pos2, vec2, Align2, Color32, Rect, RichText, Sense, Stroke, Ui};
use std::collections::HashSet;
use std::sync::mpsc::Receiver;

// ================================================================ Chansons

pub struct LibState {
    pub artist: String,
    pub title: String,
    pub extended: String,
    pub language: String,
    pub genre: String,
    pub style: String,
    pub category: String,
    pub year_from: i32,
    pub year_to: i32,
    pub rating_from: u8,
    pub rating_to: u8,
    pub weight_min: u8,
    pub hitlist: bool,
    pub exclude_recent: bool,
    pub letter: Option<char>,
    pub sort: usize,
    pub asc: bool,
    pub selected: HashSet<u64>,
    pub last_clicked: Option<u64>,
    pub importing: Option<Receiver<ImportMsg>>,
    pub import_status: String,
    pub close_after: bool,
    pub bulk: bool,
    pub bulk_category: String,
    pub bulk_genre: String,
    pub bulk_style: String,
    pub bulk_genre3: String,
    pub bulk_language: String,
    pub bulk_rating: u8,
    pub bulk_weight: u8,
    pub bulk_hitlist: bool,
    pub bulk_hit_days: u32,
    pub bulk_enabled: bool,
    pub bulk_year: i32,
    pub bulk_bpm: f32,
    pub bulk_fade_out: f64,
    pub bulk_active_from: String,
    pub bulk_expiration: String,
    pub bulk_comment: String,
    pub bulk_apply: [bool; 14],
    pub bulk_when: crate::airtime::Many,
    pub csv_import: Option<CsvImportDialog>,
    /// Base d'un autre logiciel en cours de lecture.
    pub reading: Option<(String, Receiver<Result<crate::other_db::Found, String>>)>,
    pub integrity_dialog: Option<IntegrityDialog>,
    pub confirm_delete: Vec<u64>,
    /// Derniers ajouts, et ce que la base avait déjà : seuls affichés tant qu'on ne redemande pas toute la base.
    pub recent: Option<Recent>,
    /// Doublons d'un ajout, en attente d'une réponse.
    pub dupes: Vec<Dupe>,
    cache: Option<std::sync::Arc<LibRows>>,
}

impl LibState {
    /// Change dès que la liste affichée n'est plus la même.
    fn key(&self, songs: usize) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        (songs, &self.artist, &self.title, &self.extended, &self.language, &self.genre, self.letter).hash(&mut h);
        (self.year_from, self.year_to, self.rating_from, self.rating_to, self.weight_min, self.hitlist, self.exclude_recent, self.sort, self.asc).hash(&mut h);
        self.recent.as_ref().map(|r| (r.fresh.len(), r.known.len(), r.show as u8)).hash(&mut h);
        h.finish()
    }
    /// Les filtres repartent à zéro ; la sélection, un ajout en cours et l'affichage des nouveautés restent.
    fn clear_filters(&mut self) {
        let old = std::mem::take(self);
        self.close_after = old.close_after;
        self.selected = old.selected;
        self.importing = old.importing;
        self.import_status = old.import_status;
        self.recent = old.recent;
        self.dupes = old.dupes;
        self.reading = old.reading;
        self.csv_import = old.csv_import;
    }
}

/// Lignes de la vue Chansons, filtrées et triées. Refaites quand un filtre change, et deux fois par seconde pour suivre
/// l'antenne et les fiches : les refaire à chaque image ralentissait tout avec une grande base.
pub struct LibRows {
    key: u64,
    at: std::time::Instant,
    /// Places dans la base, et numéros des chansons.
    rows: Vec<usize>,
    ids: Vec<u64>,
    base: std::sync::Arc<LibBase>,
}

/// Ce que contient la base entière, sans les filtres : change rarement, coûte plus que la liste.
struct LibBase {
    at: std::time::Instant,
    songs: usize,
    artists: usize,
    styles: Vec<String>,
    langs: Vec<String>,
}

impl LibBase {
    fn new(db: &Database) -> Self {
        LibBase {
            at: std::time::Instant::now(),
            songs: db.songs.len(),
            artists: db.songs.iter().map(|s| s.artist.to_lowercase()).collect::<HashSet<String>>().len(),
            styles: with_any(&all_styles(db)),
            langs: with_any(&all_languages(db)),
        }
    }
}

impl LibRows {
    /// `old` : ce qui était affiché ; le contenu de la base est repris s'il est récent.
    fn new(db: &Database, f: &LibState, key: u64, red: &dyn Fn(u64) -> bool, old: Option<&LibRows>) -> Self {
        let rows = lib_rows(&db.songs, f, red, crate::ntp::now().timestamp());
        LibRows {
            key,
            at: std::time::Instant::now(),
            ids: rows.iter().map(|i| db.songs[*i].id).collect(),
            rows,
            base: old.map(|o| &o.base).filter(|b| b.songs == db.songs.len() && b.at.elapsed().as_secs() < 5).cloned().unwrap_or_else(|| std::sync::Arc::new(LibBase::new(db))),
        }
    }
}

fn outro_len(s: &Song) -> f64 {
    if s.marks.outro > 0.0 { s.marks.end - s.marks.outro } else { 0.0 }
}

/// Lignes affichées entre deux clics, dans un sens ou dans l'autre. Ce qu'un filtre cache n'est jamais choisi.
fn shown_between(shown: &[u64], a: u64, b: u64) -> Vec<u64> {
    let at = |id: u64| shown.iter().position(|x| *x == id);
    match (at(a), at(b)) {
        (Some(a), Some(b)) => shown[a.min(b)..=a.max(b)].to_vec(),
        _ => vec![b],
    }
}

/// Case de la barre alphabétique où ranger cet interprète. « # » : chiffres, kana, kanji, cyrillique, ou rien.
fn initial(artist: &str) -> char {
    let c = crate::dupes::plain(artist.trim()).chars().next().unwrap_or('#').to_ascii_uppercase();
    if c.is_ascii_uppercase() { c } else { '#' }
}

/// Places des chansons à montrer, dans l'ordre choisi.
fn lib_rows(songs: &[Song], f: &LibState, red: &dyn Fn(u64) -> bool, now_ts: i64) -> Vec<usize> {
    let hide = f.exclude_recent;
    let (q_art, q_tit, q_ext) = (fold(&f.artist), fold(&f.title), fold(&f.extended));
    let mut rows: Vec<(usize, &Song)> = songs
        .iter()
        .enumerate()
        .filter(|(_, s)| f.recent.as_ref().is_none_or(|r| r.has(s.id)))
        .filter(|(_, s)| !hide || !red(s.id))
        .filter(|(_, s)| {
            (q_art.is_empty() || fold(&s.artist).contains(&q_art))
                && (q_tit.is_empty() || fold(&s.title).contains(&q_tit))
                && (q_ext.is_empty() || fold(&format!("{} {} {} {} {}", s.artist, s.title, s.album, s.comment, s.path)).contains(&q_ext))
                && (f.language.is_empty() || s.language.trim().to_lowercase() == f.language.trim().to_lowercase())
                && (f.genre.is_empty() || {
                    let fg = f.genre.trim().to_lowercase();
                    s.genre.trim().to_lowercase() == fg
                        || s.style.trim().to_lowercase() == fg
                        || s.genre3.trim().to_lowercase() == fg
                })
                && (f.year_from == 0 || s.year >= f.year_from)
                && (f.year_to == 0 || s.year <= f.year_to)
                && s.rating >= f.rating_from
                && s.rating <= f.rating_to
                && s.weight >= f.weight_min
                && (!f.hitlist || s.hitlist)
                && (!f.exclude_recent || (s.enabled && now_ts - s.last_play > 3 * 3600))
                && f.letter.is_none_or(|l| initial(&s.artist) == l)
        })
        .collect();
    match f.sort {
        1 => rows.sort_by_cached_key(|s| s.1.title.to_lowercase()),
        2 => rows.sort_by(|a, b| a.1.category.cmp(&b.1.category)),
        3 => rows.sort_by(|a, b| a.1.language.cmp(&b.1.language)),
        4 => rows.sort_by(|a, b| a.1.genre.cmp(&b.1.genre)),
        5 => rows.sort_by(|a, b| a.1.style.cmp(&b.1.style)),
        6 => rows.sort_by_key(|s| s.1.year),
        7 => rows.sort_by_key(|s| s.1.rating),
        8 => rows.sort_by_key(|s| s.1.weight),
        9 => rows.sort_by(|a, b| a.1.marks.intro.total_cmp(&b.1.marks.intro)),
        10 => rows.sort_by(|a, b| a.1.marks.refrain_len().total_cmp(&b.1.marks.refrain_len())),
        // Ce que montre la colonne : la durée de l'outro.
        11 => rows.sort_by(|a, b| outro_len(a.1).total_cmp(&outro_len(b.1))),
        12 => rows.sort_by(|a, b| (a.1.marks.end - a.1.marks.start).total_cmp(&(b.1.marks.end - b.1.marks.start))),
        13 => rows.sort_by(|a, b| a.1.active_from.cmp(&b.1.active_from)),
        14 => rows.sort_by_key(|s| s.1.plays),
        15 => rows.sort_by_key(|s| s.1.added),
        16 => rows.sort_by_key(|s| s.1.last_play),
        17 => rows.sort_by(|a, b| a.1.bpm.total_cmp(&b.1.bpm)),
        _ => rows.sort_by_cached_key(|s| s.1.artist.to_lowercase()),
    }
    if !f.asc {
        rows.reverse();
    }
    rows.into_iter().map(|r| r.0).collect()
}

pub struct IntegrityDialog {
    pub missing_ids: Vec<u64>,
    pub missing_sample: Vec<String>,
    pub total: usize,
    pub relinked: usize,
}

pub struct CsvImportDialog {
    pub source: crate::csv_io::CsvImportSource,
    pub path: String,
    pub mode: crate::csv_io::CsvImportMode,
    pub base_folder: String,
    pub songs: Vec<Song>,
    /// MB Studio : lignes du CSV, base des points exacts, chansons qui les auront, et points retouchés à garder.
    pub rows: Vec<crate::mbsongs::MbRow>,
    pub mb: Option<crate::mbsongs::MbBase>,
    pub exact: usize,
    pub keep: bool,
    /// Export complet de RT One : une case vide y efface.
    pub whole: bool,
    pub error: String,
    /// Autre logiciel : ce que le fichier contient de plus, et recherche des fichiers audio en cours.
    pub other: Option<OtherExtra>,
}

pub struct OtherExtra {
    pub jingles: Vec<Jingle>,
    pub with_jingles: bool,
    pub ads: usize,
    pub others: usize,
    pub present: usize,
    pub finding: Option<Receiver<Vec<Option<String>>>>,
}

impl CsvImportDialog {
    pub fn mb_studio(path: &std::path::Path, list: Vec<(Song, crate::mbsongs::MbRow)>) -> Self {
        let (songs, rows): (Vec<_>, Vec<_>) = list.into_iter().unzip();
        let mb = crate::mbsongs::locate(path, &rows);
        CsvImportDialog {
            source: crate::csv_io::CsvImportSource::MbStudio,
            path: path.to_string_lossy().to_string(),
            mode: crate::csv_io::CsvImportMode::Merge,
            base_folder: String::new(),
            songs,
            exact: mb.as_ref().map_or(0, |b| b.known(&rows)),
            rows,
            mb,
            keep: true,
            whole: false,
            error: String::new(),
            other: None,
        }
    }

    pub fn other(path: String, f: crate::other_db::Found) -> Self {
        CsvImportDialog {
            source: crate::csv_io::CsvImportSource::Other(f.soft),
            path,
            mode: crate::csv_io::CsvImportMode::Merge,
            base_folder: String::new(),
            exact: f.songs.iter().filter(|s| s.marks.end > 0.0).count(),
            songs: f.songs,
            rows: vec![],
            mb: None,
            keep: true,
            whole: false,
            error: String::new(),
            other: Some(OtherExtra { jingles: f.jingles, with_jingles: true, ads: f.ads, others: f.others, present: f.present, finding: None }),
        }
    }
}

impl Default for LibState {
    fn default() -> Self {
        LibState {
            artist: String::new(),
            title: String::new(),
            extended: String::new(),
            language: String::new(),
            genre: String::new(),
            style: String::new(),
            category: String::new(),
            year_from: 0,
            year_to: 0,
            rating_from: 1,
            rating_to: 10,
            weight_min: 0,
            hitlist: false,
            exclude_recent: false,
            letter: None,
            sort: 0,
            asc: true,
            selected: HashSet::new(),
            last_clicked: None,
            importing: None,
            import_status: String::new(),
            close_after: true,
            bulk: false,
            bulk_category: String::new(),
            bulk_genre: String::new(),
            bulk_style: String::new(),
            bulk_genre3: String::new(),
            bulk_language: String::new(),
            bulk_rating: 5,
            bulk_weight: 5,
            bulk_hitlist: false,
            bulk_hit_days: 0,
            bulk_enabled: true,
            bulk_year: 0,
            bulk_bpm: 0.0,
            bulk_fade_out: 2.5,
            bulk_active_from: String::new(),
            bulk_expiration: String::new(),
            bulk_comment: String::new(),
            bulk_apply: [false; 14],
            bulk_when: Default::default(),
            csv_import: None,
            reading: None,
            integrity_dialog: None,
            confirm_delete: Vec::new(),
            recent: None,
            dupes: vec![],
            cache: None,
        }
    }
}

pub enum ImportMsg {
    Progress(String),
    Songs(Vec<Found>),
}

/// « 01. Artiste - Titre (2018).mp3 » -> (artiste, titre, année)
pub fn parse_file_name(name: &str) -> (String, String, i32) {
    let stem = std::path::Path::new(name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let mut s = stem.trim().to_string();
    // numéro de piste en tête
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() && digits.len() <= 3 {
        let rest = s[digits.len()..].trim_start_matches(['.', ' ', '-', '_']).to_string();
        if rest.contains(" - ") {
            s = rest;
        }
    }
    let mut year = 0;
    if let Some(y) = s.split_whitespace().last().and_then(|w| w.trim_matches(['(', ')']).parse::<i32>().ok()) {
        if (1900..=2100).contains(&y) {
            year = y;
            if let Some(pos) = s.rfind(&y.to_string()) {
                s = s[..pos].trim_end_matches(['(', ' ']).to_string();
            }
        }
    }
    match s.split_once(" - ") {
        Some((a, t)) => (a.trim().to_string(), t.trim().to_string(), year),
        None => (String::new(), s.trim().to_string(), year),
    }
}

/// Fiche d'un nouveau fichier. `name` : le nom qu'il avait chez celui qui l'envoie.
pub fn read_song(path: &str, name: &str, fade: f64) -> Found {
    let dur = crate::audio::quick_duration(path).unwrap_or(0.0);
    let tags = crate::dupes::read_tags(path).unwrap_or_default();
    let (artist, title, year) = crate::dupes::best_names(parse_file_name(name), &tags);
    let now = crate::ntp::now();
    let song = Song {
        artist,
        title,
        album: tags.album.clone(),
        year,
        path: path.into(),
        duration: dur,
        marks: Marks { end: dur, ..Default::default() },
        fade_out: fade,
        active_from: now.format("%Y-%m-%d").to_string(),
        added: now.timestamp(),
        points: Points::Todo,
        ..Default::default()
    };
    Found { song, tags }
}

/// Lit en arrière-plan des fichiers, et des dossiers avec tout ce qu'ils contiennent.
fn start_import(from: Vec<std::path::PathBuf>, st: &Settings) -> Receiver<ImportMsg> {
    let (tx, rx) = std::sync::mpsc::channel();
    let fade = st.default_fade;
    std::thread::spawn(move || {
        let (mut stack, mut files): (Vec<_>, Vec<_>) = from.into_iter().partition(|p| p.is_dir());
        while let Some(d) = stack.pop() {
            if let Ok(rd) = std::fs::read_dir(&d) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if crate::app::is_audio(&p) {
                        files.push(p);
                    }
                }
            }
        }
        files.sort();
        let total = files.len();
        let mut out = vec![];
        for (i, f) in files.into_iter().enumerate() {
            let path = f.to_string_lossy().to_string();
            let _ = tx.send(ImportMsg::Progress(tf!("Analyse {}/{} : {}", i + 1, total, short_name(&path))));
            out.push(read_song(&path, &path, fade));
        }
        let _ = tx.send(ImportMsg::Songs(out));
    });
    rx
}

// ================================================================ Propriétés / pré-écoute

pub struct PropsState {
    pub song: Song,
    pub preview: Preview,
    pub zoom: (f64, f64),
    pub follow: usize,
    pub autoplay: bool,
    /// Point de mix tenu à la souris, et écart en pixels entre la souris et sa barre.
    pub drag: Option<(usize, f32)>,
    /// Vrai lorsque la fenêtre édite un jingle / habillage au lieu d'une chanson.
    pub is_jingle: bool,
    pub jingle_volume: u8,
    /// Ligne de playlist sans fiche (fond sonore, superposition, fichier) dont on règle les points : son numéro.
    pub line: Option<u64>,
    /// Lignes affichées dans la liste d'où la fiche a été ouverte ; vide : toute la base.
    pub nav: std::sync::Arc<Vec<u64>>,
    /// Ouverte depuis la vue Chansons : filtres et tri d'où vient `nav`, qui les suit s'ils changent.
    pub nav_key: Option<u64>,
    /// Cible optionnelle dans l'habillage publicitaire : (slot, item.uid).
    pub ad_pkg_target: Option<(u8, u64)>,
    /// La fiche à l'image précédente, et vrai si quelqu'un l'a changée depuis le dernier « Sauver ».
    pub before: Option<(Song, u8)>,
    /// La fiche telle qu'ouverte : si elle change ailleurs entre-temps, seuls les champs modifiés ici sont repris.
    opened: Option<(Song, u8)>,
    pub dirty: bool,
    /// Fermeture demandée avec des changements : la question est posée.
    pub asking: bool,
}

/// Lignes que le clic droit sur `i` permet de régler ensemble : les créneaux de chansons aléatoires de la
/// sélection, ou tous ses jingles. `None` : la ligne `i` ne se règle pas.
fn random_rows(items: &[PlaylistItem], sel: &std::collections::BTreeSet<usize>, i: usize) -> Option<Vec<usize>> {
    let kind = items.get(i)?.kind;
    let ok = |k: &usize| items.get(*k).is_some_and(|it| it.kind == kind && (kind == ItemKind::Jingle || (kind == ItemKind::Song && it.rule.is_some())));
    ok(&i).then(|| sel.iter().copied().filter(ok).collect())
}

/// Même famille, ou même groupe, pour tous les jingles choisis. Rend leur nombre.
fn set_label(jingles: &mut [Jingle], ids: &std::collections::BTreeSet<u64>, family: bool, text: &str) -> usize {
    let on = jingles.iter_mut().filter(|j| ids.contains(&j.id));
    on.map(|j| *if family { &mut j.family } else { &mut j.group } = text.trim().to_string()).count()
}

impl PropsState {
    pub fn new(s: Song) -> Self {
        let end = s.marks.end.max(s.duration).max(1.0);
        PropsState { song: s, preview: Preview::default(), zoom: (0.0, end), follow: 0, autoplay: true, drag: None, is_jingle: false, jingle_volume: 100, line: None, nav: Default::default(), nav_key: None, ad_pkg_target: None, before: None, opened: None, dirty: false, asking: false }
    }

    /// Prend la liste affichée pour « précédent » et « suivant ». Une chanson que les filtres viennent de cacher (sa
    /// langue remplie, par exemple) garde l'ancienne liste : on continue d'où l'on était.
    fn follow_list(&mut self, key: u64, ids: &[u64]) {
        if self.nav_key != Some(key) && (self.nav_key.is_none() || ids.contains(&self.song.id)) {
            (self.nav, self.nav_key) = (std::sync::Arc::new(ids.to_vec()), Some(key));
        }
    }

    pub fn new_jingle(j: &Jingle) -> Self {
        let dur = j.duration.max(j.marks.end).max(1.0);
        let mut marks = j.marks.clone();
        if marks.end <= 0.0 {
            marks.end = dur;
        }
        let s = Song {
            id: j.id,
            title: j.title.clone(),
            artist: j.family.clone(),
            album: j.group.clone(),
            path: j.path.clone(),
            duration: j.duration,
            marks,
            fade_out: j.fade_out,
            comment: j.comment.clone(),
            enabled: j.enabled,
            lufs: j.lufs,
            peak: j.peak,
            points: j.points,
            hours: j.hours.clone(),
            days: j.days.clone(),
            months: j.months.clone(),
            ..Default::default()
        };
        PropsState { song: s, preview: Preview::default(), zoom: (0.0, dur), follow: 0, autoplay: true, drag: None, is_jingle: true, jingle_volume: j.volume, line: None, nav: Default::default(), nav_key: None, ad_pkg_target: None, before: None, opened: None, dirty: false, asking: false }
    }
}


/// État des points d'une fiche qu'on sauve : changés ici, le calcul automatique n'y touchera plus ; laissés
/// vides après un changement de fichier, ils restent à calculer.
pub(crate) fn saved_points(old: Option<(&Marks, f64, Points)>, s: &Song) -> Points {
    match old {
        _ if s.points == Points::Todo && crate::automix::unset(&s.marks, s.duration) => Points::Todo,
        Some((m, fade, p)) if crate::csv_io::same_marks(m, &s.marks) && (fade - s.fade_out).abs() < 0.005 => p,
        _ => Points::Done,
    }
}

pub(crate) const MARK_NAMES: [&str; 6] = [k!("Début"), k!("Intro"), k!("Début refrain"), k!("Fin refrain"), k!("Outro"), k!("Next")];
/// Poignée de fin du fade out sur la forme d'onde, à la suite des six points de mix.
const FADE_HANDLE: usize = 6;
/// Poignée de fin du fade in, qui part du Début.
const FADE_IN_HANDLE: usize = 7;
/// Couleur de chaque point de mix, la même sur la forme d'onde et dans la liste.
pub(crate) fn mark_colors() -> [Color32; 6] {
    [K_RANDOM(), REC_HOVER(), K_JINGLE(), K_JINGLE(), OK(), K_SONG()]
}

fn mark_get(m: &Marks, i: usize) -> f64 {
    [m.start, m.intro, m.refrain_in, m.refrain_out, m.outro, m.end][i]
}
/// `file` : durée du fichier, zéro si elle n'est pas connue. Le point y reste, et le Début avant Next.
fn mark_set(m: &mut Marks, i: usize, v: f64, file: f64) {
    const GAP: f64 = 0.1;
    let top = if file > GAP { file } else { f64::MAX };
    let v = if v.is_finite() { v.clamp(0.0, top) } else { 0.0 };
    let v = match i {
        0 if m.end > 0.0 => v.min((m.end - GAP).max(0.0)),
        5 => v.max(m.start + GAP).min(top),
        _ => v,
    };
    match i {
        0 => m.start = v,
        1 => m.intro = v,
        2 => m.refrain_in = v,
        3 => m.refrain_out = v,
        4 => m.outro = v,
        _ => m.end = v,
    }
}

/// Pose un point à cet endroit. À zéro il serait considéré comme absent ; seul le Début peut y aller.
fn mark_put(m: &mut Marks, i: usize, v: f64, file: f64) {
    mark_set(m, i, if i == 0 { v } else { v.max(0.01) }, file);
}

/// Ce qu'on demande depuis la carte d'un point de mix.
pub(crate) enum MarkAct {
    /// Nouvelle position ; zéro efface le point.
    Set(f64),
    /// Marquer à la position d'écoute.
    Here,
    /// Écouter à partir du point.
    Listen,
}

/// Un point de mix : sa position et tout ce qu'on peut en faire, sous la forme d'onde.
pub(crate) fn mark_card(ui: &mut Ui, w: f32, i: usize, v: f64, can: Key) -> Option<MarkAct> {
    let mut act = None;
    let (r, _) = ui.allocate_exact_size(vec2(w, 66.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 8.0, CARD());
    p.rect_filled(Rect::from_min_size(r.min + vec2(8.0, 8.0), vec2(3.0, 18.0)), 1.5, mark_colors()[i]);
    let top = Rect::from_min_size(r.min + vec2(12.0, 4.0), vec2(w - 20.0, 26.0));
    left(p, top.with_max_x(top.right() - 70.0), tr(MARK_NAMES[i]), bold(12.0), TEXT());
    // Un point absent vaut 0, sauf le début qui peut vraiment être à zéro.
    let (txt, c) = if v <= 0.0 && i != 0 { ("--:--.--".to_string(), FAINT()) } else { (fmt_mmss_cent(v), TEXT()) };
    p.text(top.right_center(), Align2::RIGHT_CENTER, txt, mono(13.5), c);

    let bar = Rect::from_min_max(pos2(r.left() + 6.0, r.bottom() - 32.0), pos2(r.right() - 6.0, r.bottom() - 6.0));
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = 0.0;
    let room = bar.width() - 4.0 * 26.0;
    let label = if room >= 66.0 { t!("Marquer") } else { G_MARK };
    if btn(&mut row, Look::Neutral, label, vec2(room, 26.0), can).on_hover_text(t!("Marquer à la position actuelle")).clicked() {
        act = Some(MarkAct::Here);
    }
    if mini_if(&mut row, G_LEFT, t!("- 0,01 s"), can) {
        act = Some(MarkAct::Set(v - 0.01));
    }
    if mini_if(&mut row, G_RIGHT, t!("+ 0,01 s"), can) {
        act = Some(MarkAct::Set(v + 0.01));
    }
    if mini(&mut row, G_PLAY, t!("Écouter à partir de ce point")) {
        act = Some(MarkAct::Listen);
    }
    // Le début et la fin existent toujours : ils ne s'effacent pas.
    if i != 0 && i != 5 && mini_if(&mut row, G_X, t!("Effacer"), can) {
        act = Some(MarkAct::Set(0.0));
    }
    act
}

/// Bloc titré de la fenêtre Propriétés ; `add` reçoit la largeur utile. Sans la permission, il se lit seulement.
fn props_section(ui: &mut Ui, title: &str, w: f32, can: Key, add: impl FnOnce(&mut Ui, f32)) {
    egui::Frame::none().fill(CARD()).rounding(10.0).inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
        ui.vertical(|ui| {
            let iw = w - 24.0;
            ui.set_width(iw);
            ui.set_min_height(236.0);
            ui.spacing_mut().item_spacing = vec2(12.0, 8.0);
            if can.0 {
                heading(ui, title);
            } else {
                heading(ui, &lock::locked_label(title));
            }
            lock::gate(ui, can, |ui| add(ui, iw));
        });
    });
}

// ================================================================ Edition Playlist

pub struct PleState {
    pub edit: SavedPlaylist,
    pub editing_id: Option<u64>,
    pub sel: Option<usize>,
    pub sel_set: std::collections::BTreeSet<usize>,
    pub last_sel: Option<usize>,
    pub clipboard: Vec<PlaylistItem>,
    pub last_removed: Vec<(usize, PlaylistItem)>,
    pub search: String,
    /// Playlist dont l'envoi à l'antenne attend une confirmation.
    pub confirm_air: Option<SavedPlaylist>,
    /// Ce qui attend qu'on décide du sort des changements : une autre playlist à ouvrir, ou une nouvelle (`None`).
    pub leaving: Option<Option<u64>>,
    /// Archive ouverte, telle qu'elle est enregistrée : elle ne se modifie pas.
    frozen: Option<SavedPlaylist>,
    pub list_tab: usize,
    /// Lignes sélectionnées dans la liste de gauche.
    pub marked: crate::marks::Marked,
    pub list_search: String,
    pub list_today_only: bool,
    /// Jours choisis sous la recherche ; aucun : tous.
    pub list_days: [bool; 7],
    /// Seules playlists montrées : celles qui viennent d'être élaborées pour plusieurs journées.
    pub only: Option<std::collections::BTreeSet<u64>>,
    pub batch: crate::batch::Batch,
    pub batch_run: Option<crate::batch::Run>,
    /// Jour du dernier passage de la corbeille, et l'heure de l'essai s'il en reste à y mettre.
    pub binned: Option<(chrono::NaiveDate, Option<std::time::Instant>)>,
    /// Jour du dernier passage qui vide la corbeille de ce qui y est depuis trop longtemps.
    pub purged: Option<(chrono::NaiveDate, Option<std::time::Instant>)>,
    pub saved_snapshot: String,
    pub drag_row: Option<usize>,
    pub undo_stack: Vec<String>,
    pub redo_stack: Vec<String>,
    history_last: String,
    history_id: Option<u64>,
    dirty: Option<(std::time::Instant, bool)>,
    /// Changement en cours (texte tapé, bouton tenu), pas encore rangé dans l'historique.
    pending: bool,
}

impl PleState {
    /// Changements pas encore sauvés, pour le point orange du menu : regardé deux fois par seconde, pas à chaque image.
    pub fn is_dirty(&mut self) -> bool {
        if let Some((_, d)) = self.dirty.filter(|d| d.0.elapsed().as_millis() < 500) {
            return d;
        }
        let d = serde_json::to_string(&self.edit).unwrap_or_default() != self.saved_snapshot;
        self.dirty = Some((std::time::Instant::now(), d));
        d
    }

    fn snapshot(&self) -> String {
        // Tout ce qu'on règle dans l'éditeur, sans ce que RT One y note lui-même (numéro, révision, corbeille...).
        let p = &self.edit;
        serde_json::to_string(&(
            (&p.items, &p.template_items),
            (&p.title, &p.comment, p.start_minute, p.start_second, &p.start_date, &p.end_date, p.scheduled, &p.days),
            (p.nonstop, p.stop_current, p.no_cut, p.append_previous, p.shuffle, p.cancel_if_missing, p.hide_title, p.ignore_distance),
        ))
        .unwrap_or_default()
    }

    /// Range un changement dans l'historique. `busy` : du texte est en train d'être tapé ou la souris est tenue ;
    /// la saisie entière compte alors comme un seul changement.
    pub fn sync_history(&mut self, busy: bool) {
        let cur = self.snapshot();
        self.pending = busy && self.history_id == self.editing_id && cur != self.history_last && !self.history_last.is_empty();
        if self.pending {
            return;
        }
        if self.history_id != self.editing_id {
            self.history_id = self.editing_id;
            self.undo_stack.clear();
            self.redo_stack.clear();
            self.history_last = cur;
            return;
        }
        if cur != self.history_last {
            if !self.history_last.is_empty() {
                self.undo_stack.push(std::mem::replace(&mut self.history_last, cur));
                if self.undo_stack.len() > 50 {
                    self.undo_stack.remove(0);
                }
                self.redo_stack.clear();
            } else {
                self.history_last = cur;
            }
        }
    }

    fn apply_snapshot(&mut self, snap: &str) -> bool {
        type Lists = (Vec<PlaylistItem>, Vec<PlaylistItem>);
        type Plan = (String, String, u32, u32, String, String, bool, Vec<bool>);
        type Flags = (bool, bool, bool, bool, bool, bool, bool, bool);
        let Ok((lists, plan, flags)) = serde_json::from_str::<(Lists, Plan, Flags)>(snap) else {
            return false;
        };
        let p = &mut self.edit;
        (p.items, p.template_items) = lists;
        (p.title, p.comment, p.start_minute, p.start_second, p.start_date, p.end_date, p.scheduled, p.days) = plan;
        (p.nonstop, p.stop_current, p.no_cut, p.append_previous, p.shuffle, p.cancel_if_missing, p.hide_title, p.ignore_distance) = flags;
        self.history_last = snap.to_string();
        let n = self.edit.items.len();
        self.sel = self.sel.filter(|&i| i < n);
        self.sel_set.retain(|&i| i < n);
        true
    }

    pub fn can_undo(&self) -> bool {
        self.pending || !self.undo_stack.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        self.sync_history(false);
        let Some(prev) = self.undo_stack.pop() else { return false };
        let cur = self.snapshot();
        if self.apply_snapshot(&prev) {
            self.redo_stack.push(cur);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        self.sync_history(false);
        let Some(next) = self.redo_stack.pop() else { return false };
        let cur = self.snapshot();
        if self.apply_snapshot(&next) {
            self.undo_stack.push(cur);
            true
        } else {
            false
        }
    }
}

impl PleState {
    /// Rubrique où « Sauver » range la playlist. Depuis la corbeille, elle reste dans la sienne.
    fn tab_kind(&self) -> PlaylistKind {
        if self.list_tab == 3 { self.edit.kind } else { crate::bin::TABS[self.list_tab.min(2)] }
    }

    /// Nouvelle playlist vide, de la rubrique affichée : il n'y a encore rien à sauver.
    pub fn blank(&mut self) {
        let kind = if self.list_tab == 3 { PlaylistKind::Scheduled } else { self.tab_kind() };
        self.edit = SavedPlaylist { kind, ..Default::default() };
        self.saved_snapshot = serde_json::to_string(&self.edit).unwrap_or_default();
        self.editing_id = None;
        self.sel = None;
        self.sel_set.clear();
        self.dirty = None;
    }

    /// Clic sur une ligne : seul, Ctrl (ajoute ou retire) ou Maj (depuis la dernière ligne cliquée).
    fn click(&mut self, i: usize, ctrl: bool, shift: bool) {
        match self.last_sel.filter(|_| shift) {
            Some(a) => self.sel_set.extend(a.min(i)..=a.max(i)),
            None if ctrl && self.sel_set.remove(&i) => {}
            None => {
                if !ctrl {
                    self.sel_set.clear();
                }
                self.sel_set.insert(i);
            }
        }
        self.last_sel = Some(i);
        // Une ligne retirée au Ctrl+clic ne reste pas la ligne courante.
        self.sel = if self.sel_set.contains(&i) { Some(i) } else { self.sel_set.first().copied() };
    }

    /// À chaque image : la ligne courante fait toujours partie de la sélection, même choisie d'ailleurs (ajout, recherche...).
    fn follow(&mut self) {
        let n = self.edit.items.len();
        self.sel = self.sel.filter(|i| *i < n);
        self.last_sel = self.last_sel.filter(|i| *i < n);
        self.sel_set.retain(|i| *i < n);
        match self.sel {
            Some(i) if !self.sel_set.contains(&i) => {
                self.sel_set = [i].into();
                self.last_sel = Some(i);
            }
            None => self.sel_set.clear(),
            _ => {}
        }
    }

    /// La ligne `i` vient d'être enlevée : les autres lignes choisies le restent.
    fn removed(&mut self, i: usize) {
        let up = |x: usize| if x > i { x - 1 } else { x };
        self.sel_set = self.sel_set.iter().filter(|x| **x != i).map(|x| up(*x)).collect();
        self.last_sel = self.last_sel.map(up);
        self.sel = match self.sel {
            Some(s) if s == i => self.sel_set.first().copied().or(Some(i)),
            s => s.map(up),
        };
    }

    /// L'éditeur contient-il des changements que l'ouverture d'une autre playlist effacerait ?
    pub fn unsaved(&self) -> bool {
        serde_json::to_string(&self.edit).unwrap_or_default() != self.saved_snapshot
    }

    /// Une archive ou une playlist jetée est en lecture seule : un changement est aussitôt défait. Vrai si c'est arrivé.
    fn keep_archive(&mut self) -> bool {
        let e = &self.edit;
        if self.editing_id.is_none() || !matches!(e.kind, PlaylistKind::Archived | PlaylistKind::Trashed) {
            self.frozen = None;
            return false;
        }
        match &self.frozen {
            // Reçue de nouveau, ou déplacée depuis la liste : c'est elle qui fait foi.
            Some(f) if (f.id, f.kind, f.rev) == (e.id, e.kind, e.rev) => {
                let changed = f != e;
                if changed {
                    self.edit = f.clone();
                }
                changed
            }
            _ => {
                self.frozen = Some(e.clone());
                false
            }
        }
    }

    /// Change des lignes comme dans la base : ce n'est pas une modification à enregistrer.
    pub(crate) fn edit_quietly(&mut self, f: impl FnOnce(&mut Vec<PlaylistItem>)) {
        let clean = !self.unsaved();
        f(&mut self.edit.items);
        if clean {
            self.saved_snapshot = serde_json::to_string(&self.edit).unwrap_or_default();
        }
    }

    /// Vrai si « Sauver » a quelque chose à faire.
    fn to_save(&self) -> bool {
        serde_json::to_string(&self.edit).unwrap_or_default() != self.saved_snapshot
            || if self.editing_id.is_some() { self.edit.kind != self.tab_kind() } else { !self.edit.items.is_empty() }
    }
}

impl Default for PleState {
    fn default() -> Self {
        let edit = SavedPlaylist::default();
        let saved_snapshot = serde_json::to_string(&edit).unwrap_or_default();
        PleState {
            edit,
            editing_id: None,
            sel: None,
            sel_set: std::collections::BTreeSet::new(),
            last_sel: None,
            clipboard: vec![],
            last_removed: vec![],
            search: String::new(),
            confirm_air: None,
            leaving: None,
            frozen: None,
            list_tab: 0,
            marked: Default::default(),
            list_search: String::new(),
            list_today_only: false,
            list_days: [false; 7],
            only: None,
            batch: Default::default(),
            batch_run: None,
            binned: None,
            purged: None,
            saved_snapshot,
            drag_row: None,
            undo_stack: vec![],
            redo_stack: vec![],
            history_last: String::new(),
            history_id: None,
            dirty: None,
            pending: false,
        }
    }
}

// ================================================================ Publicité

#[derive(Default)]
pub struct SpotState {
    pub tab: usize,
    pub sel_seq: Option<u64>,
    pub sel_spot: Option<u64>,
    pub sel_client: Option<u64>,
    pub filter_client: Option<u64>,
    pub client_search: String,
    /// Habillage publicitaire actuellement édité (`None` = habillage par défaut).
    pub sel_packaging: Option<u64>,
    /// Onglet Objets : toutes les publicités, au lieu du contenu d'une plage.
    pub all_spots: bool,
    /// Jour montré pour cette plage, compté depuis aujourd'hui.
    pub content_day: i64,
    pub copy_every: u32,
    pub copy_until: u32,
    pub plan: crate::ads::PlanState,
    pub multi: crate::ads::Multi,
    pub report: crate::airlog::ReportState,
}

#[derive(Default)]
pub struct EvState {
    /// Modifications pas encore enregistrées.
    pub drafts: crate::event_draft::Drafts<Event>,
    pub search: String,
    pub sel: Option<u64>,
    pub selected: HashSet<u64>,
    pub anchor: Option<u64>,
    /// Liste d'actions de l'événement `list_of`.
    pub list: crate::action_list::ListState,
    pub list_of: Option<u64>,
}

#[derive(Default)]
pub struct SchedRecState {
    pub drafts: crate::event_draft::Drafts<ScheduledRecording>,
    pub sel: Option<u64>,
    pub selected: HashSet<u64>,
    pub anchor: Option<u64>,
}

/// Action qui a déjà son propre choix parmi ceux d'un événement.
fn as_event(c: &Command) -> bool {
    matches!(
        c,
        Command::StartAutomation | Command::StopAutomation | Command::Stretch { .. } | Command::FitLast | Command::Load { .. } | Command::DatedFile { .. } | Command::News { .. }
            | Command::ClearQueue | Command::StartRec(_) | Command::StopRec(_) | Command::Encoder { .. } | Command::Launch { .. } | Command::Playlist { .. }
            | Command::EnableSequences | Command::DisableSequences
    )
}

/// Partage la place d'une vue : la liste à gauche, un panneau d'édition à droite.
pub(crate) fn split_view(ui: &mut Ui, side: f32, list: impl FnOnce(&mut Ui), edit: impl FnOnce(&mut Ui, f32)) {
    let area = ui.available_rect_before_wrap();
    let side = side.min(area.width() * 0.36);
    let x = area.right() - side;
    ui.allocate_new_ui(egui::UiBuilder::new().id_salt("view_list").max_rect(area.with_max_x(x - 12.0)), list);
    let panel = area.with_min_x(x);
    ui.painter().rect_filled(panel, 10.0, PANEL());
    ui.allocate_new_ui(egui::UiBuilder::new().id_salt("view_edit").max_rect(panel.shrink(14.0)), |ui| {
        egui::ScrollArea::vertical().id_salt("view_edit").auto_shrink([false, false]).show(ui, |ui| {
            let w = side - 40.0;
            ui.set_max_width(w);
            edit(ui, w);
        });
    });
}

pub(crate) fn action(ui: &mut Ui, look: Look, glyph: &str, label: &str, enabled: impl Into<crate::lock::Gate>) -> bool {
    btn(ui, look, &format!("{glyph}  {label}"), vec2(0.0, 34.0), enabled).clicked()
}

pub(crate) fn right<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add).inner
}

pub(crate) fn date_field(ui: &mut Ui, label: &str, s: &mut String, w: f32) {
    form(ui, label, |ui| field(ui, s, w, t!("AAAA-MM-JJ"), false));
}

/// Champ de texte réservé aux chiffres. Rend le texte quand il vient de changer ; pendant la frappe,
/// il garde ce qui est tapé, même si le nombre n'est pas encore complet.
pub(crate) fn digits_edit(ui: &mut Ui, shown: String, w: f32, max: usize, decimal: bool) -> Option<String> {
    let id = ui.next_auto_id().with("digits");
    let typing = ui.memory(|m| m.has_focus(id));
    let mut text = if typing { ui.data(|d| d.get_temp::<String>(id)).unwrap_or(shown) } else { shown };
    let resp = ui.add(
        egui::TextEdit::singleline(&mut text)
            .id(id)
            .desired_width(w - 16.0)
            .char_limit(max)
            .text_color(TEXT())
            .font(reg(12.5))
            .hint_text(RichText::new("--").color(FAINT()))
            .margin(egui::Margin::symmetric(8.0, 5.0)),
    );
    if resp.changed() {
        text = text.replace(',', ".");
        text.retain(|c| c.is_ascii_digit() || (decimal && c == '.'));
    }
    ui.data_mut(|d| d.insert_temp(id, text.clone()));
    resp.changed().then_some(text)
}

/// Année tapée au clavier ; vide = 0, non précisée.
pub(crate) fn year_edit(ui: &mut Ui, v: &mut i32, w: f32) {
    let shown = if *v == 0 { String::new() } else { v.to_string() };
    if let Some(t) = digits_edit(ui, shown, w, 4, false) {
        // Une année à moitié tapée n'est pas retenue.
        if t.is_empty() {
            *v = 0;
        } else if t.len() == 4 {
            *v = t.parse().unwrap_or(*v);
        }
    }
}

/// Tempo tapé au clavier ; vide = 0, non précisé.
pub(crate) fn bpm_edit(ui: &mut Ui, v: &mut f32, w: f32) {
    let shown = if *v <= 0.0 { String::new() } else { format!("{}", (*v * 10.0).round() / 10.0) };
    if let Some(t) = digits_edit(ui, shown, w, 5, true) {
        if t.is_empty() {
            *v = 0.0;
        } else if let Ok(n) = t.parse::<f32>() {
            *v = n.clamp(0.0, 250.0);
        }
    }
}

/// Renomme le fichier en « Interprète - Titre » et rend son nouveau chemin. N'écrase jamais un autre fichier.
fn rename_song(s: &Song) -> Result<String, String> {
    let old = std::path::Path::new(&s.path);
    let (Some(dir), Some(ext)) = (old.parent(), old.extension()) else { return Err(t!("Renommage impossible : la fiche n'a pas de fichier").into()) };
    // Interdits dans un nom de fichier, tout comme un point ou une espace à la fin.
    let clean = |t: &str| t.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect::<String>().trim().trim_end_matches('.').to_string();
    let (artist, title) = (clean(&s.artist), clean(&s.title));
    if artist.is_empty() || title.is_empty() {
        return Err(t!("Renommage impossible : remplissez l'interprète et le titre").into());
    }
    let new = dir.join(format!("{artist} - {title}.{}", ext.to_string_lossy()));
    let same = new.to_string_lossy().to_lowercase() == old.to_string_lossy().to_lowercase();
    if new.exists() && !same {
        return Err(tf!("Renommage impossible : « {} » existe déjà", new.file_name().unwrap_or_default().to_string_lossy()));
    }
    std::fs::rename(old, &new).map_err(|e| tf!("Renommage impossible : {e}"))?;
    Ok(new.to_string_lossy().into())
}

fn with_any(list: &[String]) -> Vec<String> {
    std::iter::once(String::new()).chain(list.iter().cloned()).collect()
}

/// Pause ou reprise d'un enregistrement en cours.
fn pause_button(ui: &mut Ui, id: u64, paused: &std::collections::BTreeMap<u64, bool>) -> Option<(u64, bool)> {
    let on = paused.contains_key(&id);
    let label = if on { tf!("{G_PLAY}  Reprendre") } else { tf!("{G_PAUSE}  Pause") };
    let r = btn(ui, if on { Look::Primary } else { Look::Neutral }, &label, vec2(0.0, 26.0), true);
    r.on_hover_text(t!("La suite se colle dans le même fichier")).clicked().then_some((id, !on))
}

/// Le jingle d'une fiche, qui le montre comme une chanson.
fn jingle_of(s: &Song, volume: u8, points: Points) -> Jingle {
    Jingle {
        id: s.id,
        title: s.title.clone(),
        family: s.artist.clone(),
        group: s.album.clone(),
        path: s.path.clone(),
        duration: s.duration,
        marks: s.marks.clone(),
        fade_out: s.fade_out,
        enabled: s.enabled,
        volume,
        comment: s.comment.clone(),
        lufs: s.lufs,
        peak: s.peak,
        points,
        hours: s.hours.clone(),
        days: s.days.clone(),
        months: s.months.clone(),
    }
}

/// Noms proposés dans les fiches.
pub struct KnownNames {
    pub styles: Vec<String>,
    pub languages: Vec<String>,
    pub families: Vec<String>,
    pub groups: Vec<String>,
}

impl App {
    // ------------------------------------------------------------ Chansons
    /// Lit la base d'un autre logiciel en tâche de fond ; `poll_import` ouvre ensuite la fenêtre d'import.
    pub fn read_other(&mut self, files: Vec<std::path::PathBuf>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let name = match files.as_slice() {
            [f] => f.to_string_lossy().to_string(),
            l => tf!("{} fichiers", l.len()),
        };
        let fade = self.db.settings.default_fade;
        self.w.lib.import_status = t!("Lecture de la base...").into();
        self.w.lib.reading = Some((name, rx));
        std::thread::spawn(move || {
            let _ = tx.send(crate::other_db::read(&files, fade));
        });
    }

    /// Reçoit les titres d'un import en cours, quelle que soit la vue affichée.
    pub fn poll_import(&mut self) {

        let read = self.w.lib.reading.as_ref().and_then(|(path, rx)| match rx.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            // Le fil s'est arrêté sans répondre.
            r => Some((path.clone(), r.unwrap_or_else(|_| Err(t!("contenu non reconnu").into())))),
        });
        if let Some((path, r)) = read {
            self.w.lib.reading = None;
            match r {
                Ok(f) => {
                    self.w.lib.import_status.clear();
                    self.w.lib.csv_import = Some(CsvImportDialog::other(path, f));
                }
                Err(e) => self.w.lib.import_status = tf!("Import impossible : {e}"),
            }
        }
        let mut done = None;
        if let Some(rx) = &self.w.lib.importing {
            while let Ok(m) = rx.try_recv() {
                match m {
                    ImportMsg::Progress(s) => self.w.lib.import_status = s,
                    ImportMsg::Songs(v) => done = Some(v),
                }
            }
        }
        if let Some(v) = done {
            self.w.lib.importing = None;
            self.receive_songs(v);
        }
    }

    /// Range les chansons trouvées : les nouvelles entrent dans la base, les doublons attendent une réponse.
    pub(crate) fn receive_songs(&mut self, found: Vec<Found>) {
        let index = crate::dupes::Index::new(&self.db.songs);
        let (fresh, dupes, same) = crate::dupes::sort(found, index, || self.db.new_id());
        let mut say = vec![tf!("{} chanson(s) ajoutée(s)", fresh.len())];
        if !same.is_empty() {
            say.push(tf!("{} fichier(s) déjà dans la base", same.len()));
        }
        if !dupes.is_empty() {
            say.push(tf!("{} doublon(s) à vérifier", dupes.len()));
        }
        self.w.lib.import_status = say.join("  ·  ");
        if !fresh.is_empty() || !same.is_empty() {
            self.show_recent(fresh.iter().map(|s| s.id).collect(), same, false);
        }
        if !fresh.is_empty() {
            fresh.iter().for_each(|s| self.note_made(s.id));
            self.db.songs.extend(fresh);
            self.save();
        }
        self.w.lib.dupes = dupes;
    }

    /// Ne montre plus que ces chansons. Les filtres repartent à zéro, sinon ils pourraient en cacher.
    fn show_recent(&mut self, fresh: Vec<u64>, known: Vec<u64>, more: bool) {
        self.w.lib.clear_filters();
        let l = &mut self.w.lib;
        let mut r = l.recent.take().filter(|_| more).unwrap_or_default();
        l.selected.clear();
        l.last_clicked = None;
        r.put(fresh, known);
        l.recent = Some(r);
    }

    /// Applique les réponses données pour les doublons.
    pub(crate) fn settle_dupes(&mut self, dupes: Vec<Dupe>) {
        let (mut ids, mut left, mut added, mut swapped, mut kept) = (vec![], vec![], 0, 0, 0);
        for d in dupes {
            let old = self.db.song(d.old).cloned();
            match (d.choice, old) {
                // Montrée aussi : c'est peut-être sa fiche qui est à corriger.
                (Choice::Keep, old) => {
                    left.extend(old.map(|s| s.id));
                    kept += 1;
                }
                (Choice::Replace, Some(old)) => {
                    self.replace_song_file(&old, &d.new);
                    ids.push(old.id);
                    swapped += 1;
                }
                // Chanson supprimée entre-temps : la nouvelle entre dans la base.
                _ => {
                    let s = Song { id: self.db.new_id(), ..d.new };
                    ids.push(s.id);
                    self.note_made(s.id);
                    self.db.songs.push(s);
                    added += 1;
                }
            }
        }
        self.w.lib.import_status = tf!("Doublons : {swapped} remplacée(s), {added} ajoutée(s), {kept} laissée(s) de côté");
        let changed = !ids.is_empty();
        if changed || !left.is_empty() {
            self.show_recent(ids, left, true);
        }
        if changed {
            self.save();
        }
    }

    /// La fiche joue désormais le nouveau fichier ; les playlists et la file suivent.
    pub(crate) fn replace_song_file(&mut self, old: &Song, new: &Song) {
        let s = crate::dupes::replaced(old, new);
        let moved = !crate::csv_io::same_marks(&old.marks, &s.marks);
        let lists = self.db.playlists.iter_mut().flat_map(|p| p.items.iter_mut().chain(&mut p.template_items));
        for it in lists.chain(&mut self.w.ple.edit.items).filter(|i| i.song_id == Some(s.id)) {
            let fresh = PlaylistItem::from_song(&s, it.uid);
            (it.title, it.path) = (fresh.title, fresh.path);
            if moved {
                (it.marks, it.fade_out) = (fresh.marks, fresh.fade_out);
            }
            (it.lufs, it.peak) = (fresh.lufs, fresh.peak);
        }
        if let Some(dst) = self.db.song_mut(s.id) {
            // Les points repartent de zéro avec le nouveau son : `keep_song` ne doit pas y voir un réglage à la main.
            dst.marks = s.marks.clone();
            (dst.fade_out, dst.points) = (s.fade_out, s.points);
        }
        self.automix.retry();
        self.keep_song(s);
    }

    pub fn dupes_window(&mut self, ctx: &egui::Context) {
        if self.w.lib.dupes.is_empty() {
            return;
        }
        let mut dupes = std::mem::take(&mut self.w.lib.dupes);
        let replace = self.can(|l| l.songs).edit.0;
        match crate::dupes_ui::dupes_dialog(ctx, &mut dupes, replace, |id| self.db.song(id)) {
            None => self.w.lib.dupes = dupes,
            Some(yes) => {
                // Fenêtre fermée sans répondre : la base ne change pas.
                dupes.iter_mut().filter(|_| !yes).for_each(|d| d.choice = Choice::Keep);
                self.settle_dupes(dupes);
            }
        }
    }

    /// Ajoute à la base les fichiers ou le dossier choisis.
    fn import_songs(&mut self, from: Vec<std::path::PathBuf>) {
        let free = self.w.lib.importing.is_none() && self.w.lib.dupes.is_empty();
        if !from.is_empty() && free && self.lock_says(self.can(|l| l.songs).add) {
            self.w.lib.importing = Some(start_import(from, &self.db.settings.clone()));
        }
    }

    fn library_menus(&mut self, ui: &mut Ui) {
        let can = self.can(|l| l.songs);
        let sel_can = self.can_on_all(self.w.lib.selected.iter().copied(), |l| l.songs);
        let name = |s: &str| RichText::new(format!("{s}  {G_DOWN}")).font(bold(12.0)).color(SOFT());
        ui.scope(|ui| {
            ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::NONE;

            ui.menu_button(name(t!("Chansons")), |ui| {
                let free = can.add.when(self.w.lib.importing.is_none() && self.w.lib.dupes.is_empty());
                if lock::item(ui, free, t!("Ajouter Chansons depuis un dossier...")) {
                    self.pick(crate::pick::new(crate::follow::PICK), crate::pick::Kind::Folder, |app, v| app.import_songs(v));
                    ui.close_menu();
                }
                if lock::item(ui, free, t!("Ajout Chansons depuis fichiers...")) {
                    self.pick(crate::pick::audio(crate::follow::PICK), crate::pick::Kind::Files, |app, v| app.import_songs(v));
                    ui.close_menu();
                }
                if ui.button(t!("Vérifier l'intégrité de l'archive")).clicked() {
                    self.run_integrity_check();
                    ui.close_menu();
                }
            });
            ui.menu_button(name(t!("Modifier")), |ui| {
                if ui.button(t!("Propriétés de la chanson")).clicked() {
                    if let Some(id) = self.w.lib.selected.iter().next().copied() {
                        self.open_listed_song(id, false);
                    }
                    ui.close_menu();
                }
                if lock::item(ui, sel_can.edit, t!("Modifier la sélection...")) {
                    self.w.lib.bulk = true;
                    ui.close_menu();
                }
                ui.menu_button(t!("Calculer Début, Next et fondu"), |ui| {
                    let sel = self.w.lib.selected.clone();
                    let bare = |s: &Song| crate::automix::unset(&s.marks, s.duration) && s.points != Points::Todo;
                    let count = |f: &dyn Fn(&Song) -> bool| self.db.songs.iter().filter(|s| f(s)).count();
                    let (all, some, every) = (count(&bare), count(&|s| sel.contains(&s.id) && bare(s)), count(&|s| sel.contains(&s.id)));
                    let mut which = None;
                    for (k, text, n) in [
                        (0, tf!("Toutes les chansons sans points de mix ({all})"), all),
                        (1, tf!("Sélection : seulement celles sans points ({some})"), some),
                        (2, tf!("Sélection : remplacer aussi les points réglés ({every})"), every),
                    ] {
                        if lock::item(ui, if k == 0 { can.edit } else { sel_can.edit }.when(n > 0), &text) {
                            which = Some(k);
                            ui.close_menu();
                        }
                    }
                    if let Some(k) = which {
                        for s in self.db.songs.iter_mut().filter(|s| (k == 0 || sel.contains(&s.id)) && (k == 2 || bare(s))) {
                            s.points = Points::Todo;
                        }
                        self.automix.retry();
                    }
                });
                self.tempo_menu(ui);
                if ui.button(t!("Sélectionner toutes les chansons")).clicked() {
                    // Devant les derniers ajouts, « toutes » ne vise qu'eux.
                    let recent = self.w.lib.recent.as_ref();
                    self.w.lib.selected = self.db.songs.iter().map(|s| s.id).filter(|id| recent.is_none_or(|r| r.has(*id))).collect();
                    ui.close_menu();
                }
                if lock::item(ui, sel_can.delete.when(!self.w.lib.selected.is_empty()), t!("Supprimer de la base de données")) {
                    self.w.lib.confirm_delete = self.w.lib.selected.iter().copied().collect();
                    ui.close_menu();
                }
            });
            ui.menu_button(name("CSV"), |ui| {
                if ui.button(t!("Exporter la liste (CSV)...")).clicked() {
                    let (n, out) = (self.db.songs.len(), crate::csv_io::export_songs_csv(&self.db.songs));
                    crate::pick::new("songs_csv").add_filter("CSV", &["csv"]).set_file_name("chansons.csv").write(move |p| match std::fs::write(p, out) {
                        Ok(()) => tf!("{} chanson(s) exportée(s) en CSV", n),
                        Err(e) => tf!("Erreur export CSV : {e}"),
                    });
                    ui.close_menu();
                }
                // Fusionner ajoute des chansons et en modifie.
                if lock::item(ui, can.add.and(can.edit), t!("Importer une liste (CSV)...")) {
                    let ask = crate::pick::new(crate::follow::PICK).add_filter("CSV", &["csv", "txt"]);
                    self.pick(ask, crate::pick::Kind::File, |app, mut v| {
                        let Some(p) = v.pop() else { return };
                        match std::fs::read(&p).map_err(|e| e.to_string()).and_then(|b| {
                            Ok((crate::csv_io::parse_native_csv(&b, app.db.settings.default_fade)?, crate::csv_io::is_whole_export(&b)))
                        }) {
                            Ok((songs, whole)) => {
                                app.w.lib.csv_import = Some(CsvImportDialog {
                                    source: crate::csv_io::CsvImportSource::Native,
                                    path: p.to_string_lossy().to_string(),
                                    mode: crate::csv_io::CsvImportMode::Merge,
                                    base_folder: String::new(),
                                    songs,
                                    rows: vec![],
                                    mb: None,
                                    exact: 0,
                                    keep: false,
                                    whole,
                                    error: String::new(),
                                    other: None,
                                });
                            }
                            Err(e) => app.w.lib.import_status = tf!("Erreur lecture CSV : {e}"),
                        }
                    });
                    ui.close_menu();
                }
                ui.separator();
                ui.menu_button(t!("Importer depuis un autre logiciel"), |ui| {
                    if lock::item(ui, can.edit, t!("MB Studio (CSV)...")) {
                        let ask = crate::pick::new(crate::follow::PICK).add_filter(t!("Export MB Studio (CSV)"), &["csv", "txt"]);
                        self.pick(ask, crate::pick::Kind::File, |app, mut v| {
                            let Some(p) = v.pop() else { return };
                            match std::fs::read(&p).map_err(|e| e.to_string()).and_then(|b| {
                                crate::csv_io::parse_mb_studio_csv(&b, app.db.settings.default_fade, "")
                            }) {
                                Ok(songs) => {
                                    app.w.lib.csv_import = Some(CsvImportDialog::mb_studio(&p, songs));
                                }
                                Err(e) => app.w.lib.import_status = tf!("Erreur lecture MB Studio : {e}"),
                            }
                        });
                        ui.close_menu();
                    }
                    for soft in crate::other_db::Soft::ALL {
                        let gate = can.edit.when(self.w.lib.reading.is_none());
                        let r = ui.scope(|ui| lock::item(ui, gate, &format!("{}...", soft.name())));
                        r.response.on_hover_text(soft.help());
                        if r.inner {
                            let ask = crate::pick::new(crate::follow::PICK).add_filter(soft.name(), soft.extensions()).add_filter(t!("Tous les fichiers"), &["*"]);
                            self.pick(ask, crate::pick::Kind::Files, |app, v| {
                                if !v.is_empty() && app.w.lib.reading.is_none() {
                                    app.read_other(v);
                                }
                            });
                            ui.close_menu();
                        }
                    }
                });
            });
            self.columns_menu(ui);
        });
    }

    fn song_items(&mut self, ids: &[u64]) -> Vec<PlaylistItem> {
        let songs: Vec<Song> = ids.iter().filter_map(|id| self.db.song(*id).cloned()).collect();
        songs.iter().map(|s| PlaylistItem::from_song(s, self.db.new_id())).collect()
    }

    fn jingle_items(&mut self, ids: &[u64]) -> Vec<PlaylistItem> {
        let jingles: Vec<Jingle> = ids.iter().filter_map(|id| self.db.jingles.iter().find(|j| j.id == *id).cloned()).collect();
        jingles.iter().map(|j| jingle_item(j, self.db.new_id())).collect()
    }

    /// Menu des colonnes de la liste des chansons.
    fn columns_menu(&mut self, ui: &mut Ui) {
        let titles = [t!("Langue"), t!("Styles"), t!("^Année"), "BPM", t!("^Appr."), t!("^Priorité"), t!("^Intro"), t!("^Refrain"), t!("^Outro"), t!("^Durée"), t!("^Lectures"), t!("^Ajoutée le"), t!("^Diffusée le")];
        let cols: Vec<(&str, &str)> = SONG_COLS[3..].iter().copied().zip(titles).collect();
        if crate::columns::menu(ui, &cols, &mut self.db.settings.song_columns) {
            self.save();
        }
    }

    pub fn library_view(&mut self, ui: &mut Ui) {
        let artists = self.w.lib.cache.as_ref().map_or(0, |c| c.base.artists);
        let mut double: Option<u64> = None;
        let mut open_props: Option<u64> = None;
        let mut ask_ai: Option<u64> = None;
        let mut preview_id: Option<u64> = None;
        let mut delete_sel = false;
        let mut tempo = false;
        let mut send = None;
        let nsel = self.w.lib.selected.len();
        let can = self.can_on_all(self.w.lib.selected.iter().copied(), |l| l.songs);
        let send_key = self.send_key();
        ui.horizontal(|ui| {
            title(ui, t!("Chansons"));
            small_label(ui, &tf!("{} titres  ·  {} interprètes", self.db.songs.len(), artists));
            ui.add_space(8.0);
            self.library_menus(ui);
            right(ui, |ui| {
                if Self::close_controls(ui, &mut self.w.lib.close_after) {
                    self.close_view();
                }
                if !self.w.lib.import_status.is_empty() {
                    // Le message prend la place qui reste entre les menus et les boutons.
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&self.w.lib.import_status).font(reg(11.5)).color(ACCENT_TEXT())).truncate());
                    });
                }
            });
        });
        ui.horizontal(|ui| {
            send = self.send_buttons(ui, nsel);
            if action(ui, Look::Ghost, G_PROPS, t!("Propriétés"), nsel > 0) {
                open_props = self.w.lib.selected.iter().next().copied();
            }
            if action(ui, Look::Ghost, G_CHECK, t!("Modifier la sélection"), can.edit.when(nsel > 0)) {
                self.w.lib.bulk = true;
            }
            let cuert_busy = self.w.cuert_rx.is_some();
            if btn(ui, Look::Neutral, if cuert_busy { t!("Arrêter CueRT") } else { t!("Récupérer CueRT") }, vec2(0.0, 34.0), if cuert_busy { true.into() } else { can.edit.when(nsel > 0) })
                .on_hover_text(if cuert_busy { t!("Arrêter la recherche : les points déjà reçus restent") } else { t!("Récupérer les points de mix à partir de la base collaborative CueRT pour la sélection") })
                .clicked()
            {
                if cuert_busy {
                    self.stop_cuert();
                    return;
                }
                let selected: Vec<&Song> = self.db.songs.iter().filter(|s| self.w.lib.selected.contains(&s.id)).collect();
                let existing = selected.iter().filter(|s| crate::cuert::has_mix_points(&s.marks, s.points, s.duration)).count();
                let label = (selected.len() == 1).then(|| {
                    let s = selected[0];
                    if s.artist.is_empty() { s.title.clone() } else { format!("{} - {}", s.artist, s.title) }
                });
                let queries: Vec<crate::cuert::CueQuery> = selected.into_iter().map(|s| crate::cuert::CueQuery::from_song(s, false)).collect();
                self.request_cuert(queries, existing, label);
            }
            small_label(ui, &tf!("{} sélectionnée(s)", nsel));
        });
        if let Some(at) = self.w.library_insert_at {
            if self.w.library_bed {
                self.bed_note(ui, at);
            } else if self.w.library_over {
                self.over_note(ui, at);
            } else if self.w.library_replace {
                self.swap_note(ui, at);
            } else {
                small_label(ui, &tf!("{G_INSERT}  Double-cliquez sur une chanson pour l'insérer à la position {}.", at + 1));
            }
        }
        if let Some(mut r) = self.w.lib.recent.take() {
            let count = |ids: &HashSet<u64>| self.db.songs.iter().filter(|s| ids.contains(&s.id)).count();
            let (n, show) = ((count(&r.fresh), count(&r.known)), r.show);
            let all = crate::dupes_ui::recent_banner(ui, &mut r, n);
            if all || r.show != show {
                self.w.lib.last_clicked = None;
                self.w.lib.selected.clear();
            }
            self.w.lib.recent = (!all).then_some(r);
        }
        let rot = self.library_rotation();
        if let Some(r) = &rot {
            r.legend(ui, self.w.lib.exclude_recent);
        }
        let red = |id: u64| rot.as_ref().is_some_and(|r| r.has(id));
        let hide = self.w.lib.exclude_recent;
        if hide {
            // Une chanson qui vient d'être mise dans la liste disparaît : elle ne doit pas rester choisie sans être vue.
            self.w.lib.selected.retain(|id| !red(*id));
        }
        ui.add_space(4.0);

        // Filtrage et tri, gardés d'une image à l'autre.
        // Le rapport de rotation change avec la playlist, et avec lui les chansons écartées.
        let report = rot.as_ref().filter(|_| hide).map_or(0, |r| std::rc::Rc::as_ptr(r) as u64);
        let key = self.w.lib.key(self.db.songs.len()) ^ report;
        let fresh = |c: &LibRows| c.key == key && c.at.elapsed().as_millis() < 500;
        let cache = match self.w.lib.cache.take() {
            Some(c) if fresh(&c) => c,
            old => {
                let new = LibRows::new(&self.db, &self.w.lib, key, &red, old.as_deref());
                // Ce qu'un filtre cache n'est plus sélectionné : rien ne se modifie ni ne se supprime sans être vu.
                if !self.w.lib.selected.is_empty() {
                    let seen: HashSet<u64> = new.ids.iter().copied().collect();
                    self.w.lib.selected.retain(|id| seen.contains(id));
                }
                std::sync::Arc::new(new)
            }
        };
        self.w.lib.cache = Some(cache.clone());
        let (rows, row_ids) = (&cache.rows, &cache.ids);

        if !row_ids.is_empty()
            && !ui.ctx().wants_keyboard_input()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
        {
            self.w.lib.selected = row_ids.iter().copied().collect();
        }

        let clicked_letter = &mut None;
        let area = ui.available_rect_before_wrap();
        let side = if area.width() > 1200.0 { 264.0 } else { 236.0 };
        let list = area.with_max_x(area.right() - side - 12.0);
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("lib_list").max_rect(list), |ui| {
            let w = list.width() - 14.0;
            // Les colonnes secondaires s'effacent quand la place manque ; tout reste dans la fiche.
            let full = w > 1240.0;
            let mut spec: Vec<f32> = if full {
                vec![30.0, -1.6, -1.9, 80.0, 150.0, 52.0, 48.0, 48.0, 62.0, 58.0, 60.0, 58.0, 56.0, 60.0, 82.0, 82.0]
            } else if w > 960.0 {
                vec![30.0, -1.5, -1.7, 0.01, 115.0, 48.0, 44.0, 44.0, 54.0, 54.0, 0.01, 54.0, 52.0, 54.0, 78.0, 78.0]
            } else {
                vec![30.0, -1.5, -1.7, 0.01, 110.0, 44.0, 0.01, 0.01, 0.01, 0.01, 0.01, 0.01, 52.0, 0.01, 78.0, 78.0]
            };
            let spare = [0.0, 0.0, 0.0, 66.0, 110.0, 44.0, 44.0, 44.0, 54.0, 54.0, 54.0, 54.0, 52.0, 54.0, 78.0, 78.0];
            crate::columns::apply(ui, &SONG_COLS, &mut spec, &spare, self.db.settings.song_columns.as_ref());
            let widths = col_widths(&spec, w);
            let titles = ["", t!("Interprète"), t!("Titre"), t!("Langue"), t!("Styles"), t!("^Année"), "^BPM", t!("^Appr."), t!("^Priorité"), t!("^Intro"), t!("^Refrain"), t!("^Outro"), t!("^Durée"), t!("^Lectures"), t!("^Ajoutée le"), t!("^Diffusée le")];
            let titles: Vec<&str> = titles.iter().zip(&widths).map(|(t, w)| if *w < 1.0 { "" } else { *t }).collect();
            let sort_map = [0, 0, 1, 3, 4, 6, 17, 7, 8, 9, 10, 11, 12, 14, 15, 16];
            let shown = (1..16).find(|c| sort_map[*c] == self.w.lib.sort).unwrap_or(1);
            if let Some(c) = header_row(ui, &titles, &widths, Some((shown, self.w.lib.asc))) {
                let s = sort_map[c];
                if self.w.lib.sort == s {
                    self.w.lib.asc = !self.w.lib.asc;
                } else {
                    self.w.lib.sort = s;
                    // Une date se lit de la plus récente à la plus ancienne.
                    self.w.lib.asc = !(15..=16).contains(&s);
                }
            }
            let h = ui.available_height() - 38.0;
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().id_salt("libgrid").max_height(h).auto_shrink([false, false]).show_rows(ui, ROW_H, rows.len(), |ui, range| {
                for i in range {
                    // Chanson supprimée ou déplacée depuis le dernier tri : la ligne revient à la prochaine image.
                    let Some(s) = self.db.songs.get(rows[i]).filter(|s| s.id == row_ids[i]) else {
                        self.w.lib.cache = None;
                        ui.allocate_space(vec2(w, ROW_H));
                        continue;
                    };
                    let sel = self.w.lib.selected.contains(&s.id);
                    // Une chanson inactive est grisée ; trop proche d'un autre passage, elle est en rouge.
                    let c = |c: Color32| if s.enabled { c } else { FAINT() };
                    let near = red(s.id);
                    let name = |col: Color32| if near { crate::clash::RED() } else { c(col) };
                    let year = if s.year > 0 { s.year.to_string() } else { String::new() };
                    let styles_str = [s.genre.as_str(), s.style.as_str(), s.genre3.as_str()]
                        .into_iter()
                        .filter(|x| !x.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let m = &s.marks;
                    let cells = [
                        Cell::icon((widgets::glyph(Icon::Note), name(K_SONG()))),
                        Cell::new(s.artist.to_uppercase()).bold().fg(name(TEXT())),
                        Cell::new(s.title.clone()).fg(name(SOFT())).star(s.hitlist),
                        Cell::new(s.language.clone()).fg(c(MUTED())),
                        Cell::new(styles_str).fg(c(MUTED())),
                        Cell::num(year).fg(c(MUTED())).center(),
                        Cell::num(if s.bpm > 0.0 { format!("{:.0}", s.bpm) } else { String::new() }).fg(c(MUTED())).center(),
                        Cell::num(s.rating.to_string()).fg(c(ACCENT_TEXT())).center(),
                        Cell::num(s.weight.to_string()).fg(c(K_AUDIO())).center(),
                        Cell::voice(m.intro_shown(), INTRO()),
                        Cell::num(dur(m.refrain_len())).fg(c(MUTED())).center(),
                        Cell::voice(m.outro_shown(), OUTRO()),
                        Cell::num(dur(m.end - m.start)).fg(c(TEXT())).center(),
                        Cell::num(s.plays.to_string()).fg(c(if s.plays > 0 { SOFT() } else { MUTED() })).center(),
                        Cell::num(day(s.added)).fg(c(MUTED())).center(),
                        Cell::num(day(s.last_play)).fg(c(SOFT())).center(),
                    ];
                    let mut resp = grid_row(ui, &cells, &widths, sel, ui.id().with(("song", s.id)));
                    if let Some(r) = rot.as_ref().filter(|_| near) {
                        resp = resp.on_hover_ui_at_pointer(|ui| r.tip(ui, s.id));
                    }

                    if resp.clicked() {
                        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
                        if shift {
                            if let Some(a) = self.w.lib.last_clicked {
                                self.w.lib.selected.extend(shown_between(row_ids, a, s.id));
                            }
                        } else if ctrl {
                            if !self.w.lib.selected.remove(&s.id) {
                                self.w.lib.selected.insert(s.id);
                            }
                        } else {
                            self.w.lib.selected.clear();
                            self.w.lib.selected.insert(s.id);
                        }
                        self.w.lib.last_clicked = Some(s.id);
                    }
                    if widgets::double_click(ui, &resp) {
                        double = Some(s.id);
                    }
                    resp.context_menu(|ui| {
                        compact_menu(ui, 210.0);
                        if !self.w.lib.selected.contains(&s.id) {
                            self.w.lib.selected.clear();
                            self.w.lib.selected.insert(s.id);
                            self.w.lib.last_clicked = Some(s.id);
                        }
                        let cnt = self.w.lib.selected.len();
                        let sfx = if cnt > 1 { format!(" ({cnt})") } else { String::new() };
                        if let Some(how) = send_menu(ui, cnt, send_key) {
                            send = Some(how);
                        }
                        ui.separator();
                        if menu_row(ui, tinted(Icon::Headphones), t!("Pré-écouter"), true) {
                            preview_id = Some(s.id);
                            ui.close_menu();
                        }
                        if menu_row(ui, tinted(Icon::Props), t!("Propriétés"), true) {
                            open_props = Some(s.id);
                            ui.close_menu();
                        }
                        if menu_row(ui, (crate::ai_ui::G_AI, ACCENT_TEXT()), t!("Recherche IA"), cnt == 1 && self.db.settings.ai.ready()) {
                            ask_ai = Some(s.id);
                            ui.close_menu();
                        }
                        if menu_row(ui, (G_WAND, ACCENT_TEXT()), &tf!("Calculer le BPM{sfx}"), can.edit) {
                            tempo = true;
                            ui.close_menu();
                        }
                        ui.separator();
                        if menu_row(ui, (G_TRASH, BAD()), &tf!("Supprimer{sfx}"), can.delete) {
                            delete_sel = true;
                            ui.close_menu();
                        }
                    });
                }
            });
            // Barre alphabétique.
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let bw = ((w - 27.0 * 2.0) / 28.0).floor();
                for c in std::iter::once(None).chain(('A'..='Z').chain(['#']).map(Some)) {
                    let (r, resp) = ui.allocate_exact_size(vec2(bw, 26.0), Sense::click());
                    let sel = self.w.lib.letter == c;
                    ui.painter().rect_filled(r, 5.0, if sel { ACCENT() } else if resp.hovered() { RAISED_HOVER() } else { CARD() });
                    center(ui.painter(), r, &c.map(|c| c.to_string()).unwrap_or("*".into()), bold(11.5), if sel { ON_ACCENT() } else { SOFT() });
                    if resp.clicked() {
                        *clicked_letter = Some(c);
                    }
                    if c == Some('#') {
                        resp.on_hover_text(t!("Autres : chiffres, japonais, cyrillique..."));
                    }
                }
            });
        });
        if let Some(c) = clicked_letter {
            self.w.lib.letter = *c;
        }

        // Panneau des filtres.
        let panel = area.with_min_x(area.right() - side);
        ui.painter().rect_filled(panel, 10.0, PANEL());
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("lib_side").max_rect(panel.shrink(14.0)), |ui| {
            egui::ScrollArea::vertical().id_salt("lib_side").auto_shrink([false, false]).show(ui, |ui| {
                let w = side - 40.0;
                let half = (w - 10.0) / 2.0;
                let f = &mut self.w.lib;
                ui.horizontal(|ui| {
                    heading(ui, t!("Filtres"));
                    right(ui, |ui| {
                        ui.label(RichText::new(tf!("{} résultat(s)", rows.len())).font(bold(12.0)).color(ACCENT_TEXT()));
                    });
                });
                form(ui, t!("Interprète"), |ui| field(ui, &mut f.artist, w, "", false));
                form(ui, t!("Titre"), |ui| field(ui, &mut f.title, w, "", false));
                form(ui, t!("Recherche étendue"), |ui| field(ui, &mut f.extended, w, t!("Album, commentaire, fichier..."), false));
                let pair = |ui: &mut Ui, a: (&str, &str, &mut String, Vec<String>), b: (&str, &str, &mut String, Vec<String>)| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        for (label, id, v, opts) in [a, b] {
                            form(ui, label, |ui| combo_str(ui, id, v, &opts, half));
                        }
                    });
                };
                pair(ui, (t!("Style"), "fgen", &mut f.genre, cache.base.styles.clone()), (t!("Langue"), "flang", &mut f.language, cache.base.langs.clone()));
                form(ui, t!("Année"), |ui| {
                    ui.horizontal(|ui| {
                        year_edit(ui, &mut f.year_from, 64.0);
                        ui.label(t!("plage|à"));
                        year_edit(ui, &mut f.year_to, 64.0);
                    });
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    form(ui, t!("Appréciation"), |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.add_sized(vec2(42.0, 28.0), egui::DragValue::new(&mut f.rating_from).range(1..=10));
                            ui.label(t!("plage|à"));
                            ui.add_sized(vec2(42.0, 28.0), egui::DragValue::new(&mut f.rating_to).range(1..=10));
                        });
                    });
                    form(ui, t!("Priorité min."), |ui| ui.add_sized(vec2(56.0, 28.0), egui::DragValue::new(&mut f.weight_min).range(0..=10)));
                });
                check(ui, &mut f.hitlist, t!("Rotation Hits"));
                if check(ui, &mut f.exclude_recent, t!("Exclure les chansons récemment diffusées, inactives ou en conflit de rotation")).changed() {
                    f.last_clicked = None;
                }
                if btn(ui, Look::Neutral, t!("Annuler la recherche"), vec2(w, 32.0), true).clicked() {
                    f.clear_filters();
                }
            });
        });

        let close_after = self.w.lib.close_after;
        if let Some(how) = send {
            let ids = in_order(&row_ids, self.db.songs.iter().map(|s| s.id), |id| self.w.lib.selected.contains(&id));
            let items = self.song_items(&ids);
            self.send_items(items, how, close_after);
        } else if let Some(id) = double {
            let items = self.song_items(&[id]);
            self.send_items(items, self.double_click_send(), close_after);
        }
        if tempo {
            let sel = &self.w.lib.selected;
            self.tempo.ask(self.db.songs.iter().filter(|s| sel.contains(&s.id)));
        }
        if delete_sel {
            let sel: Vec<u64> = self.w.lib.selected.iter().copied().collect();
            if !sel.is_empty() {
                self.w.lib.confirm_delete = sel;
            }
        }
        if let Some(id) = preview_id {
            self.open_listed_song(id, true);
        }
        if let Some(id) = ask_ai {
            self.ai_song(self.ai_facts(Some(id), ""), false, true, true);
        }
        if let Some(id) = open_props {
            self.open_listed_song(id, false);
        }
    }

    /// Fiche ouverte depuis la vue Chansons ; `play` lance aussitôt l'écoute. « Précédent » et « suivant » y suivent la
    /// liste affichée, avec ses filtres et son tri.
    fn open_listed_song(&mut self, id: u64, play: bool) {
        if play {
            self.preview_song(id);
        } else {
            self.open_song_props(id);
        }
        if let (Some(ps), Some(c)) = (&mut self.w.props, &self.w.lib.cache) {
            ps.follow_list(c.key, &c.ids);
        }
    }

    pub fn confirm_delete_songs_window(&mut self, ctx: &egui::Context) {
        if self.w.lib.confirm_delete.is_empty() {
            return;
        }
        let n = self.w.lib.confirm_delete.len();
        let single_label = if n == 1 {
            let id = self.w.lib.confirm_delete[0];
            self.db.songs.iter().find(|s| s.id == id).map(|s| {
                if s.artist.is_empty() {
                    s.title.clone()
                } else {
                    format!("{} - {}", s.artist, s.title)
                }
            })
        } else {
            None
        };
        let mut open = true;
        let mut cancel = false;
        let mut confirm = false;
        dialog(t!("Supprimer des chansons"), vec2(440.0, 180.0))
            .id(egui::Id::new("confirm_delete_songs_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(408.0);
                let msg = match &single_label {
                    Some(name) => tf!("Voulez-vous vraiment supprimer « {name} » de la base de données ? Les fichiers audio ne seront pas supprimés du disque."),
                    None => tf!("Voulez-vous vraiment supprimer {n} chanson(s) de la base de données ? Les fichiers audio ne seront pas supprimés du disque."),
                };
                note(ui, &msg);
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
        let may = self.can_on_all(self.w.lib.confirm_delete.iter().copied(), |l| l.songs).delete;
        if confirm && self.lock_says(may) {
            let del: HashSet<u64> = self.w.lib.confirm_delete.drain(..).collect();
            let removed = del.len();
            self.db.songs.retain(|s| !del.contains(&s.id));
            self.w.lib.selected.retain(|id| !del.contains(id));
            self.status = tf!("{removed} chanson(s) supprimée(s) de la base");
            self.save();
        } else if confirm || cancel || !open {
            self.w.lib.confirm_delete.clear();
        }
    }

    pub fn confirm_cuert_window(&mut self, ctx: &egui::Context) {
        let Some(dlg) = self.w.confirm_cuert.take() else { return };
        match crate::dupes_ui::cuert_dialog(ctx, dlg.queries.len(), dlg.existing, dlg.label.as_deref()) {
            None => self.w.confirm_cuert = Some(dlg),
            Some(true) => self.start_cuert(dlg.queries),
            Some(false) => {}
        }
    }

    pub fn bulk_edit_window(&mut self, ctx: &egui::Context) {
        if !self.w.lib.bulk {
            return;
        }
        let mut open = true;
        let st = self.db.settings.clone();
        let dyn_styles = all_styles(&self.db);
        let dyn_langs = all_languages(&self.db);
        let mut apply = false;
        // La fenêtre prend la hauteur de l'écran : les restrictions, en bas, se voient tout de suite.
        let h = (ctx.screen_rect().height() - 300.0).clamp(430.0, 640.0);
        dialog(t!("Modifier la sélection"), vec2(520.0, h + 130.0)).open(&mut open).show(ctx, |ui| {
            let b = &mut self.w.lib;
            ui.set_width(488.0);
            note(ui, &tf!("{} chanson(s) sélectionnée(s). Seuls les champs cochés seront appliqués.", b.selected.len()));
            ui.add_space(4.0);
            egui::ScrollArea::vertical().id_salt("bulk_scroll").max_height(h).auto_shrink([false, true]).show(ui, |ui| {
                egui::Grid::new("bulk").num_columns(2).min_col_width(160.0).spacing(vec2(16.0, 8.0)).show(ui, |ui| {
                    check(ui, &mut b.bulk_apply[1], t!("Style 1"));
                    let was = b.bulk_genre.clone();
                    editable_combo(ui, "bg", &mut b.bulk_genre, &dyn_styles, 270.0);
                    b.bulk_apply[1] |= b.bulk_genre != was;
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[2], t!("Style 2"));
                    let was = b.bulk_style.clone();
                    editable_combo(ui, "bs2", &mut b.bulk_style, &dyn_styles, 270.0);
                    b.bulk_apply[2] |= b.bulk_style != was;
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[6], t!("Style 3"));
                    let was = b.bulk_genre3.clone();
                    editable_combo(ui, "bs3", &mut b.bulk_genre3, &dyn_styles, 270.0);
                    b.bulk_apply[6] |= b.bulk_genre3 != was;
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[3], t!("Langue"));
                    let was = b.bulk_language.clone();
                    editable_combo(ui, "bl", &mut b.bulk_language, &dyn_langs, 270.0);
                    b.bulk_apply[3] |= b.bulk_language != was;
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[4], t!("Appréciation"));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let star = 22.0;
                        for v in 1..=10u8 {
                            let (r, resp) = ui.allocate_exact_size(vec2(star, 24.0), Sense::click());
                            let c = if v <= b.bulk_rating { ACCENT_TEXT() } else if resp.hovered() { MUTED() } else { RAISED_HOVER() };
                            ui.painter().text(r.center(), Align2::CENTER_CENTER, G_STAR, icons(17.0), c);
                            if resp.clicked() {
                                b.bulk_rating = v;
                                b.bulk_apply[4] = true;
                            }
                        }
                        ui.add_space(6.0);
                        ui.label(RichText::new(format!("{}/10", b.bulk_rating)).font(mono(12.0)).color(TEXT()));
                    });
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[5], t!("Priorité (0-10)"));
                    ui.spacing_mut().slider_width = 210.0;
                    if ui.add(egui::Slider::new(&mut b.bulk_weight, 0..=10)).changed() {
                        b.bulk_apply[5] = true;
                    }
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[7], t!("Rotation Hits"));
                    ui.horizontal(|ui| {
                        if check(ui, &mut b.bulk_hitlist, t!("Dans la Rotation Hits")).changed() {
                            b.bulk_apply[7] = true;
                        }
                        if b.bulk_hitlist {
                            let mut days = if b.bulk_hit_days > 0 { b.bulk_hit_days } else { st.hit_rotation_days.max(1) };
                            if ui.add(egui::DragValue::new(&mut days).range(1..=365).suffix(t!(" j"))).changed() {
                                b.bulk_hit_days = days;
                                b.bulk_apply[7] = true;
                            }
                        }
                    });
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[8], t!("Statut"));
                    if check(ui, &mut b.bulk_enabled, t!("Active (diffusable)")).changed() {
                        b.bulk_apply[8] = true;
                    }
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[9], t!("Année"));
                    let was = b.bulk_year;
                    year_edit(ui, &mut b.bulk_year, 80.0);
                    b.bulk_apply[9] |= b.bulk_year != was;
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[10], "BPM");
                    let was = b.bulk_bpm;
                    bpm_edit(ui, &mut b.bulk_bpm, 80.0);
                    b.bulk_apply[10] |= b.bulk_bpm != was;
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[11], t!("Fade out"));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().slider_width = 140.0;
                        if ui.add(egui::Slider::new(&mut b.bulk_fade_out, 0.0..=15.0).step_by(0.1).suffix(" s")).changed() {
                            b.bulk_apply[11] = true;
                        }
                        if btn(ui, Look::Ghost, t!("Prédéfini"), vec2(0.0, 26.0), true).clicked() {
                            b.bulk_fade_out = st.default_fade;
                            b.bulk_apply[11] = true;
                        }
                    });
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[12], t!("Actif depuis"));
                    let was = b.bulk_active_from.clone();
                    date_edit(ui, "bulk_from", &mut b.bulk_active_from, 140.0, t!("AAAA-MM-JJ"));
                    b.bulk_apply[12] |= b.bulk_active_from != was;
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[13], t!("Expiration"));
                    let was = b.bulk_expiration.clone();
                    date_edit(ui, "bulk_until", &mut b.bulk_expiration, 140.0, t!("Jamais"));
                    b.bulk_apply[13] |= b.bulk_expiration != was;
                    ui.end_row();
                    check(ui, &mut b.bulk_apply[0], t!("Commentaire"));
                    let was = b.bulk_comment.clone();
                    field(ui, &mut b.bulk_comment, 270.0, "", false);
                    b.bulk_apply[0] |= b.bulk_comment != was;
                    ui.end_row();
                });
                ui.add_space(8.0);
                heading(ui, t!("Restrictions de diffusion"));
                b.bulk_when.edit(ui, 456.0);
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if btn(ui, Look::Ghost, t!("Tout décocher"), vec2(0.0, 34.0), true).clicked() {
                    b.bulk_apply = [false; 14];
                    b.bulk_when.on = [false; 3];
                }
                right(ui, |ui| {
                    let any = b.bulk_apply.contains(&true) || b.bulk_when.on.contains(&true);
                    apply = btn(ui, Look::Primary, t!("Appliquer les modifications"), vec2(230.0, 34.0), any).clicked();
                });
            });
        });

        let may = self.can_on_all(self.w.lib.selected.iter().copied(), |l| l.songs).edit;
        if apply && self.lock_says(may) {
            let b = &self.w.lib;
            let default_hit_days = st.hit_rotation_days.max(1);
            let mut count = 0usize;
            let mut faded = vec![];
            for s in self.db.songs.iter_mut().filter(|s| b.selected.contains(&s.id)) {
                if b.bulk_apply[0] {
                    s.comment = b.bulk_comment.clone();
                }
                if b.bulk_apply[1] {
                    s.genre = b.bulk_genre.clone();
                }
                if b.bulk_apply[2] {
                    s.style = b.bulk_style.clone();
                }
                if b.bulk_apply[6] {
                    s.genre3 = b.bulk_genre3.clone();
                }
                if b.bulk_apply[3] {
                    s.language = b.bulk_language.clone();
                }
                if b.bulk_apply[4] {
                    s.rating = b.bulk_rating;
                }
                if b.bulk_apply[5] {
                    s.weight = b.bulk_weight;
                }
                if b.bulk_apply[7] {
                    s.hitlist = b.bulk_hitlist;
                    if b.bulk_hitlist {
                        let days = if b.bulk_hit_days > 0 { b.bulk_hit_days } else { default_hit_days };
                        s.hit_days = days;
                        let until = crate::ntp::now().date_naive() + chrono::Duration::days(days as i64);
                        s.hit_until = until.format("%Y-%m-%d").to_string();
                    } else {
                        s.hit_until.clear();
                    }
                }
                if b.bulk_apply[8] {
                    s.enabled = b.bulk_enabled;
                }
                if b.bulk_apply[9] {
                    s.year = b.bulk_year;
                }
                if b.bulk_apply[10] {
                    s.bpm = b.bulk_bpm;
                }
                if b.bulk_apply[11] {
                    let old = s.clone();
                    s.fade_out = b.bulk_fade_out;
                    faded.push((old, s.clone()));
                }
                if b.bulk_apply[12] {
                    s.active_from = b.bulk_active_from.clone();
                }
                if b.bulk_apply[13] {
                    s.expiration = b.bulk_expiration.clone();
                }
                b.bulk_when.put(&mut s.months, &mut s.days, &mut s.hours);
                count += 1;
            }
            self.follow_songs(faded);
            self.w.lib.import_status = tf!("{count} chanson(s) modifiée(s)");
            self.w.lib.bulk = false;
            self.save();
        }
        if !open {
            self.w.lib.bulk = false;
        }
    }

    pub fn csv_import_window(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.w.lib.csv_import.take() else { return };
        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;
        let can = self.can(|l| l.songs);
        let need = |m: crate::csv_io::CsvImportMode| match m {
            crate::csv_io::CsvImportMode::Merge => can.add.and(can.edit),
            crate::csv_io::CsvImportMode::Replace => can.add.and(can.edit).and(can.delete),
            crate::csv_io::CsvImportMode::Points => can.edit,
        };
        let add_jingles = self.can(|l| l.jingles).add;
        // Fichiers audio retrouvés dans le dossier choisi : l'import peut se faire.
        let mut found = None;
        if let Some(rx) = dlg.other.as_ref().and_then(|o| o.finding.as_ref()) {
            match rx.try_recv() {
                Ok(l) => found = Some(l),
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(200)),
                Err(_) => found = Some(vec![]),
            }
        }
        let finding = found.is_none() && dlg.other.as_ref().is_some_and(|o| o.finding.is_some());
        let title = tf!("Importer — {}", dlg.source.label());
        dialog(&title, vec2(520.0, 320.0))
            .id(egui::Id::new("csv_import_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(488.0);
                small_label(ui, &dlg.path);
                ui.add_space(4.0);
                note(ui, &tf!("{} chanson(s) détectée(s) dans le fichier. Base actuelle : {} chanson(s).", dlg.songs.len(), self.db.songs.len()));
                ui.add_space(10.0);
                heading(ui, t!("Mode d'importation"));
                ui.radio_value(
                    &mut dlg.mode,
                    crate::csv_io::CsvImportMode::Merge,
                    t!("Ajouter / mettre à jour (fusionner les modifications)"),
                );
                ui.radio_value(
                    &mut dlg.mode,
                    crate::csv_io::CsvImportMode::Replace,
                    t!("Remplacer complètement la base de données"),
                );
                let from_mb = dlg.source == crate::csv_io::CsvImportSource::MbStudio;
                if from_mb || dlg.exact > 0 {
                    ui.radio_value(&mut dlg.mode, crate::csv_io::CsvImportMode::Points, t!("Corriger seulement les points de mix des chansons déjà présentes"));
                }
                if dlg.mode == crate::csv_io::CsvImportMode::Replace {
                    ui.add_space(2.0);
                    ui.label(RichText::new(t!("Attention : toutes les chansons actuelles seront supprimées avant l'import.")).font(reg(11.5)).color(BAD()));
                }
                if dlg.whole && dlg.mode == crate::csv_io::CsvImportMode::Merge {
                    ui.add_space(2.0);
                    note(ui, t!("Ce fichier vient de RT One, avec toutes ses colonnes : une case vidée dans le tableur (style, commentaire, expiration...) sera vidée ici aussi."));
                }
                if from_mb {
                    ui.add_space(10.0);
                    heading(ui, t!("Points de mix"));
                    note(ui, t!("Le CSV arrondit les points à la seconde. Les points exacts sont dans la base de MB Studio, MBSongs.dat."));
                    ui.horizontal(|ui| {
                        let mut p = dlg.mb.as_ref().map(|b| b.path.to_string_lossy().to_string()).unwrap_or_default();
                        ui.add_enabled_ui(false, |ui| field(ui, &mut p, 360.0, t!("MBSongs.dat introuvable : choisissez-le"), false));
                        let go = btn(ui, Look::Neutral, t!("Choisir..."), vec2(110.0, 28.0), true).clicked();
                        if let Some(f) = crate::pick::new("mb_dat").add_filter(t!("Base MB Studio"), &["dat"]).file(go) {
                            match crate::mbsongs::MbBase::open(&f) {
                                Ok(b) => {
                                    dlg.exact = b.known(&dlg.rows);
                                    dlg.mb = Some(b);
                                    dlg.error.clear();
                                }
                                Err(e) => dlg.error = format!("{} : {e}", f.display()),
                            }
                        }
                    });
                    let left = dlg.rows.len() - dlg.exact;
                    let (t, c) = match (dlg.exact, left) {
                        (n, 0) => (tf!("Points exacts pour les {n} chansons."), OK()),
                        (n, l) => (tf!("Points exacts pour {n} chanson(s) ; arrondis à la seconde pour {l}."), if l * 20 > n { BAD() } else { OK() }),
                    };
                    ui.label(RichText::new(t).font(reg(11.5)).color(c));
                    if !dlg.error.is_empty() {
                        ui.label(RichText::new(&dlg.error).font(reg(11.5)).color(BAD()));
                    }
                    if dlg.mode != crate::csv_io::CsvImportMode::Replace {
                        check(ui, &mut dlg.keep, t!("Garder les points que j'ai déjà retouchés dans RT One"));
                    }
                }
                let points_only = dlg.mode == crate::csv_io::CsvImportMode::Points;
                if let Some(o) = &mut dlg.other {
                    let all = dlg.songs.len();
                    if all > 0 {
                        ui.add_space(10.0);
                        heading(ui, t!("Points de mix"));
                        note(ui, &tf!("Points donnés par ce fichier : {} chanson(s) sur {all}. RT One calcule ceux des autres.", dlg.exact));
                        if dlg.exact > 0 && dlg.mode != crate::csv_io::CsvImportMode::Replace {
                            check(ui, &mut dlg.keep, t!("Garder les points des chansons qui en ont déjà dans RT One"));
                        }
                    }
                    if !points_only {
                        let n = o.jingles.len();
                        if n > 0 || o.ads + o.others > 0 {
                            ui.add_space(10.0);
                            heading(ui, t!("Autres fichiers"));
                        }
                        if n > 0 {
                            ui.add_enabled_ui(add_jingles.0, |ui| check(ui, &mut o.with_jingles, &tf!("Ajouter aussi les jingles à l'Habillage ({n})")));
                        }
                        if o.ads + o.others > 0 {
                            note(ui, &tf!("Laissés de côté : {} publicité(s), {} autre(s) (voix, flux, infos...).", o.ads, o.others));
                        }
                        ui.add_space(10.0);
                        heading(ui, t!("Fichiers audio"));
                        let away = all + n - o.present;
                        if away > 0 {
                            note(ui, &tf!("{away} fichier(s) ne sont pas à l'endroit indiqué par la base. Choisissez le dossier qui les contient : RT One les y cherche par leur nom, sous-dossiers compris."));
                        } else {
                            note(ui, t!("Tous les fichiers sont à l'endroit indiqué par la base."));
                        }
                    }
                }
                if (from_mb || dlg.other.is_some()) && !points_only {
                    ui.add_space(10.0);
                    form(ui, t!("Dossier des fichiers audio (optionnel)"), |ui| {
                        ui.horizontal(|ui| {
                            field(ui, &mut dlg.base_folder, 360.0, if from_mb { t!("Laisser vide pour garder les noms seuls") } else { t!("Laisser vide pour garder ces emplacements") }, false);
                            let go = btn(ui, Look::Neutral, t!("Parcourir..."), vec2(110.0, 28.0), true).clicked();
                            if let Some(dir) = crate::pick::new("csv_base").folder(go) {
                                dlg.base_folder = dir.to_string_lossy().to_string();
                            }
                        });
                    });
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if btn(ui, Look::Ghost, t!("Annuler"), vec2(100.0, 34.0), true).clicked() {
                        cancel = true;
                    }
                    right(ui, |ui| {
                        let lbl = if dlg.mode == crate::csv_io::CsvImportMode::Replace {
                            t!("Remplacer la base")
                        } else if dlg.mode == crate::csv_io::CsvImportMode::Points {
                            t!("Corriger les points")
                        } else {
                            t!("Importer et fusionner")
                        };
                        let jingles = dlg.other.as_ref().is_some_and(|o| o.with_jingles && add_jingles.0 && !o.jingles.is_empty());
                        let ready = !dlg.songs.is_empty() || (jingles && dlg.mode == crate::csv_io::CsvImportMode::Merge);
                        let look = if dlg.mode == crate::csv_io::CsvImportMode::Replace {
                            Look::Danger
                        } else {
                            Look::Primary
                        };
                        if btn(ui, look, lbl, vec2(180.0, 34.0), need(dlg.mode).when(!finding && ready)).clicked() {
                            confirm = true;
                        }
                        if finding {
                            small_label(ui, t!("Recherche des fichiers audio..."));
                        }
                    });
                });
            });

        // Le dossier donné se parcourt en tâche de fond : un disque réseau peut mettre longtemps à répondre.
        if let Some(o) = dlg.other.as_mut().filter(|_| confirm && dlg.mode != crate::csv_io::CsvImportMode::Points && !dlg.base_folder.trim().is_empty()) {
            let paths: Vec<String> = dlg.songs.iter().map(|s| s.path.clone()).chain(o.jingles.iter().map(|j| j.path.clone())).collect();
            let base = std::path::PathBuf::from(dlg.base_folder.trim());
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(crate::other_db::relocate(&paths, &base));
            });
            o.finding = Some(rx);
            confirm = false;
        }
        if let (Some(l), Some(o)) = (found, dlg.other.as_mut()) {
            let paths = dlg.songs.iter_mut().map(|s| &mut s.path).chain(o.jingles.iter_mut().map(|j| &mut j.path));
            paths.zip(l).for_each(|(p, new)| if let Some(new) = new { *p = new });
            o.finding = None;
            confirm = open && !cancel;
        }
        if confirm && self.lock_says(need(dlg.mode)) {
            for (s, r) in dlg.songs.iter_mut().zip(&dlg.rows) {
                crate::mbsongs::place(s, r, dlg.mb.as_ref());
            }
            // Si un dossier audio de base est fourni pour MB Studio, on préfixe les chemins relatifs.
            if dlg.source == crate::csv_io::CsvImportSource::MbStudio && !dlg.base_folder.trim().is_empty() {
                let base = std::path::Path::new(dlg.base_folder.trim());
                for s in &mut dlg.songs {
                    let p = s.path.trim();
                    if !p.is_empty() && !std::path::Path::new(p).is_absolute() && !p.contains(":\\") && !p.starts_with("\\\\") {
                        s.path = base.join(p).to_string_lossy().to_string();
                    }
                }
            }
            let (added, updated, kept) = crate::csv_io::apply_import(&mut self.db, dlg.songs, dlg.mode, dlg.source, dlg.keep, dlg.whole);
            self.w.lib.selected.clear();
            self.w.lib.import_status = match dlg.mode {
                crate::csv_io::CsvImportMode::Replace => tf!("Base remplacée : {added} chanson(s) importée(s)"),
                crate::csv_io::CsvImportMode::Merge => tf!("Import terminé : {added} ajoutée(s), {updated} mise(s) à jour"),
                crate::csv_io::CsvImportMode::Points => tf!("Points de mix corrigés sur {updated} chanson(s)"),
            };
            if kept > 0 {
                self.w.lib.import_status += &tf!(", points retouchés gardés sur {kept}");
            }
            if let Some(o) = dlg.other.filter(|o| o.with_jingles && add_jingles.0 && dlg.mode != crate::csv_io::CsvImportMode::Points) {
                let n = crate::csv_io::add_jingles(&mut self.db, o.jingles);
                if n > 0 {
                    self.w.lib.import_status += &tf!(", {n} jingle(s) ajouté(s) à l'Habillage");
                }
            }
            self.status = self.w.lib.import_status.clone();
            self.save();
        } else if !cancel && open {
            self.w.lib.csv_import = Some(dlg);
        }
    }

    pub fn run_integrity_check(&mut self) {
        let has_roots = !self.db.settings.music_folders.is_empty() || !self.db.settings.voice_folder.is_empty();
        if !self.folder_index_started && has_roots {
            self.refresh_folder_index();
            self.w.lib.import_status = t!("Indexation des dossiers lancée en arrière-plan… réessayez dans un instant.").into();
            return;
        }
        if self.folder_index_rx.is_some() {
            self.w.lib.import_status = t!("Indexation des dossiers en cours… réessayez dans quelques secondes.").into();
            return;
        }

        if self.relink.check(&self.db.songs, &self.folder_index) {
            self.w.lib.import_status = t!("Vérification des fichiers en cours…").into();
        }
    }

    /// Styles, langues, familles et groupes déjà employés : relus toutes les deux secondes, et non à chaque image.
    pub(crate) fn known_names(&mut self) -> std::rc::Rc<KnownNames> {
        if let Some((at, k)) = &self.w.known {
            if at.elapsed().as_secs() < 2 {
                return k.clone();
            }
        }
        let k = std::rc::Rc::new(KnownNames {
            styles: all_styles(&self.db),
            languages: all_languages(&self.db),
            families: crate::windows::dedup_ci(self.db.jingles.iter().map(|j| j.family.clone())),
            groups: crate::windows::dedup_ci(self.db.jingles.iter().map(|j| j.group.clone())),
        });
        self.w.known = Some((std::time::Instant::now(), k.clone()));
        k
    }

    /// Résultat de la vérification faite en arrière-plan.
    pub fn integrity_done(&mut self, found: Vec<crate::relink::Answer>) {
        let total = self.db.songs.len();
        // Verrouillé : la vérification signale les fichiers introuvables sans relier leurs chemins.
        let relink = self.can(|l| l.songs).edit.0;
        let mut relinked = 0usize;
        let mut missing_ids = Vec::new();
        let mut missing_sample = Vec::new();
        for a in found {
            // Fiche changée ou supprimée entre-temps : ce résultat ne la concerne plus.
            let Some(s) = self.db.songs.iter_mut().find(|s| s.id == a.id && s.path == a.path) else { continue };
            if let Some(p) = a.found.filter(|_| relink) {
                s.path = p;
                relinked += 1;
                continue;
            }
            missing_ids.push(s.id);
            if missing_sample.len() < 25 {
                missing_sample.push(match (s.path.trim().is_empty(), a.several) {
                    (true, _) => tf!("{} - {} (chemin vide)", s.artist, s.title),
                    (_, true) => tf!("{} - {} ({}) : plusieurs fichiers de ce nom, à choisir vous-même", s.artist, s.title, s.path),
                    _ => format!("{} - {} ({})", s.artist, s.title, s.path),
                });
            }
        }

        if relinked > 0 {
            self.save();
        }

        if missing_ids.is_empty() {
            self.w.lib.import_status = if relinked > 0 {
                tf!("Intégrité OK : 0 introuvable ({relinked} chemin(s) relié(s) automatiquement)")
            } else {
                tf!("Intégrité OK : les {total} fichier(s) sont présents.")
            };
        } else {
            self.w.lib.import_status = tf!("{} fichier(s) introuvable(s) sur {total}", missing_ids.len());
            self.w.lib.integrity_dialog = Some(IntegrityDialog {
                missing_ids,
                missing_sample,
                total,
                relinked,
            });
        }
    }

    pub fn integrity_window(&mut self, ctx: &egui::Context) {
        let Some(dlg) = self.w.lib.integrity_dialog.take() else { return };
        let may = self.can(|l| l.songs).delete;
        let mut open = true;
        let mut action: u8 = 0; // 0 = garder ouvert, 1 = laisser, 2 = ajouter dossier, 3 = supprimer
        dialog(t!("Vérification de l'intégrité de l'archive"), vec2(560.0, 420.0))
            .id(egui::Id::new("integrity_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(528.0);
                let n_miss = dlg.missing_ids.len();
                ui.label(
                    RichText::new(tf!("{n_miss} chanson(s) introuvable(s) sur {} dans la base.", dlg.total))
                        .font(bold(14.0))
                        .color(BAD()),
                );
                if dlg.relinked > 0 {
                    small_label(ui, &tf!("{} chemin(s) ont déjà été reliés automatiquement grâce à vos dossiers musicaux.", dlg.relinked));
                }
                ui.add_space(6.0);
                note(ui, t!("Aperçu des fichiers non trouvés dans les dossiers configurés :"));
                egui::Frame::none()
                    .fill(FIELD())
                    .rounding(6.0)
                    .inner_margin(egui::Margin::same(8.0))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("integrity_sample")
                            .max_height(210.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for line in &dlg.missing_sample {
                                    ui.add(egui::Label::new(RichText::new(line).font(reg(11.5)).color(SOFT())).truncate());
                                }
                                if n_miss > dlg.missing_sample.len() {
                                    small_label(ui, &tf!("… et {} autre(s)", n_miss - dlg.missing_sample.len()));
                                }
                            });
                    });
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if btn(ui, Look::Primary, t!("Ajouter un dossier..."), vec2(170.0, 34.0), true).clicked() {
                        action = 2;
                    }
                    if btn(ui, Look::Neutral, t!("Laisser / ne rien faire"), vec2(170.0, 34.0), true).clicked() {
                        action = 1;
                    }
                    right(ui, |ui| {
                        if btn(ui, Look::Danger, &tf!("Supprimer ({n_miss})"), vec2(160.0, 34.0), may).clicked() {
                            action = 3;
                        }
                    });
                });
            });

        match action {
            2 => {
                self.w.lib.integrity_dialog = Some(dlg);
                self.pick(crate::pick::new(crate::follow::PICK), crate::pick::Kind::Folder, |app, mut v| {
                    let Some(dir) = v.pop() else { return };
                    app.w.lib.integrity_dialog = None;
                    let s = dir.to_string_lossy().to_string();
                    let known = add_folder(&mut app.db.settings, &s, crate::ntp::now().timestamp());
                    app.folders_changed();
                    app.save();
                    app.w.lib.import_status = match known {
                        Some(root) => tf!("Dossier déjà compris dans « {root} » : rien à ajouter"),
                        None => t!("Dossier ajouté : indexation lancée. Relancez la vérification dans un instant.").into(),
                    };
                });
            }
            3 if self.lock_says(may) => {
                let miss_set: HashSet<u64> = dlg.missing_ids.into_iter().collect();
                let removed = miss_set.len();
                self.db.songs.retain(|s| !miss_set.contains(&s.id));
                self.w.lib.selected.retain(|id| !miss_set.contains(id));
                self.w.lib.import_status = tf!("{removed} chanson(s) introuvable(s) supprimée(s) de la base.");
                self.status = self.w.lib.import_status.clone();
                self.save();
            }
            1 => {}
            _ if open => {
                self.w.lib.integrity_dialog = Some(dlg);
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ Propriétés de la chanson / pré-écoute
    pub fn props_window(&mut self, ctx: &egui::Context) {
        let Some(mut ps) = self.w.props.take() else { return };
        let mut open = true;
        let mut save = false;
        let mut close = false;
        let mut navigate_to: Option<u64> = None;
        let mut save_now = false;
        let mut by_hand = false;
        // Un filtre ou un tri changé derrière la fiche ouverte compte aussi.
        if let Some(c) = self.w.lib.cache.as_ref().filter(|_| ps.nav_key.is_some()) {
            ps.follow_list(c.key, &c.ids);
        }
        // Ouverte depuis une liste : on reste parmi les lignes affichées à ce moment-là, dans leur ordre.
        let there = |id: u64| if ps.is_jingle { self.db.jingles.iter().any(|j| j.id == id) } else { self.db.songs.iter().any(|s| s.id == id) };
        let shown = crate::marks::near(&ps.nav, ps.song.id, there);
        let (nav_pos, nav_total, prev_id, next_id) = if let Some((at, total, prev, next)) = shown {
            (Some(at), total, prev, next)
        } else if ps.is_jingle {
            let idx = self.db.jingles.iter().position(|j| j.id == ps.song.id);
            let prev = idx.and_then(|i| i.checked_sub(1)).map(|i| self.db.jingles[i].id);
            let next = idx.and_then(|i| self.db.jingles.get(i + 1)).map(|j| j.id);
            (idx.map(|i| i + 1), self.db.jingles.len(), prev, next)
        } else {
            // Devant les derniers ajouts, on passe de l'un à l'autre.
            let recent = self.w.lib.recent.as_ref().filter(|r| r.has(ps.song.id));
            let ids: Vec<u64> = self.db.songs.iter().map(|s| s.id).filter(|id| recent.is_none_or(|r| r.has(*id))).collect();
            let idx = ids.iter().position(|id| *id == ps.song.id);
            let prev = idx.and_then(|i| i.checked_sub(1)).map(|i| ids[i]);
            let next = idx.and_then(|i| ids.get(i + 1)).copied();
            (idx.map(|i| i + 1), ids.len(), prev, next)
        };
        let can_edit = self.props_key(&ps);
        let st = self.db.settings.clone();
        let key = if ps.song.path.is_empty() { format!("#song{}", ps.song.id) } else { ps.song.path.clone() };
        let analysis = self.analyzer.get(&key, ps.song.marks.end.max(ps.song.duration).max(1.0));
        let file_dur = analysis.as_ref().map(|a| a.duration).unwrap_or(ps.song.duration).max(ps.song.marks.end).max(1.0);
        if ps.song.duration <= 0.0 {
            ps.song.duration = file_dur;
        }
        let pos = ps.preview.pos();
        // suivi / boucle : la pré-écoute continue jusqu'à la fin réelle du fichier (au-delà du point Next).
        if ps.preview.playing() && pos >= file_dur {
            if ps.follow == 2 {
                let s = ps.song.marks.start;
                ps.preview.play(&self.monitor, &ps.song.path.clone(), s);
            } else {
                ps.preview.stop();
            }
        }
        if ps.follow == 1 && ps.preview.playing() {
            let span = ps.zoom.1 - ps.zoom.0;
            if pos > ps.zoom.1 || pos < ps.zoom.0 {
                ps.zoom = ((pos - span * 0.1).max(0.0), (pos - span * 0.1).max(0.0) + span);
            }
        }
        // Tout tient sur une page : écoute et points de mix en haut, réglages en dessous.
        // La forme d'onde profite de la hauteur ; dans une petite fenêtre, seule la page défile.
        let known = self.known_names();
        let KnownNames { styles: dyn_styles, languages: dyn_langs, families: jingle_families, groups: jingle_groups } = &*known;
        let dlg_title = if ps.is_jingle {
            let name = if ps.song.artist.trim().is_empty() {
                ps.song.title.trim().to_string()
            } else {
                format!("{} — {}", ps.song.artist.trim(), ps.song.title.trim())
            };
            if ps.line.is_some() { tf!("RT One - Points de mix : {name}") } else { tf!("RT One - Jingle / Habillage : {name}") }
        } else {
            let name = if ps.song.artist.trim().is_empty() {
                ps.song.title.trim().to_string()
            } else {
                format!("{} - {}", ps.song.artist.trim(), ps.song.title.trim())
            };
            tf!("RT One - Chanson : {name}")
        };
        dialog(&dlg_title, vec2(1392.0, 880.0))
            .id(egui::Id::new("song_props"))
            .resizable(vec2(1046.0, 520.0))
            .standalone()
            .open(&mut open)
            .show(ctx, |ui| {
            by_hand = ui.input(|i| i.pointer.any_down() || i.pointer.any_released() || !i.events.is_empty());
            let w = ui.available_width().max(1000.0);
            let body_h = (ui.available_height() - 130.0).max(200.0);
            let wave_h = (body_h - 525.0).clamp(120.0, 420.0);
            // Bandeau : pochette, titre, compteur et lecture.
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
                crate::views::draw_cover(ui.painter(), r, Some(&ps.song.display()));
                let (tr, _) = ui.allocate_exact_size(vec2((w - 64.0 - 468.0).max(200.0), 64.0), Sense::hover());
                let line = |a: f32, b: f32| Rect::from_x_y_ranges(tr.x_range(), (tr.top() + a)..=(tr.top() + b));
                let header_title = if ps.is_jingle {
                    if ps.song.artist.is_empty() {
                        ps.song.title.to_uppercase()
                    } else {
                        format!("{} — {}", ps.song.artist, ps.song.title).to_uppercase()
                    }
                } else {
                    format!("{} - {}", ps.song.artist, ps.song.title).to_uppercase()
                };
                left(ui.painter(), line(0.0, 26.0), &header_title, bold(17.0), TEXT());
                left(ui.painter(), line(26.0, 45.0), &ps.song.file_name(), reg(12.0), SOFT());
                left(ui.painter(), line(45.0, 63.0), &format!("{}  ·  {:.2} s", ps.song.path, file_dur), reg(11.0), MUTED());
                right(ui, |ui| {
                    let path = ps.song.path.clone();
                    let next_tip = match nav_pos {
                        _ if !can_edit.0 => t!("Suivant").into(),
                        Some(p) => tf!("Sauver et passer au suivant ({p}/{nav_total})"),
                        None => t!("Sauver et passer au fichier suivant").into(),
                    };
                    let prev_tip = match nav_pos {
                        _ if !can_edit.0 => t!("Précédent").into(),
                        Some(p) => tf!("Sauver et passer au précédent ({p}/{nav_total})"),
                        None => t!("Sauver et passer au fichier précédent").into(),
                    };
                    if btn(ui, Look::Neutral, G_DOWN, vec2(36.0, 44.0), next_id.is_some()).on_hover_text(next_tip).clicked() {
                        save = true;
                        navigate_to = next_id;
                    }
                    if btn(ui, Look::Neutral, G_UP, vec2(36.0, 44.0), prev_id.is_some()).on_hover_text(prev_tip).clicked() {
                        save = true;
                        navigate_to = prev_id;
                    }
                    if btn(ui, Look::Neutral, G_STOP, vec2(44.0, 44.0), true).on_hover_text(t!("Arrêter")).clicked() {
                        ps.preview.stop();
                    }
                    let look = if ps.preview.playing() { Look::Neutral } else { Look::Primary };
                    if btn(ui, look, G_PLAY, vec2(44.0, 44.0), true).on_hover_text(t!("Écouter depuis la position actuelle")).clicked() {
                        ps.preview.play(&self.monitor, &path, pos);
                    }
                    let (r, _) = ui.allocate_exact_size(vec2(148.0, 44.0), Sense::hover());
                    ui.painter().rect_filled(r, 8.0, FIELD());
                    center(ui.painter(), r, &fmt_mmss_cent(pos), mono(20.0), if ps.preview.playing() { ACCENT_TEXT() } else { TEXT() });
                    check(ui, &mut ps.autoplay, t!("AutoPlay")).on_hover_text(t!("Lance l'écoute au passage d'un fichier à l'autre et au clic sur la forme d'onde"));
                });
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical().id_salt("props_page").max_height(body_h).auto_shrink([false, true]).show(ui, |ui| {
                // La barre de défilement garde sa place à droite.
                let w = w - 14.0;
                ui.set_width(w);
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                // ---------------- écoute et points de mix
                ui.horizontal(|ui| {
                    small_label(ui, t!("Pendant l'écoute"));
                    segmented(ui, &[(0usize, t!("Vue fixe")), (1, t!("Suivre l'audio")), (2, t!("Boucle"))], &mut ps.follow, 330.0, 3);
                    let help = if w >= 1300.0 {
                        t!("Clic : se placer  ·  Glisser un point : le déplacer  ·  Molette : zoom  ·  Clic droit : insérer un point")
                    } else {
                        t!("Glisser un point : le déplacer  ·  Molette : zoom  ·  Clic droit : insérer")
                    };
                    small_hint(ui, help);
                    right(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let span = ps.zoom.1 - ps.zoom.0;
                        if mini(ui, G_RIGHT, t!("Vers la droite")) {
                            ps.zoom.0 = (ps.zoom.0 + span / 4.0).min((file_dur - span).max(0.0));
                            ps.zoom.1 = ps.zoom.0 + span;
                        }
                        if mini(ui, G_LEFT, t!("Vers la gauche")) {
                            ps.zoom.0 = (ps.zoom.0 - span / 4.0).max(0.0);
                            ps.zoom.1 = ps.zoom.0 + span;
                        }
                        if mini(ui, G_ZOOM_OUT, t!("Zoom arrière")) {
                            let c = (ps.zoom.0 + ps.zoom.1) / 2.0;
                            let span = (span * 2.0).min(file_dur);
                            ps.zoom = ((c - span / 2.0).max(0.0), ((c - span / 2.0).max(0.0) + span).min(file_dur.max(span)));
                        }
                        if mini(ui, G_ZOOM_IN, t!("Zoom avant")) {
                            let c = pos.clamp(ps.zoom.0, ps.zoom.1);
                            let span = (span / 2.0).max(2.0);
                            ps.zoom = ((c - span / 2.0).max(0.0), (c - span / 2.0).max(0.0) + span);
                        }
                        if btn(ui, Look::Ghost, t!("Tout"), vec2(0.0, 26.0), true).clicked() {
                            ps.zoom = (0.0, file_dur);
                        }
                    });
                });
                if let Some(e) = &self.monitor.error {
                    ui.colored_label(BAD(), e);
                }
                let (wr, wresp) = ui.allocate_exact_size(vec2(w, wave_h), Sense::click_and_drag());
                let (z0, z1) = ps.zoom;
                // Zoom molette centré sur le curseur / défilement horizontal (Maj+molette)
                if wresp.hovered() {
                    let (scroll_delta, shift) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift));
                    let span = (z1 - z0).max(0.1);
                    if scroll_delta.x.abs() > 0.1 || (shift && scroll_delta.y.abs() > 0.1) {
                        let d = if scroll_delta.x.abs() > scroll_delta.y.abs() { -scroll_delta.x } else { -scroll_delta.y };
                        let shift_s = (d as f64 / wr.width().max(1.0) as f64) * span;
                        let nz0 = (z0 + shift_s).clamp(0.0, (file_dur - span).max(0.0));
                        ps.zoom = (nz0, (nz0 + span).min(file_dur.max(span)));
                    } else if scroll_delta.y.abs() > 0.1 {
                        if let Some(pt) = ui.input(|i| i.pointer.hover_pos()) {
                            let frac = ((pt.x - wr.left()) / wr.width().max(1.0)).clamp(0.0, 1.0) as f64;
                            let t_at_cur = z0 + frac * span;
                            let factor = if scroll_delta.y > 0.0 { 0.94 } else { 1.06 };
                            let new_span = (span * factor).clamp(2.0, file_dur.max(2.0));
                            let nz0 = (t_at_cur - frac * new_span).clamp(0.0, (file_dur - new_span).max(0.0));
                            ps.zoom = (nz0, (nz0 + new_span).min(file_dur.max(new_span)));
                        }
                    }
                    // La molette règle le zoom : elle ne doit pas aussi faire défiler la page.
                    ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
                }
                let p = ui.painter().with_clip_rect(wr.intersect(ui.clip_rect()));
                p.rect_filled(wr, 8.0, FIELD());
                let (z0, z1) = ps.zoom;
                let x_at = |t: f64| wr.left() + ((t - z0) / (z1 - z0).max(0.01)) as f32 * wr.width();
                let t_at = |x: f32| z0 + ((x - wr.left()) / wr.width()) as f64 * (z1 - z0);
                // Zones d'intro et d'outro sous la forme d'onde.
                let m = &ps.song.marks;
                if m.intro > m.start {
                    p.rect_filled(Rect::from_x_y_ranges(x_at(m.start)..=x_at(m.intro), wr.y_range()), 0.0, INTRO().0.gamma_multiply(0.6));
                }
                if m.outro > 0.0 && m.end > m.outro {
                    p.rect_filled(Rect::from_x_y_ranges(x_at(m.outro)..=x_at(m.end), wr.y_range()), 0.0, OUTRO().0.gamma_multiply(0.6));
                }
                // Rampe Fade Out : ancrée sur le point Next (end), jamais sur l'Outro.
                let fade_from = m.end;
                let fade_room = (file_dur - fade_from).max(0.0);
                let fade_x = x_at(fade_from + ps.song.fade_out.min(fade_room));
                let mut fade_label = None;
                let fx0 = x_at(fade_from);
                if fade_x >= wr.left() && fx0 <= wr.right() {
                    let col_fade = FADE();
                    let held = ps.drag.is_some_and(|(d, _)| d == FADE_HANDLE);
                    if fade_x > fx0 + 1.0 {
                        let pts = vec![pos2(fx0, wr.top()), pos2(fade_x, wr.top()), pos2(fade_x, wr.bottom())];
                        p.add(egui::Shape::convex_polygon(pts, FADE().gamma_multiply(0.18), Stroke::NONE));
                        p.line_segment([pos2(fx0, wr.top() + 2.0), pos2(fade_x, wr.bottom() - 2.0)], Stroke::new(2.0_f32, col_fade));
                        p.line_segment([pos2(fade_x, wr.top()), pos2(fade_x, wr.bottom())], Stroke::new(if held { 3.0_f32 } else { 1.5 }, col_fade));
                    }
                    let fg = p.layout_no_wrap(tf!("Fade out {:.1}s", ps.song.fade_out), bold(10.0), INK());
                    let size = fg.size() + vec2(8.0, 2.0);
                    let x = (fade_x - size.x).max(fx0 + 2.0).min(wr.right() - size.x).max(wr.left());
                    let fr = Rect::from_min_size(pos2(x, wr.bottom() - 20.0), size);
                    p.rect_filled(fr, 3.0, col_fade);
                    p.galley(fr.min + vec2(4.0, 1.0), fg, INK());
                    fade_label = Some(fr);
                }
                // Rampe Fade In : du Début à la fin de la montée.
                let rise_from = ps.song.marks.start;
                let rise_room = (ps.song.marks.end - rise_from).max(0.0).min(15.0);
                let rise = ps.song.marks.fade_in.min(rise_room);
                let rise_x = x_at(rise_from + rise);
                let rx0 = x_at(rise_from);
                let mut rise_label = None;
                if rise > 0.05 && rise_x >= wr.left() && rx0 <= wr.right() {
                    let col_fade = FADE();
                    let held = ps.drag.is_some_and(|(d, _)| d == FADE_IN_HANDLE);
                    let pts = vec![pos2(rx0, wr.top()), pos2(rise_x, wr.top()), pos2(rx0, wr.bottom())];
                    p.add(egui::Shape::convex_polygon(pts, FADE().gamma_multiply(0.18), Stroke::NONE));
                    p.line_segment([pos2(rx0, wr.bottom() - 2.0), pos2(rise_x, wr.top() + 2.0)], Stroke::new(2.0_f32, col_fade));
                    p.line_segment([pos2(rise_x, wr.top()), pos2(rise_x, wr.bottom())], Stroke::new(if held { 3.0_f32 } else { 1.5 }, col_fade));
                    let fg = p.layout_no_wrap(tf!("Fade in {:.1}s", rise), bold(10.0), INK());
                    let size = fg.size() + vec2(8.0, 2.0);
                    let x = (rise_x - size.x).max(rx0 + 2.0).min(wr.right() - size.x).max(wr.left());
                    let fr = Rect::from_min_size(pos2(x, wr.bottom() - 20.0), size);
                    p.rect_filled(fr, 3.0, col_fade);
                    p.galley(fr.min + vec2(4.0, 1.0), fg, INK());
                    rise_label = Some(fr);
                }
                if let Some(a) = &analysis {
                    widgets::waveform(&p, wr.shrink2(vec2(0.0, 46.0)).translate(vec2(0.0, 14.0)), &a.peaks, z0, z1, pos, ACCENT_TEXT(), MUTED());
                }
                let mut label_rects: Vec<(usize, Rect)> = vec![];
                for i in 0..6 {
                    let v = mark_get(&ps.song.marks, i);
                    if v <= 0.0 && i != 0 {
                        continue;
                    }
                    let x = x_at(v);
                    if x < wr.left() - 1.0 || x > wr.right() + 1.0 {
                        continue;
                    }
                    let held = ps.drag.is_some_and(|(d, _)| d == i);
                    p.line_segment([pos2(x, wr.top()), pos2(x, wr.bottom())], Stroke::new(if held { 3.0_f32 } else { 1.5 }, mark_colors()[i]));
                    let lab_y = wr.top() + 4.0 + (i % 3) as f32 * 18.0;
                    // Le point tenu affiche sa position à côté de son nom.
                    let name = if held { format!("{}  {}", tr(MARK_NAMES[i]), fmt_mmss_cent(v)) } else { tr(MARK_NAMES[i]).to_string() };
                    let galley = p.layout_no_wrap(name, bold(10.0), INK());
                    let lw = galley.size().x + 8.0;
                    let lr = Rect::from_min_size(pos2(if x + lw > wr.right() { x - lw } else { x }, lab_y), galley.size() + vec2(8.0, 2.0));
                    p.rect_filled(lr, 3.0, mark_colors()[i]);
                    p.galley(lr.min + vec2(4.0, 1.0), galley, INK());
                    label_rects.push((i, lr));
                }
                let xp = x_at(pos);
                p.line_segment([pos2(xp, wr.top()), pos2(xp, wr.bottom())], Stroke::new(2.0_f32, TEXT()));
                p.text(wr.right_bottom() - vec2(8.0, 6.0), Align2::RIGHT_BOTTOM, format!("-{}", fmt_ms(ps.song.marks.end - pos)), mono(12.0), SOFT());

                // Point sous la souris : son étiquette d'abord, sinon la barre la plus proche.
                let hit = |pt: egui::Pos2| {
                    label_rects.iter().rev().find(|(_, lr)| lr.expand(3.0).contains(pt)).map(|(i, _)| *i).or_else(|| {
                        if fade_label.is_some_and(|r| r.expand(3.0).contains(pt)) {
                            return Some(FADE_HANDLE);
                        }
                        if rise_label.is_some_and(|r| r.expand(3.0).contains(pt)) {
                            return Some(FADE_IN_HANDLE);
                        }
                        (0..6)
                            .filter(|i| mark_get(&ps.song.marks, *i) > 0.0 || *i == 0)
                            .map(|i| (i, (x_at(mark_get(&ps.song.marks, i)) - pt.x).abs()))
                            .chain(fade_label.map(|_| (FADE_HANDLE, (fade_x - pt.x).abs())))
                            .chain(rise_label.map(|_| (FADE_IN_HANDLE, (rise_x - pt.x).abs())))
                            .filter(|(_, d)| *d <= 8.0)
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                            .map(|(i, _)| i)
                    })
                };
                if can_edit.0 && (ps.drag.is_some() || wresp.hover_pos().and_then(&hit).is_some()) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                // Le point se prend là où le bouton a été enfoncé : la souris a déjà bougé quand le
                // glissement est reconnu.
                let grab = if can_edit.0 && wresp.drag_started_by(egui::PointerButton::Primary) {
                    ui.input(|i| i.pointer.press_origin()).and_then(|pt| hit(pt).map(|i| {
                        let x = if i == FADE_HANDLE { fade_x } else if i == FADE_IN_HANDLE { rise_x } else { x_at(mark_get(&ps.song.marks, i)) };
                        (i, pt.x - x)
                    }))
                } else {
                    None
                };

                // Menu contextuel (clic droit) : supprimer le point cliqué ou insérer un point ici
                let ctx_id = ui.id().with("wave_ctx_pos");
                if wresp.secondary_clicked() {
                    if let Some(pt) = ui.input(|i| i.pointer.latest_pos()) {
                        let hit_mark = hit(pt).filter(|i| *i < FADE_HANDLE);
                        ui.data_mut(|d| d.insert_temp(ctx_id, (t_at(pt.x).clamp(0.0, file_dur), hit_mark)));
                    }
                }
                wresp.context_menu(|ui| {
                    compact_menu(ui, 220.0);
                    let (t_ctx, hit_mark) = ui
                        .data_mut(|d| d.get_temp::<(f64, Option<usize>)>(ctx_id))
                        .unwrap_or((pos, None));
                    if let Some(mi) = hit_mark {
                        if mi != 0 && mi != 5 {
                            if menu_row(ui, tinted(Icon::Cross), &tf!("Supprimer « {} »", tr(MARK_NAMES[mi])), can_edit) {
                                mark_set(&mut ps.song.marks, mi, 0.0, file_dur);
                                ui.close_menu();
                            }
                            ui.separator();
                        }
                    }
                    ui.label(RichText::new(tf!("Insérer à {}", fmt_mmss_cent(t_ctx))).font(bold(11.5)).color(ACCENT_TEXT()));
                    for i in 0..6 {
                        if menu_row(ui, (G_MARK, mark_colors()[i]), &tf!("Placer « {} » ici", tr(MARK_NAMES[i])), can_edit) {
                            mark_put(&mut ps.song.marks, i, t_ctx, file_dur);
                            ui.close_menu();
                        }
                    }
                    ui.separator();
                    if ps.song.marks.fade_in > 0.05 {
                        if menu_row(ui, tinted(Icon::Cross), t!("Supprimer le fade in"), can_edit) {
                            ps.song.marks.fade_in = 0.0;
                            ui.close_menu();
                        }
                    } else if menu_row(ui, (G_MARK, FADE()), t!("Ajouter un fade in"), can_edit.when(rise_room > 0.1)) {
                        ps.song.marks.fade_in = st.default_fade.max(2.0).min(rise_room);
                        ui.close_menu();
                    }
                    // Le fondu part du point Next : il lui faut du son après ce point.
                    let fade_max = fade_room.min(15.0);
                    if ps.song.fade_out > 0.05 {
                        if menu_row(ui, tinted(Icon::Cross), t!("Supprimer le fade out"), can_edit) {
                            ps.song.fade_out = 0.0;
                            ui.close_menu();
                        }
                    } else if fade_max >= 0.5 {
                        if menu_row(ui, (G_MARK, FADE()), t!("Ajouter un fade out"), can_edit) {
                            ps.song.fade_out = st.default_fade.max(2.0).min(fade_max);
                            ui.close_menu();
                        }
                    } else {
                        menu_row(ui, (G_MARK, FADE()), t!("Fade out : avancez « Next »"), false);
                    }
                });

                // glisser un marqueur / cliquer pour se positionner
                if grab.is_some() {
                    ps.drag = grab;
                }
                if let (Some((i, off)), true, Some(pt)) = (ps.drag, wresp.dragged(), wresp.interact_pointer_pos()) {
                    let t = t_at(pt.x - off);
                    if i == FADE_HANDLE {
                        // Même plage et même pas que le curseur ; le fondu s'arrête avec le fichier.
                        if fade_room > 0.0 {
                            ps.song.fade_out = (((t - fade_from) * 10.0).round() / 10.0).clamp(0.0, fade_room.min(15.0));
                        }
                    } else if i == FADE_IN_HANDLE {
                        // Il reste au moins un dixième : de quoi le reprendre à la souris.
                        ps.song.marks.fade_in = (((t - rise_from) * 10.0).round() / 10.0).max(0.1).min(rise_room);
                    } else {
                        // À zéro, un point serait considéré comme absent ; seul le début peut y aller.
                        let min = if i == 0 { 0.0 } else { 0.01 };
                        mark_set(&mut ps.song.marks, i, t.max(min), file_dur);
                    }
                }
                if wresp.drag_stopped() {
                    ps.drag = None;
                }
                if wresp.clicked() {
                    if let Some(pt) = wresp.interact_pointer_pos() {
                        let t = t_at(pt.x).clamp(0.0, file_dur);
                        let path = ps.song.path.clone();
                        ps.preview.seek(&self.monitor, &path, t);
                        if ps.autoplay && !ps.preview.playing() {
                            ps.preview.play(&self.monitor, &path, t);
                        }
                    }
                }
                // Barre de défilement horizontale sous le spectre (quand zoomé)
                let (sz0, sz1) = ps.zoom;
                let s_span = (sz1 - sz0).max(0.1);
                if file_dur > 0.5 && s_span < file_dur * 0.999 {
                    let (sb_rect, sb_resp) = ui.allocate_exact_size(vec2(w, 10.0), Sense::click_and_drag());
                    let sp = ui.painter();
                    sp.rect_filled(sb_rect, 5.0, CARD());
                    let frac = (s_span / file_dur).clamp(0.04, 1.0) as f32;
                    let thumb_w = (frac * w).max(28.0);
                    let left_frac = (sz0 / file_dur).clamp(0.0, 1.0) as f32;
                    let thumb_x = (sb_rect.left() + left_frac * w).min(sb_rect.right() - thumb_w);
                    let thumb = Rect::from_min_size(pos2(thumb_x, sb_rect.top()), vec2(thumb_w, 10.0));
                    sp.rect_filled(thumb, 5.0, ACCENT_TEXT());
                    if sb_resp.clicked() || sb_resp.dragged() {
                        if let Some(pt) = sb_resp.interact_pointer_pos() {
                            let f = ((pt.x - sb_rect.left()) / w).clamp(0.0, 1.0) as f64;
                            let nz0 = (f * file_dur - s_span * 0.5).clamp(0.0, (file_dur - s_span).max(0.0));
                            ps.zoom = (nz0, (nz0 + s_span).min(file_dur));
                        }
                    }
                }
                ui.horizontal(|ui| {
                    let cw = (w - 5.0 * 8.0) / 6.0;
                    for i in 0..6 {
                        let v = mark_get(&ps.song.marks, i);
                        match mark_card(ui, cw, i, v, can_edit) {
                            Some(MarkAct::Set(t)) => mark_set(&mut ps.song.marks, i, t, file_dur),
                            Some(MarkAct::Here) => mark_put(&mut ps.song.marks, i, pos, file_dur),
                            Some(MarkAct::Listen) => {
                                let path = ps.song.path.clone();
                                ps.preview.play(&self.monitor, &path, v);
                            }
                            None => {}
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(t!("Fade out"));
                    ui.spacing_mut().slider_width = 130.0;
                    ui.add_enabled(can_edit.0, egui::Slider::new(&mut ps.song.fade_out, 0.0..=15.0).step_by(0.1).suffix(" s"))
                        .on_hover_text(tf!("Courbe de fondu : {}", st.fade_curve.label()));
                    if btn(ui, Look::Ghost, t!("Prédéfini"), vec2(0.0, 28.0), can_edit).on_hover_text(tf!("Revenir au fondu par défaut ({:.1} s)", st.default_fade)).clicked() {
                        ps.song.fade_out = st.default_fade;
                    }
                    ui.add_space(8.0);
                    ui.label(t!("Fade in"));
                    ui.add_enabled(can_edit.0, egui::Slider::new(&mut ps.song.marks.fade_in, 0.0..=15.0).step_by(0.1).suffix(" s"));
                    ui.add_space(8.0);
                    if !ps.is_jingle {
                        let cuert_busy = self.w.cuert_rx.is_some();
                        if btn(ui, Look::Neutral, if cuert_busy { t!("CueRT...") } else { t!("Récupérer les points CueRT") }, vec2(0.0, 28.0), can_edit.when(!cuert_busy))
                            .on_hover_text(t!("Récupérer les points de mix à partir de la base collaborative CueRT"))
                            .clicked()
                        {
                            let q = crate::cuert::CueQuery::from_song(&ps.song, true);
                            let existing = usize::from(crate::cuert::has_mix_points(&ps.song.marks, ps.song.points, ps.song.duration));
                            let label = if ps.song.artist.is_empty() { ps.song.title.clone() } else { format!("{} - {}", ps.song.artist, ps.song.title) };
                            self.request_cuert(vec![q], existing, Some(label));
                        }
                    }
                    {
                        let busy = self.automix.sheet_busy;
                        if btn(ui, Look::Neutral, if busy { t!("Calcul...") } else { t!("Points auto") }, vec2(0.0, 28.0), can_edit.when(!busy && !ps.song.path.is_empty()))
                            .on_hover_text(t!("Calculer Début, Next et fondu d'après le son du fichier"))
                            .clicked()
                        {
                            self.automix.ask_sheet(&ps.song, if ps.is_jingle { Class::Jingle } else { Class::Song });
                        }
                    }
                    right(ui, |ui| {
                        ui.label(RichText::new(fmt_ms(ps.song.marks.end - ps.song.marks.start)).font(mono(14.0)).color(TEXT()));
                        small_label(ui, t!("Durée de diffusion"));
                    });
                });
                // ---------------- réglages, tous visibles
                // Une ligne de playlist n'a que ses points de mix.
                if ps.line.is_some() {
                    return;
                }
                if ps.is_jingle {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let room = w - 24.0;
                        props_section(ui, t!("Fiche du jingle / habillage"), room * 0.40, can_edit, |ui, iw| {
                            let s = &mut ps.song;
                            form(ui, t!("Titre"), |ui| field(ui, &mut s.title, iw, "", false));
                            let half = (iw - 12.0) / 2.0;
                            ui.horizontal(|ui| {
                                form(ui, t!("Famille"), |ui| editable_combo(ui, "jfam", &mut s.artist, jingle_families, half));
                                form(ui, t!("Groupe"), |ui| editable_combo(ui, "jgrp", &mut s.album, jingle_groups, half));
                            });
                            form(ui, t!("Commentaire"), |ui| field(ui, &mut s.comment, iw, "", false));
                        });
                        props_section(ui, t!("Diffusion"), room * 0.25, can_edit, |ui, _iw| {
                            let s = &mut ps.song;
                            check(ui, &mut s.enabled, t!("Actif (peut être tiré au sort)"));
                            ui.add_space(4.0);
                            small_label(ui, &tf!("Durée : {}", dur(if s.marks.end > 0.0 { s.marks.end - s.marks.start } else { file_dur })));
                            if let Some(lufs) = s.lufs {
                                small_label(ui, &tf!("Loudness mémorisé : {:.1} LUFS", lufs));
                            }
                            small_label(ui, t!("Niveau de diffusion : 100 % (normalisé LUFS si activé)"));
                        });
                        props_section(ui, t!("Quand le diffuser"), room * 0.33, can_edit, |ui, iw| {
                            let s = &mut ps.song;
                            crate::airtime::edit(ui, iw, &mut s.months, &mut s.days, &mut s.hours);
                        });
                    });
                } else {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let room = w - 24.0;
                    props_section(ui, t!("Fiche"), room * 0.40, can_edit, |ui, iw| {
                        let s = &mut ps.song;
                        let half = (iw - 12.0) / 2.0;
                        ui.horizontal(|ui| {
                            form(ui, t!("Interprète"), |ui| field(ui, &mut s.artist, half, "", false));
                            form(ui, t!("Titre"), |ui| field(ui, &mut s.title, half, "", false));
                        });
                        ui.horizontal(|ui| {
                            form(ui, t!("Album"), |ui| field(ui, &mut s.album, iw - 2.0 * (70.0 + 12.0) - 36.0, "", false));
                            form(ui, t!("Année"), |ui| year_edit(ui, &mut s.year, 70.0));
                            form(ui, "BPM", |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    bpm_edit(ui, &mut s.bpm, 70.0);
                                    if Self::tempo_button(ui, self.tempo.sheet_busy, can_edit.when(!s.path.is_empty())) {
                                        self.tempo.ask_sheet(s);
                                    }
                                });
                            });
                        });
                        // Quatre listes sur une ligne, ou deux par deux si la place manque.
                        let per_row = if iw >= 440.0 { 4 } else { 2 };
                        let q = (iw - 12.0 * (per_row - 1) as f32) / per_row as f32 - 6.0;
                        let mut lists = [
                            (t!("Langue"), "plang", &mut s.language, dyn_langs),
                            (t!("Style 1"), "pgen", &mut s.genre, dyn_styles),
                            (t!("Style 2"), "psty", &mut s.style, dyn_styles),
                            (t!("Style 3"), "pgen3", &mut s.genre3, dyn_styles),
                        ];
                        for row in lists.chunks_mut(per_row) {
                            ui.horizontal(|ui| {
                                for (label, id, value, options) in row.iter_mut() {
                                    form(ui, label, |ui| editable_combo(ui, id, value, options, q));
                                }
                            });
                        }
                        form(ui, t!("Commentaire"), |ui| field(ui, &mut s.comment, iw, "", false));
                    });
                    props_section(ui, t!("Rotation"), room * 0.27, can_edit, |ui, iw| {
                        let s = &mut ps.song;
                        form(ui, &tf!("Appréciation (jouée par le générateur : {} à {})", st.gen_rating_min, st.gen_rating_max), |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                let star = ((iw - 46.0) / 10.0).min(26.0);
                                for v in 1..=10u8 {
                                    let (r, resp) = ui.allocate_exact_size(vec2(star, 26.0), Sense::click());
                                    let c = if v <= s.rating { ACCENT_TEXT() } else if resp.hovered() { MUTED() } else { RAISED_HOVER() };
                                    ui.painter().text(r.center(), Align2::CENTER_CENTER, G_STAR, icons(19.0), c);
                                    if resp.clicked() {
                                        s.rating = v;
                                    }
                                }
                                ui.add_space(6.0);
                                ui.label(RichText::new(format!("{}/10", s.rating)).font(mono(12.0)).color(TEXT()));
                            });
                        });
                        ui.spacing_mut().slider_width = (iw - 68.0).max(50.0);
                        form(ui, t!("Priorité (0-10)"), |ui| ui.add(egui::Slider::new(&mut s.weight, 0..=10)))
                            .on_hover_text(t!("Multiplie la chance d'être choisie ; une chanson peu jouée récemment reçoit un bonus de variété."));
                        ui.horizontal(|ui| {
                            check(ui, &mut s.enabled, t!("Active")).on_hover_text(t!("La chanson peut être diffusée"));
                            let prev_hit = s.hitlist;
                            check(ui, &mut s.hitlist, t!("Rotation Hits"));
                            if s.hitlist && !prev_hit {
                                let days = if s.hit_days > 0 { s.hit_days } else { st.hit_rotation_days.max(1) };
                                s.hit_days = days;
                                let until = crate::ntp::now().date_naive() + chrono::Duration::days(days as i64);
                                s.hit_until = until.format("%Y-%m-%d").to_string();
                            } else if !s.hitlist && prev_hit {
                                s.hit_until.clear();
                            }
                        });
                        if s.hitlist {
                            let mut days = if s.hit_days > 0 { s.hit_days } else { st.hit_rotation_days.max(1) };
                            let changed = form(ui, t!("Durée Rotation Hits"), |ui| {
                                ui.add(egui::DragValue::new(&mut days).range(1..=365).suffix(t!(" j"))).changed()
                            });
                            if changed || s.hit_until.is_empty() {
                                s.hit_days = days;
                                let until = crate::ntp::now().date_naive() + chrono::Duration::days(days as i64);
                                s.hit_until = until.format("%Y-%m-%d").to_string();
                            }
                            small_label(ui, &tf!("Redevient normale le {}", s.hit_until));
                        }
                        let last = chrono::DateTime::from_timestamp(s.last_play, 0)
                            .filter(|_| s.last_play > 0)
                            .map(|d| d.with_timezone(&Local).format("%d/%m/%Y %H:%M").to_string())
                            .unwrap_or_else(|| t!("jamais").into());
                        note(ui, &tf!("{} diffusion(s)  ·  dernière : {last}", s.plays));
                        if s.added > 0 {
                            note(ui, &tf!("Ajoutée à la base le {}", day(s.added)));
                        }
                    });
                    props_section(ui, t!("Quand la diffuser"), room * 0.33, can_edit, |ui, iw| {
                        let s = &mut ps.song;
                        let half = (iw - 12.0) / 2.0 - 8.0;
                        ui.horizontal(|ui| {
                            form(ui, t!("Actif depuis"), |ui| date_edit(ui, "props_from", &mut s.active_from, half, t!("AAAA-MM-JJ")));
                            form(ui, t!("Expiration"), |ui| date_edit(ui, "props_until", &mut s.expiration, half, t!("Jamais")));
                        });
                        crate::airtime::edit(ui, iw, &mut s.months, &mut s.days, &mut s.hours);
                    });
                });
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                {
                    let go = action(ui, Look::Ghost, G_FOLDER, t!("Remplacer le fichier"), can_edit);
                    if let Some(f) = crate::pick::audio(("props", ps.song.id, ps.line)).file(go) {
                        ps.dirty = true;
                        let path = f.to_string_lossy().to_string();
                        ps.preview.stop();
                        if let Some(d) = crate::audio::quick_duration(&path) {
                            ps.song.path = path;
                            ps.song.duration = d;
                            ps.song.fade_out = st.default_fade;
                            (ps.song.lufs, ps.song.peak) = (None, None);
                            // Autre son : les anciens points ne valent plus rien.
                            ps.song.marks = Marks { end: d, ..Default::default() };
                            ps.song.points = Points::Todo;
                            ps.zoom = (0.0, d);
                            self.automix.ask_sheet(&ps.song, if ps.is_jingle { Class::Jingle } else { Class::Song });
                        } else {
                            self.status = tf!("Fichier audio illisible : {}", path);
                        }
                    }
                }
                if !ps.is_jingle && btn(ui, Look::Ghost, t!("Titrer Interprète - Titre"), vec2(0.0, 34.0), can_edit).on_hover_text(t!("Renomme le fichier en Interprète et Titre de la chanson")).clicked() {
                    match rename_song(&ps.song) {
                        Ok(new) => {
                            // La fiche, les playlists et la file suivent tout de suite, même si on ferme sans sauver.
                            let old = std::mem::replace(&mut ps.song.path, new);
                            self.db.moved_file(&old, &ps.song.path);
                            for i in self.w.ple.edit.items.iter_mut().filter(|i| i.path == old) {
                                i.path.clone_from(&ps.song.path);
                            }
                            save_now = true;
                            self.status = tf!("Fichier renommé : {}", ps.song.path);
                        }
                        Err(why) => self.status = why,
                    }
                }
                right(ui, |ui| {
                    if action(ui, Look::Primary, G_CHECK, t!("Sauver et fermer"), can_edit) {
                        save = true;
                        close = true;
                    }
                    if action(ui, Look::Neutral, G_SAVE, t!("Sauver"), can_edit) {
                        save = true;
                    }
                    if ps.line.is_none() && action(ui, Look::Neutral, G_APPEND, t!("Ajouter à la playlist"), true) {
                        save = true;
                        let s = ps.song.clone();
                        let uid = self.db.new_id();
                        if self.queue_locked() {
                            // La fiche s'enregistre quand même.
                        } else if ps.is_jingle {
                            self.db.queue.push(PlaylistItem {
                                uid,
                                kind: ItemKind::Jingle,
                                title: s.title,
                                path: s.path,
                                marks: s.marks,
                                fade_out: s.fade_out,
                                volume: ps.jingle_volume,
                                note: if s.artist.is_empty() { s.album } else { format!("{} · {}", s.artist, s.album) },
                                lufs: s.lufs,
                                peak: s.peak,
                                ..Default::default()
                            });
                        } else {
                            self.db.queue.push(PlaylistItem::from_song(&s, uid));
                        }
                    }
                    if btn(ui, Look::Ghost, if can_edit.0 { t!("Annuler") } else { t!("Fermer") }, vec2(0.0, 34.0), true).clicked() {
                        close = true;
                    }
                });
            });
        });
        // Le fondu d'entrée s'entend aussi ici.
        let from_start = ps.preview.pos() - ps.song.marks.start;
        ps.preview.gain(if from_start < 0.0 { 1.0 } else { crate::model::fade_in_gain(from_start, ps.song.marks.fade_in) });
        if save_now {
            self.save();
        }
        // Ce que l'analyse remplit toute seule ne compte pas comme un changement.
        let sheet = (ps.song.clone(), ps.jingle_volume);
        ps.dirty |= by_hand && can_edit.0 && ps.before.as_ref().is_some_and(|b| *b != sheet);
        ps.opened.get_or_insert_with(|| sheet.clone());
        ps.before = Some(sheet);
        if save {
            ps.dirty = false;
        } else if (!open || close) && ps.dirty {
            ps.asking = true;
        }
        if ps.asking {
            match crate::dialog::ask_discard(ctx, "song_props", t!("Les changements de cette fiche n'ont pas été enregistrés : ils seront perdus.")) {
                Some(true) => (open, close) = (false, true),
                answer => {
                    ps.asking = answer.is_none();
                    (open, close) = (true, false);
                }
            }
        }
        // Verrouillée, la fiche se consulte : passer à la suivante ou l'envoyer dans la playlist ne l'enregistre pas.
        if save && can_edit.0 {
            let mut s = ps.song.clone();
            let opened = ps.opened.clone();
            let mut both = vec![];
            if ps.line.is_none() && !ps.is_jingle {
                if let (Some((old, _)), Some(cur)) = (&opened, self.db.song(s.id)) {
                    (s, both) = crate::merge::merge(old, &s, cur);
                    ps.song = s.clone();
                }
            }
            ps.opened = None;
            if ps.line.is_none() && ps.ad_pkg_target.is_none() && self.db.song(s.id).is_none() && !self.db.jingles.iter().any(|j| j.id == s.id) {
                self.note_made(s.id);
            }
            if let Some(uid) = ps.line {
                self.keep_line(uid, &s);
                self.save();
            } else if ps.is_jingle {
                let points = saved_points(self.db.jingles.iter().find(|j| j.id == s.id).map(|j| (&j.marks, j.fade_out, j.points)), &s);
                let mut updated = jingle_of(&s, ps.jingle_volume, points);
                if let (Some((old, vol)), Some(cur)) = (&opened, self.db.jingles.iter().find(|j| j.id == s.id)) {
                    (updated, both) = crate::merge::merge(&jingle_of(old, *vol, old.points), &updated, cur);
                }
                self.keep_jingle(updated, ps.ad_pkg_target.map(|(_, uid)| uid));
                self.status = tf!("Jingle sauvegardé : {}", s.title);
                self.save();
            } else if let Some((crate::news::STORY, id)) = ps.ad_pkg_target {
                if let Some(x) = self.db.bulletins.iter_mut().flat_map(|b| &mut b.stories).find(|x| x.id == id) {
                    (x.title, x.path, x.duration, x.marks, x.fade_out, x.points) = (s.title.clone(), s.path.clone(), s.duration, s.marks.clone(), s.fade_out, Points::Done);
                }
                self.share_file(&PlaylistItem { kind: ItemKind::File, path: s.path.clone(), marks: s.marks.clone(), fade_out: s.fade_out, ..Default::default() });
                self.status = tf!("Points de mix sauvegardés : {}", s.title);
                self.save();
            } else if let Some((slot, uid)) = ps.ad_pkg_target.filter(|_| self.db.song(s.id).is_none()) {
                // Fichier externe / fond sonore présent uniquement dans l'habillage publicitaire.
                let pkg = self.db.active_packaging_mut(self.w.spot.sel_packaging);
                let list = match slot {
                    0 => &mut pkg.before,
                    1 => &mut pkg.between,
                    _ => &mut pkg.after,
                };
                if let Some(it) = list.iter_mut().find(|i| i.uid == uid) {
                    it.title = s.title.clone();
                    it.path = s.path.clone();
                    it.marks = s.marks.clone();
                    it.fade_out = s.fade_out;
                    it.lufs = s.lufs;
                    it.peak = s.peak;
                    it.points = Points::Done;
                    let it = it.clone();
                    self.db.remember_bed(&it);
                    self.share_file(&it);
                }
                self.status = tf!("Points de mix sauvegardés : {}", s.title);
                self.save();
            } else {
                self.keep_song(s.clone());
                self.status = tf!("Chanson sauvegardée : {}", s.display());
                self.save();
            }
            if !both.is_empty() {
                self.status = tf!("{} — cette fiche avait aussi été changée ailleurs : votre version est gardée pour {} champ(s)", self.status, both.len());
            }
        }
        if let Some(nid) = navigate_to {
            ps.preview.stop();
            let keep_autoplay = ps.autoplay;
            let keep_follow = ps.follow;
            let next_ps = if ps.is_jingle {
                self.db.jingles.iter().find(|j| j.id == nid).map(|j| PropsState::new_jingle(j))
            } else {
                self.db.song(nid).cloned().map(PropsState::new)
            };
            if let Some(mut np) = next_ps {
                np.autoplay = keep_autoplay;
                np.follow = keep_follow;
                (np.nav, np.nav_key) = (ps.nav.clone(), ps.nav_key);
                if keep_autoplay && !np.song.path.is_empty() {
                    let (path, start) = (np.song.path.clone(), np.song.marks.start);
                    np.preview.play(&self.monitor, &path, start);
                }
                self.w.props = Some(np);
            } else if open && !close {
                self.w.props = Some(ps);
            }
        } else if open && !close {
            self.w.props = Some(ps);
        } else {
            ps.preview.stop();
        }
    }

    /// Ce que la fenêtre Propriétés a le droit d'enregistrer, d'après ce qu'elle montre.
    fn props_key(&self, ps: &PropsState) -> Key {
        let id = ps.song.id;
        if let Some(uid) = ps.line {
            // La file d'antenne n'est pas protégée, la playlist ouverte dans l'éditeur l'est.
            return if self.db.queue.iter().any(|i| i.uid == uid) { Key(true) } else { self.ple_key() };
        }
        if ps.is_jingle {
            let can = self.can_on(id, |l| l.jingles);
            return if self.db.jingles.iter().any(|j| j.id == id) { can.edit } else { can.add };
        }
        let can = self.can_on(id, |l| l.songs);
        match ps.ad_pkg_target {
            _ if self.db.song(id).is_some() => can.edit,
            Some((crate::news::STORY, story)) => self.story_key(story),
            Some(_) => self.pack_key(),
            None => can.add,
        }
    }

    /// Permission de changer la playlist ouverte dans l'éditeur : une nouvelle demande le droit d'ajouter.
    pub(crate) fn ple_key(&self) -> Key {
        match self.w.ple.editing_id {
            Some(id) => self.can_on(id, |l| l.playlists).edit,
            None => self.can(|l| l.playlists).add,
        }
    }

    /// Permission de changer l'habillage affiché, celui d'une publicité ou d'un journal.
    pub(crate) fn pack_key(&self) -> Key {
        let id = self.w.spot.sel_packaging;
        match self.db.bulletins.iter().find(|b| Some(b.pack.id) == id) {
            Some(b) => self.can_on(b.id, |l| l.news).edit,
            None => self.can_on(id.unwrap_or(0), |l| l.ads).edit,
        }
    }

    /// Points réglés sur une ligne de playlist sans fiche. Le même fichier posé ailleurs comme fond sonore ou
    /// superposition les reprend, et ils reviendront au prochain ajout.
    pub(crate) fn keep_line(&mut self, uid: u64, s: &Song) {
        let Some(it) = self.w.ple.edit.items.iter_mut().chain(&mut self.db.queue).find(|i| i.uid == uid) else {
            self.status = t!("Cette ligne n'est plus dans la playlist : points non sauvegardés").into();
            return;
        };
        let old = it.marks.clone();
        (it.path, it.marks, it.fade_out) = (s.path.clone(), s.marks.clone(), s.fade_out);
        (it.lufs, it.peak, it.points) = (s.lufs, s.peak, Points::Done);
        let it = it.clone();
        self.status = tf!("Points de mix sauvegardés : {}", it.title);
        // Les bornes d'un refrain ne valent que pour sa ligne : la chanson garde les siennes.
        if it.refrain {
            return;
        }
        self.db.remember_bed(&it);
        if self.can(|l| l.playlists).edit.0 {
            self.spread_points(&s.path, &old, &s.marks, s.fade_out);
        } else {
            // Les playlists enregistrées sont verrouillées : seule la file d'antenne suit.
            crate::model::adopt_points(self.db.queue.iter_mut(), &s.path, &old, &s.marks, s.fade_out);
        }
        self.share_file(&it);
    }

    /// Fiches que le verrouillage laisse changer.
    pub(crate) fn may(&self) -> crate::model::May {
        crate::model::May { jingles: self.can(|l| l.jingles).edit.0, ads: self.can(|l| l.ads).edit.0, news: self.can(|l| l.news).edit.0, songs: self.can(|l| l.songs).edit.0 }
    }

    /// Les points de ce fichier viennent d'être réglés : il a les mêmes partout, dans ses autres fiches et dans les habillages.
    /// Les lignes de playlist qui avaient les anciens suivent.
    pub(crate) fn share_file(&mut self, it: &PlaylistItem) {
        let lists = self.can(|l| l.playlists).edit.0;
        for old in self.db.share_points(it, self.may()) {
            if lists {
                self.spread_points(&it.path, &old, &it.marks, it.fade_out);
            } else {
                crate::model::adopt_points(self.db.queue.iter_mut(), &it.path, &old, &it.marks, it.fade_out);
            }
        }
    }

    fn spread_points(&mut self, path: &str, old: &Marks, marks: &Marks, fade: f64) {
        self.db.spread_points(path, old, marks, fade);
        self.in_open_playlist(|l| crate::model::adopt_points(l.iter_mut(), path, old, marks, fade));
    }

    /// Change des lignes de la playlist ouverte comme dans la base : ce n'est pas une modification à enregistrer.
    fn in_open_playlist(&mut self, f: impl FnOnce(&mut Vec<PlaylistItem>)) {
        self.w.ple.edit_quietly(f);
    }

    /// Des fiches de chansons ont changé (avant, après) : les playlists suivent, celle ouverte dans l'éditeur aussi.
    pub(crate) fn follow_songs(&mut self, changed: Vec<(Song, Song)>) {
        let changed: std::collections::HashMap<u64, _> = changed.into_iter().map(|(a, b)| (b.id, (PlaylistItem::from_song(&a, 0), PlaylistItem::from_song(&b, 0)))).collect();
        if changed.is_empty() {
            return;
        }
        let lists = self.db.playlists.iter_mut().flat_map(|p| p.items.iter_mut().chain(&mut p.template_items));
        crate::model::follow_songs(lists.chain(&mut self.db.queue), &changed);
        self.in_open_playlist(|l| crate::model::follow_songs(l.iter_mut(), &changed));
    }

    /// Met une fiche de jingle dans la base, et à jour les objets qui le jouent. `target_uid` : ligne d'habillage
    /// publicitaire ouverte dans les propriétés.
    pub(crate) fn keep_jingle(&mut self, updated: Jingle, target_uid: Option<u64>) {
        let (old, fade) = self.db.jingles.iter().find(|j| j.id == updated.id).map(|j| (j.marks.clone(), j.fade_out)).unwrap_or_default();
        if !crate::csv_io::same_marks(&old, &updated.marks) || (fade - updated.fade_out).abs() > 0.005 {
            self.db.sync_preset(&updated.path, &updated.marks, updated.fade_out);
            self.spread_points(&updated.path, &old, &updated.marks, updated.fade_out);
            self.share_file(&PlaylistItem { kind: ItemKind::Jingle, path: updated.path.clone(), marks: updated.marks.clone(), fade_out: updated.fade_out, ..Default::default() });
        }
        if let Some(dst) = self.db.jingles.iter_mut().find(|j| j.id == updated.id) {
            *dst = updated.clone();
        } else {
            self.db.jingles.push(updated.clone());
        }
        let jnote = if updated.family.is_empty() {
            updated.group.clone()
        } else if updated.group.is_empty() {
            updated.family.clone()
        } else {
            format!("{} · {}", updated.family, updated.group)
        };
        for it in self.db.queue.iter_mut().filter(|i| i.kind == ItemKind::Jingle && !i.path.is_empty() && i.path.eq_ignore_ascii_case(&updated.path)) {
            it.title = updated.title.clone();
            it.marks = updated.marks.clone();
            it.fade_out = updated.fade_out;
            it.volume = updated.volume;
            it.note = jnote.clone();
            it.lufs = updated.lufs;
            it.peak = updated.peak;
        }
        for pkg in std::iter::once(&mut self.db.ad_packaging).chain(self.db.ad_packagings.iter_mut()).chain(self.db.bulletins.iter_mut().map(|b| &mut b.pack)) {
            for list in [&mut pkg.before, &mut pkg.between, &mut pkg.after] {
                for it in list.iter_mut().filter(|i| {
                    (target_uid.is_some() && Some(i.uid) == target_uid)
                        || (i.song_id.is_none() && !i.passes_over() && crate::model::same_path(&i.path, &updated.path))
                }) {
                    it.title = updated.title.clone();
                    it.marks = updated.marks.clone();
                    it.fade_out = updated.fade_out;
                    it.volume = updated.volume;
                    it.note = jnote.clone();
                    it.lufs = updated.lufs;
                    it.peak = updated.peak;
                }
            }
        }
    }

    /// Met une fiche de chanson dans la base, et à jour les objets en attente et les habillages.
    pub(crate) fn keep_song(&mut self, s: Song) {
        let mut s = s;
        if let Some(dst) = self.db.song_mut(s.id) {
            s.points = saved_points(Some((&dst.marks, dst.fade_out, dst.points)), &s);
            let old = std::mem::replace(dst, s.clone());
            if !crate::csv_io::same_marks(&old.marks, &s.marks) || (old.fade_out - s.fade_out).abs() > 0.005 {
                self.db.sync_preset(&s.path, &s.marks, s.fade_out);
                self.spread_points(&s.path, &old.marks, &s.marks, s.fade_out);
                self.share_file(&PlaylistItem { kind: ItemKind::File, path: s.path.clone(), marks: s.marks.clone(), fade_out: s.fade_out, ..Default::default() });
            }
            self.follow_songs(vec![(old, s.clone())]);
        } else {
            self.db.songs.push(s.clone());
        }
        // mettre à jour les objets en attente (en conservant les actions et réglages locaux)
        for it in self.db.queue.iter_mut().filter(|i| i.song_id == Some(s.id)) {
            let old = it.clone();
            let mut next = PlaylistItem::from_song(&s, old.uid);
            next.keep_actions(&old);
            if old.kind == ItemKind::Bed {
                next.kind = ItemKind::Bed;
            }
            next.lock_first = old.lock_first;
            *it = next;
        }
        // mettre à jour les occurrences dans tous les habillages publicitaires
        for pkg in std::iter::once(&mut self.db.ad_packaging).chain(self.db.ad_packagings.iter_mut()).chain(self.db.bulletins.iter_mut().map(|b| &mut b.pack)) {
            for list in [&mut pkg.before, &mut pkg.between, &mut pkg.after] {
                for it in list.iter_mut().filter(|i| i.song_id == Some(s.id)) {
                    let old = it.clone();
                    let mut next = PlaylistItem::from_song(&s, old.uid);
                    next.keep_actions(&old);
                    if old.kind == ItemKind::Bed {
                        next.kind = ItemKind::Bed;
                    }
                    *it = next;
                }
            }
        }
    }

    // ------------------------------------------------------------ Edition Playlist (horaires fixes)
    /// Insère un objet après la ligne choisie, ou à la fin.
    fn ple_insert(&mut self, item: PlaylistItem) {
        let n = self.w.ple.edit.items.len();
        let at = self.w.ple.sel.map(|s| s + 1).unwrap_or(n).min(n);
        self.w.ple.edit.items.insert(at, item);
    }

    fn ple_insert_menu(&mut self, ui: &mut Ui) {
        for k in [ItemKind::Delay, ItemKind::Jingle, ItemKind::Command] {
            if ui.button(k.label()).clicked() {
                let command = k == ItemKind::Command;
                let title = if matches!(k, ItemKind::Delay | ItemKind::Command) { "DELAY".into() } else { k.label().to_string() };
                let uid = self.db.new_id();
                self.ple_insert(PlaylistItem {
                    uid,
                    kind: k,
                    title,
                    command: command.then_some(Command::DisableSequences),
                    marks: Marks { end: if command { 0.0 } else { 5.0 }, ..Default::default() },
                    ..Default::default()
                });
                ui.close_menu();
            }
        }
        ui.separator();
        for (k, l) in [(ItemKind::VoiceTrack, t!("Voice Track (fichier)")), (ItemKind::VoiceIntro, t!("Voice Intro (fichier)")), (ItemKind::VoiceOutro, t!("Voice Outro (fichier)")), (ItemKind::Bed, t!("Fond sonore (fichier)")), (ItemKind::Overlay, t!("Fichier de superposition")), (ItemKind::File, t!("Fichier"))] {
            if ui.button(l).clicked() {
                let n = self.w.ple.edit.items.len();
                let spot = self.spot(self.w.ple.sel.map_or(n, |s| s + 1).min(n), true);
                self.pick(crate::pick::audio(crate::follow::PICK), crate::pick::Kind::File, move |app, v| {
                    let items: Vec<_> = v.iter().map(|p| crate::swap::file_item(k, p, 10.0)).collect();
                    if !items.is_empty() {
                        app.insert_spot(&spot, items);
                    }
                });
                ui.close_menu();
            }
        }
    }

    pub fn jingles_view(&mut self, ui: &mut Ui) {
        let mut add_files = false;
        let mut delete = false;
        let mut double = None;
        let mut send = None;
        let mut open_props: Option<(u64, bool)> = None;
        let mut play_path: Option<String> = None;

        let mut groups: Vec<String> = self
            .db
            .jingles
            .iter()
            .map(|j| j.group.clone())
            .filter(|g| !g.is_empty())
            .collect();
        groups.sort();
        groups.dedup();
        let families: Vec<String> = crate::windows::dedup_ci(self.db.jingles.iter().map(|j| j.family.clone()));

        // Barre d'outils
        ui.horizontal(|ui| {
            title(ui, t!("Jingles / Habillage"));
            small_label(ui, &tf!("{} fichiers", self.db.jingles.len()));
            ui.add_space(8.0);
            if action(ui, Look::Neutral, G_PLUS, t!("Ajouter des fichiers audio"), self.can(|l| l.jingles).add) {
                add_files = true;
            }
            right(ui, |ui| {
                if Self::close_controls(ui, &mut self.w.jingle.close_after) {
                    self.w.jingle.preview.stop();
                    self.close_view();
                }
            });
        });
        let nsel = self.w.jingle.targets().len();
        let can = self.can_on_all(self.w.jingle.targets(), |l| l.jingles);
        let send_key = self.send_key();
        ui.horizontal(|ui| {
            send = self.send_buttons(ui, nsel);
            let has_sel = self.w.jingle.selected.is_some();
            if action(ui, Look::Ghost, G_PROPS, t!("Propriétés / Mix"), has_sel) {
                open_props = self.w.jingle.selected.map(|id| (id, false));
            }
            if action(ui, Look::Danger, G_TRASH, t!("Supprimer"), can.delete.when(nsel > 0)) {
                delete = true;
            }
            small_label(ui, &tf!("{nsel} sélectionné(s)"));
            right(ui, |ui| {
                let mut g_opts = vec![String::new()];
                g_opts.extend(groups.iter().cloned());
                combo_str(ui, "jf_grp", &mut self.w.jingle.group_filter, &g_opts, 160.0);
                field(ui, &mut self.w.jingle.search, 220.0, t!("Rechercher..."), false);
            });
        });
        if let Some(at) = self.w.library_insert_at {
            if self.w.library_bed {
                self.bed_note(ui, at);
            } else if self.w.library_over {
                self.over_note(ui, at);
            } else if self.w.library_replace {
                self.swap_note(ui, at);
            }
        }
        ui.add_space(6.0);

        let area = ui.available_rect_before_wrap();
        let rw = 300.0;
        let list_rect = area.with_max_x(area.right() - rw - 14.0);
        let insp_rect = area.with_min_x(area.right() - rw);

        // Tableau
        let q = fold(&self.w.jingle.search);
        let gf = self.w.jingle.group_filter.clone();
        let rows: Vec<usize> = self
            .db
            .jingles
            .iter()
            .enumerate()
            .filter(|(_, j)| {
                (q.is_empty()
                    || fold(&j.title).contains(&q)
                    || fold(&j.family).contains(&q)
                    || fold(&j.group).contains(&q)
                    || fold(&j.path).contains(&q))
                    && (gf.is_empty() || j.group == gf)
            })
            .map(|(i, _)| i)
            .collect();

        let row_ids: Vec<u64> = rows.iter().map(|i| self.db.jingles[*i].id).collect();
        let st = &mut self.w.jingle;
        // Autre recherche : ce qu'elle cache n'est plus sélectionné.
        if (&st.seen.0, &st.seen.1) != (&q, &gf) {
            st.seen = (q.clone(), gf.clone());
            st.selected_ids.retain(|id| row_ids.contains(id));
            st.selected = st.selected.filter(|id| row_ids.contains(id)).or(st.selected_ids.first().copied());
        }
        if !row_ids.is_empty()
            && !ui.ctx().wants_keyboard_input()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
        {
            self.w.jingle.selected_ids = row_ids.iter().copied().collect();
            self.w.jingle.selected = row_ids.first().copied();
        }
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("jingle_list").max_rect(list_rect), |ui| {
            let w = list_rect.width() - 14.0;
            let widths = col_widths(&[30.0, -1.5, 110.0, 110.0, 64.0, 56.0, 56.0, -1.0], w);
            header_row(ui, &["", t!("Titre"), t!("Famille"), t!("Groupe"), t!("^Durée"), t!("^Intro"), t!("^Outro"), t!("Fichier")], &widths, None);
            let h = ui.available_height() - 12.0;
            egui::ScrollArea::vertical().id_salt("jingle_grid").max_height(h).auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if rows.is_empty() {
                    ui.add_space(12.0);
                    note(ui, t!("Aucun fichier d'habillage. Cliquez sur « Ajouter des fichiers audio » pour importer des jingles, sweepers, liners, etc."));
                }
                for idx in rows {
                    if widgets::far_row(ui, ROW_H) {
                        continue;
                    }
                    let j = &self.db.jingles[idx];
                    let sel = self.w.jingle.selected_ids.contains(&j.id) || self.w.jingle.selected == Some(j.id);
                    let c = |col: Color32| if j.enabled { col } else { FAINT() };
                    let m = &j.marks;
                    let cells = [
                        Cell::icon((widgets::glyph(Icon::Cart), c(K_JINGLE()))),
                        Cell::new(j.title.clone()).bold().fg(c(TEXT())),
                        Cell::new(j.family.clone()).fg(c(SOFT())),
                        Cell::new(j.group.clone()).fg(c(SOFT())),
                        Cell::num(dur(j.length())).fg(c(TEXT())).center(),
                        Cell::badge(if m.intro > m.start { m.intro - m.start } else { 0.0 }, INTRO()),
                        Cell::badge(if m.outro > 0.0 { m.end - m.outro } else { 0.0 }, OUTRO()),
                        Cell::new(j.path.clone()).fg(c(MUTED())),
                    ];
                    let resp = grid_row(ui, &cells, &widths, sel, ui.id().with(("jng", j.id)));
                    if resp.clicked() {
                        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
                        if shift {
                            if let Some(last) = self.w.jingle.last_clicked {
                                self.w.jingle.selected_ids.extend(shown_between(&row_ids, last, j.id));
                            }
                        } else if ctrl {
                            if !self.w.jingle.selected_ids.remove(&j.id) {
                                self.w.jingle.selected_ids.insert(j.id);
                            }
                        } else {
                            self.w.jingle.selected_ids.clear();
                            self.w.jingle.selected_ids.insert(j.id);
                        }
                        // Une ligne retirée au Ctrl+clic ne reste pas la ligne affichée à droite.
                        let ids = &self.w.jingle.selected_ids;
                        self.w.jingle.selected = if ids.contains(&j.id) { Some(j.id) } else { ids.first().copied() };
                        self.w.jingle.last_clicked = Some(j.id);
                    }
                    if widgets::double_click(ui, &resp) {
                        double = Some(j.id);
                    }
                    let jid = j.id;
                    let mut menu_prev = false;
                    let mut menu_props = false;
                    let mut menu_del = false;
                    resp.context_menu(|ui| {
                        compact_menu(ui, 230.0);
                        if !self.w.jingle.targets().contains(&jid) {
                            self.w.jingle.select_only(jid);
                        }
                        if let Some(how) = send_menu(ui, self.w.jingle.targets().len(), send_key) {
                            send = Some(how);
                        }
                        ui.separator();
                        if menu_row(ui, (G_PLAY, TEXT()), t!("Pré-écouter"), true) {
                            menu_prev = true;
                            ui.close_menu();
                        }
                        if menu_row(ui, tinted(Icon::Props), t!("Propriétés / Points de mix"), true) {
                            menu_props = true;
                            ui.close_menu();
                        }
                        ui.separator();
                        // Le clic droit hors de la sélection l'a remplacée : ce sont toujours ces lignes-là.
                        let n = self.w.jingle.targets().len();
                        let sfx = if n > 1 { format!(" ({n})") } else { String::new() };
                        if menu_row(ui, (G_TRASH, BAD()), &format!("{}{sfx}", t!("Supprimer")), can.delete) {
                            menu_del = true;
                            ui.close_menu();
                        }
                    });
                    if menu_prev {
                        open_props = Some((jid, true));
                    }
                    if menu_props {
                        open_props = Some((jid, false));
                    }
                    if menu_del {
                        delete = true;
                    }
                }
            });
        });

        // Panneau d'inspection à droite
        ui.painter().rect_filled(insp_rect, 10.0, PANEL());
        let mut batch_apply_title = false;
        let mut batch_apply_family = false;
        let mut batch_apply_group = false;
        let mut batch_apply_when = false;
        let mut batch_enable: Option<bool> = None;
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("jingle_insp").max_rect(insp_rect.shrink(14.0)), |ui| {
            let nsel = self.w.jingle.selected_ids.len();
            if nsel > 1 {
                egui::ScrollArea::vertical().id_salt("jingle_batch_scroll").auto_shrink([false, false]).show(ui, |ui| {
                    let iw = ui.available_width();
                    heading(ui, &tf!("Modification groupée ({nsel})"));
                    hint(ui, t!("Appliquez un titre numéroté, une famille, un groupe ou des restrictions de diffusion à toute la sélection."));
                    ui.add_space(6.0);
                    form(ui, t!("Titre de base (numéroté 1, 2, 3...)"), |ui| {
                        lock::gate(ui, can.edit, |ui| field(ui, &mut self.w.jingle.batch_title, iw, t!("Ex: Jingle Matinale"), false));
                    });
                    if btn(ui, Look::Primary, t!("Renommer (numéroté)"), vec2(iw, 30.0), can.edit.when(!self.w.jingle.batch_title.trim().is_empty())).clicked() {
                        batch_apply_title = true;
                    }
                    for (label, salt, text, all, apply, go) in [
                        (t!("Famille"), "jbatch_fam", &mut self.w.jingle.batch_family, &families, t!("Appliquer la famille"), &mut batch_apply_family),
                        (t!("Groupe"), "jbatch_grp", &mut self.w.jingle.batch_group, &groups, t!("Appliquer le groupe"), &mut batch_apply_group),
                    ] {
                        ui.add_space(8.0);
                        form(ui, label, |ui| lock::gate(ui, can.edit, |ui| editable_combo(ui, salt, text, all, iw - 7.0)));
                        *go = btn(ui, Look::Neutral, apply, vec2(iw, 30.0), can.edit).clicked();
                    }
                    ui.add_space(10.0);
                    heading(ui, t!("Restrictions de diffusion"));
                    let when = &mut self.w.jingle.batch_when;
                    lock::gate(ui, can.edit, |ui| when.edit(ui, iw));
                    batch_apply_when = btn(ui, Look::Neutral, t!("Appliquer les restrictions"), vec2(iw, 30.0), can.edit.when(when.any())).clicked();
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if btn(ui, Look::Neutral, t!("Tout activer"), vec2((iw - 8.0) / 2.0, 28.0), can.edit).clicked() {
                            batch_enable = Some(true);
                        }
                        if btn(ui, Look::Neutral, t!("Tout désactiver"), vec2((iw - 8.0) / 2.0, 28.0), can.edit).clicked() {
                            batch_enable = Some(false);
                        }
                    });
                    ui.add_space(6.0);
                    if btn(ui, Look::Danger, t!("Supprimer la sélection"), vec2(iw, 30.0), can.delete).clicked() {
                        delete = true;
                    }
                });
                return;
            }
            let Some(sel_id) = self.w.jingle.selected else {
                note(ui, t!("Sélectionnez un ou plusieurs fichiers à gauche (Ctrl+clic ou Maj+clic)."));
                return;
            };
            let Some(j) = self.db.jingles.iter_mut().find(|j| j.id == sel_id) else {
                note(ui, t!("Fichier introuvable."));
                return;
            };
            egui::ScrollArea::vertical().id_salt("jingle_insp_scroll").auto_shrink([false, false]).show(ui, |ui| {
                let iw = ui.available_width();
                heading(ui, t!("Propriétés"));
                lock::sheet(ui, can.edit, |ui| {
                    form(ui, t!("Titre"), |ui| field(ui, &mut j.title, iw, "", false));
                    form(ui, t!("Famille"), |ui| editable_combo(ui, "jone_fam", &mut j.family, &families, iw - 7.0));
                    form(ui, t!("Groupe"), |ui| editable_combo(ui, "jone_grp", &mut j.group, &groups, iw - 7.0));
                    form(ui, t!("Fade out"), |ui| ui.add(egui::Slider::new(&mut j.fade_out, 0.0..=10.0).step_by(0.1).suffix(" s")));
                    form(ui, t!("Commentaire"), |ui| field(ui, &mut j.comment, iw, "", false));
                    check(ui, &mut j.enabled, t!("Actif (peut être tiré au sort)"));
                    ui.add_space(6.0);
                    crate::airtime::edit(ui, iw, &mut j.months, &mut j.days, &mut j.hours);
                });
                ui.add_space(6.0);
                small_label(ui, &tf!("Durée : {}", dur(j.length())));
                small_label(ui, &tf!("Fichier : {}", j.path));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let is_playing = self.w.jingle.preview.playing();
                    if btn(ui, if is_playing { Look::Danger } else { Look::Primary }, if is_playing { t!("Arrêter") } else { t!("Écouter") }, vec2(100.0, 32.0), !j.path.is_empty()).clicked() {
                        if is_playing {
                            self.w.jingle.preview.stop();
                        } else {
                            play_path = Some(j.path.clone());
                        }
                    }
                    if btn(ui, Look::Neutral, t!("Points de mix"), vec2((iw - 108.0).max(90.0), 32.0), true).clicked() {
                        open_props = Some((j.id, false));
                    }
                });
            });
        });

        if batch_apply_title {
            let base = self.w.jingle.batch_title.trim().to_string();
            let mut k = 1usize;
            for j in self.db.jingles.iter_mut() {
                if self.w.jingle.selected_ids.contains(&j.id) {
                    j.title = format!("{base} {k}");
                    k += 1;
                }
            }
            self.status = tf!("{} jingle(s) renommé(s)", k - 1);
            self.save();
        }
        for (go, family) in [(batch_apply_family, true), (batch_apply_group, false)] {
            if !go {
                continue;
            }
            let w = &self.w.jingle;
            let cnt = set_label(&mut self.db.jingles, &w.selected_ids, family, if family { &w.batch_family } else { &w.batch_group });
            self.status = if family { tf!("Famille appliquée à {cnt} jingle(s)") } else { tf!("Groupe appliqué à {cnt} jingle(s)") };
            self.save();
        }
        if batch_apply_when {
            let w = &self.w.jingle;
            let mut n = 0;
            for j in self.db.jingles.iter_mut().filter(|j| w.selected_ids.contains(&j.id)) {
                w.batch_when.put(&mut j.months, &mut j.days, &mut j.hours);
                n += 1;
            }
            self.status = tf!("Restrictions de diffusion appliquées à {n} jingle(s)");
            self.save();
        }
        if let Some(en) = batch_enable {
            for j in self.db.jingles.iter_mut() {
                if self.w.jingle.selected_ids.contains(&j.id) {
                    j.enabled = en;
                }
            }
            self.save();
        }
        if delete {
            let ids: Vec<u64> = self.w.jingle.targets().into_iter().collect();
            if !ids.is_empty() {
                let n = ids.len();
                let msg = if n == 1 {
                    let name = self.db.jingles.iter().find(|j| j.id == ids[0]).map(|j| j.title.clone()).unwrap_or_default();
                    tf!("Voulez-vous vraiment supprimer « {name} » de la base d'habillage ? Le fichier audio ne sera pas supprimé du disque.")
                } else {
                    tf!("Voulez-vous vraiment supprimer {n} éléments de la base d'habillage ? Les fichiers audio ne seront pas supprimés du disque.")
                };
                self.ask_delete(crate::windows::DeleteTarget::Jingles(ids), t!("Supprimer de l'habillage"), msg);
            }
        }
        if let Some(p) = play_path {
            self.w.jingle.preview.play(&self.monitor, &p, 0.0);
        }
        {
            if let Some(files) = crate::pick::new("jingles").add_filter(t!("Audio"), &["mp3", "wav", "ogg", "flac", "m4a", "aac", "wma"]).files(add_files) {
                let mut added = 0;
                for f in files {
                    let path = f.to_string_lossy().to_string();
                    if self.db.jingles.iter().any(|j| j.path.eq_ignore_ascii_case(&path)) {
                        continue;
                    }
                    let title = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                    let d = crate::audio::quick_duration(&path).unwrap_or(0.0);
                    let id = self.db.new_id();
                    self.note_made(id);
                    self.db.jingles.push(Jingle {
                        id,
                        title,
                        family: String::new(),
                        group: self.w.jingle.group_filter.clone(),
                        path,
                        duration: d,
                        marks: Marks { end: d, ..Default::default() },
                        points: Points::Todo,
                        ..Default::default()
                    });
                    self.w.jingle.select_only(id);
                    added += 1;
                }
                self.status = tf!("{} fichier(s) d'habillage ajouté(s)", added);
                self.save();
            }
        }
        if let Some((id, play_now)) = open_props {
            if let Some(j) = self.db.jingles.iter().find(|j| j.id == id).cloned() {
                self.w.jingle.preview.stop();
                let mut ps = PropsState::new_jingle(&j);
                ps.nav = std::sync::Arc::new(row_ids.clone());
                if play_now {
                    let path = ps.song.path.clone();
                    let start = ps.song.marks.start;
                    ps.preview.play(&self.monitor, &path, start);
                }
                self.w.props = Some(ps);
            }
        }
        let close_after = self.w.jingle.close_after;
        if let Some(how) = send {
            let sel = self.w.jingle.targets();
            let ids = in_order(&row_ids, self.db.jingles.iter().map(|j| j.id), |id| sel.contains(&id));
            let items = self.jingle_items(&ids);
            self.send_items(items, how, close_after);
        } else if let Some(id) = double {
            let items = self.jingle_items(&[id]);
            self.send_items(items, self.double_click_send(), close_after);
        }
    }

    /// Passe à une autre playlist (`None` : une nouvelle). Des changements pas encore sauvés ne partent pas sans qu'on le demande.
    pub fn leave_playlist(&mut self, to: Option<u64>) {
        if self.w.ple.unsaved() {
            self.w.ple.leaving = Some(to);
            return;
        }
        match to {
            Some(id) => self.open_playlist(id),
            None => self.w.ple.blank(),
        }
    }

    /// Ouvre une playlist enregistrée dans l'éditeur.
    pub fn open_playlist(&mut self, id: u64) {
        if let Some(mut p) = self.db.playlists.iter().find(|p| p.id == id).cloned() {
            self.db.refresh_templates(&mut p.items);
            self.db.refresh_templates(&mut p.template_items);
            self.w.ple.saved_snapshot = serde_json::to_string(&p).unwrap_or_default();
            self.w.ple.edit = p;
            self.w.ple.frozen = None;
            self.w.ple.editing_id = Some(id);
            self.w.ple.sel = None;
            self.w.ple.sel_set.clear();
            self.w.ple.last_sel = None;
        }
    }

    /// Abandonne ce qui n'est pas sauvé : la playlist ouverte redevient celle de la base, une nouvelle redevient vide.
    /// Ctrl+Z ramène les changements.
    pub(crate) fn ple_revert(&mut self) {
        self.w.ple.sync_history(false);
        match self.w.ple.editing_id.filter(|id| self.db.playlists.iter().any(|p| p.id == *id)) {
            Some(id) => self.open_playlist(id),
            None => self.w.ple.blank(),
        }
        (self.w.ple.leaving, self.w.ple.dirty) = (None, None);
        self.status = t!("Changements annulés (Ctrl+Z pour les retrouver)").into();
    }

    /// Demande confirmation avant de supprimer une ou plusieurs playlists.
    pub fn ask_delete_playlists(&mut self, ids: Vec<u64>) {
        let (title, msg) = if let [id] = ids[..] {
            let name = self.db.playlists.iter().find(|p| p.id == id).map(|p| p.title.clone()).unwrap_or_default();
            let uses = self.db.template_uses(id);
            let msg = if uses > 0 {
                tf!("Voulez-vous vraiment supprimer « {name} » ? Ce modèle est encore utilisé dans {uses} liste(s) : sa ligne y sera ignorée.")
            } else {
                tf!("Voulez-vous vraiment supprimer « {name} » ?")
            };
            (t!("Supprimer la playlist"), msg)
        } else {
            let n = ids.len();
            let used = ids.iter().filter(|id| self.db.template_uses(**id) > 0).count();
            let mut msg = tf!("Voulez-vous vraiment supprimer ces {n} playlists ?");
            if used > 0 {
                msg = format!("{msg}\n\n{}", tf!("Attention : {used} d'entre elles sont encore intégrées dans une liste. Leur ligne y sera ignorée."));
            }
            (t!("Supprimer les playlists"), msg)
        };
        self.ask_delete(crate::windows::DeleteTarget::Playlists(ids), title, msg);
    }

    pub fn playlist_editor_view(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        let wide = area.width() > 1200.0;
        let (lw, rw) = if wide { (264.0, 280.0) } else { (222.0, 280.0) };
        let list = area.with_max_x(area.left() + lw);
        let insp = area.with_min_x(area.right() - rw);
        let mid = Rect::from_min_max(pos2(list.right() + 14.0, area.top()), pos2(insp.left() - 14.0, area.bottom()));

        // Playlists enregistrées.
        ui.painter().rect_filled(list, 10.0, PANEL());
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("ple_list").max_rect(list.shrink(10.0)), |ui| {
            let bin = (3, G_TRASH, t!("Corbeille : playlists dont la date est passée"));
            segmented_icon(ui, &[(0usize, t!("Playlists")), (1, t!("Modèles")), (2, t!("Archives"))], bin, &mut self.w.ple.list_tab, lw - 20.0);
            ui.add_space(4.0);
            let inner_w = lw - 20.0;
            let has_q = !self.w.ple.list_search.trim().is_empty();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let fw = if has_q { inner_w - 28.0 } else { inner_w };
                field(ui, &mut self.w.ple.list_search, fw, t!("Rechercher..."), false);
                if has_q && btn(ui, Look::Ghost, G_X, vec2(24.0, 24.0), true).clicked() {
                    self.w.ple.list_search.clear();
                }
            });
            ui.add_space(2.0);
            if self.w.ple.list_tab == 0 {
                // L'un remplace l'autre : ensemble, ils ne laisseraient souvent rien.
                if crate::airtime::day_filter(ui, inner_w, &mut self.w.ple.list_days) {
                    self.w.ple.list_today_only = false;
                }
                if check(ui, &mut self.w.ple.list_today_only, t!("Uniquement les playlists du jour")).clicked() {
                    self.w.ple.list_days = [false; 7];
                }
                ui.add_space(2.0);
                if let Some(only) = &self.w.ple.only {
                    let n = self.db.playlists.iter().filter(|p| only.contains(&p.id)).count();
                    note(ui, &tf!("Uniquement les {n} playlist(s) qui viennent d'être élaborées."));
                    if btn(ui, Look::Primary, t!("Afficher toutes les playlists"), vec2(inner_w, 28.0), true).clicked() {
                        self.w.ple.only = None;
                        self.w.ple.list_search.clear();
                        (self.w.ple.list_today_only, self.w.ple.list_days) = (false, [false; 7]);
                    }
                    ui.add_space(4.0);
                }
            }
            if self.w.ple.list_tab == 3 {
                heading(ui, t!("Corbeille"));
                hint(ui, t!("Clic droit sur une playlist pour la remettre en playlist, en modèle ou en archive."));
                let days = self.db.settings.bin_days;
                if days > 0 {
                    note(ui, &tf!("Suppression définitive et automatique après {days} jour(s) dans la corbeille."));
                }
                let ids: Vec<u64> = self.db.playlists.iter().filter(|p| p.kind == PlaylistKind::Trashed).map(|p| p.id).collect();
                ui.add_space(2.0);
                if btn(ui, Look::Danger, &tf!("{G_TRASH}  Vider la corbeille"), vec2(inner_w, 28.0), self.can(|l| l.playlists).delete.when(!ids.is_empty())).clicked() {
                    self.ask_empty_bin(ids);
                }
                ui.add_space(4.0);
            }
            let today_only = self.w.ple.list_tab == 0 && self.w.ple.list_today_only;
            let days = Some(self.w.ple.list_days).filter(|d| self.w.ple.list_tab == 0 && d.contains(&true));
            let now = crate::ntp::now();
            let today = now.format("%Y-%m-%d").to_string();
            let wd = chrono::Datelike::weekday(&now).num_days_from_monday() as usize;
            let query = fold(self.w.ple.list_search.trim());
            let mut load = None;
            let mut move_pl: Option<(Vec<u64>, PlaylistKind)> = None;
            let mut del_pl: Option<Vec<u64>> = None;
            egui::ScrollArea::vertical().id_salt("plelist").auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let want = crate::bin::TABS[self.w.ple.list_tab.min(3)];
                let active = self.engine.looping().map(|l| l.id);
                let only = self.w.ple.only.as_ref().filter(|_| want == PlaylistKind::Scheduled);
                let shown: Vec<(u64, String, String, String, Vec<(Color32, Color32, String)>)> = self
                    .db
                    .playlists
                    .iter()
                    .filter(|p| {
                        p.kind == want
                            && (!today_only || crate::windows::playlist_airs_on(p, &today, wd))
                            && days.is_none_or(|l| (0..7).any(|d| l[d] && crate::airtime::on_weekday(&p.days, &p.start_date, &p.end_date, d)))
                            && only.is_none_or(|o| o.contains(&p.id))
                            && (query.is_empty() || fold(&p.title).contains(&query))
                    })
                    .map(|p| {
                        let sub = tf!("{}  ·  {} objets", crate::windows::playlist_schedule_label(p), p.items.len());
                        let hm = fmt_hms((p.start_minute * 60 + p.start_second) as i64);
                        let mut tags = Vec::new();
                        if p.nonstop {
                            let label = if active == Some(p.id) {
                                t!("Playlist en boucle (active)").to_string()
                            } else {
                                t!("Playlist en boucle").to_string()
                            };
                            tags.push((ACCENT(), ACCENT_TEXT(), label));
                        }
                        if want == PlaylistKind::Scheduled {
                            let conflicts = crate::ple_tools::find_schedule_conflicts(p, Some(p.id), &self.db.playlists);
                            if conflicts.len() == 1 {
                                tags.push((REC(), BAD(), tf!("Chevauchement avec « {} »", conflicts[0].title)));
                            } else if conflicts.len() > 1 {
                                tags.push((REC(), BAD(), tf!("{} chevauchements d'horaire", conflicts.len())));
                            }
                        }
                        (p.id, p.title.clone(), sub, hm, tags)
                    })
                    .collect();
                if shown.is_empty() {
                    let msg = if !query.is_empty() {
                        t!("Aucun résultat.")
                    } else if days.is_some() {
                        t!("Aucune playlist ces jours-là.")
                    } else if today_only {
                        t!("Aucune playlist programmée aujourd'hui.")
                    } else {
                        match want {
                            PlaylistKind::Scheduled => t!("Aucune playlist programmée."),
                            PlaylistKind::Template => t!("Aucun modèle d'émission."),
                            PlaylistKind::Archived => t!("Aucune playlist archivée."),
                            PlaylistKind::Trashed => t!("La corbeille est vide."),
                        }
                    };
                    note(ui, msg);
                }
                let order: Vec<u64> = shown.iter().map(|s| s.0).collect();
                let ple = &mut self.w.ple;
                ple.marked.follow(ple.editing_id, &order);
                // Ctrl+A, souris sur la liste et hors saisie de texte.
                if ui.ui_contains_pointer() && !ui.ctx().wants_keyboard_input() && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
                    ple.marked.all(&order);
                }
                for (id, title, sub, hm, tags) in shown {
                    let sel = self.w.ple.marked.has(id);
                    let tag_refs: Vec<(Color32, Color32, &str)> = tags.iter().map(|(d, fg, s)| (*d, *fg, s.as_str())).collect();
                    let resp = list_row_tags(ui, ui.id().with(("pl", id)), sel, None, ("", &title), &sub, &hm, &tag_refs);
                    if resp.clicked() {
                        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
                        let ple = &mut self.w.ple;
                        let several = ple.marked.len() > 1;
                        // Revenir d'une sélection à la playlist déjà ouverte ne la recharge pas : ses changements restent.
                        if ple.marked.click(&order, id, ctrl, shift) && !(several && ple.editing_id == Some(id)) {
                            load = Some(id);
                        }
                    }
                    resp.context_menu(|ui| {
                        let ids = self.w.ple.marked.targets(&order, id);
                        let can = self.can_on_all(ids.iter().copied(), |l| l.playlists);
                        let sfx = if ids.len() > 1 { format!(" ({})", ids.len()) } else { String::new() };
                        compact_menu(ui, if ids.len() > 1 { 220.0 } else { 190.0 });
                        if want != PlaylistKind::Scheduled && menu_row(ui, tinted(Icon::EditList), &format!("{}{sfx}", t!("Déplacer vers Playlists")), can.edit) {
                            move_pl = Some((ids.clone(), PlaylistKind::Scheduled));
                            ui.close_menu();
                        }
                        if want != PlaylistKind::Template && menu_row(ui, tinted(Icon::Copy), &format!("{}{sfx}", t!("Déplacer vers Modèles")), can.edit) {
                            move_pl = Some((ids.clone(), PlaylistKind::Template));
                            ui.close_menu();
                        }
                        if want != PlaylistKind::Archived && menu_row(ui, tinted(Icon::Save), &format!("{}{sfx}", t!("Déplacer vers Archives")), can.edit) {
                            move_pl = Some((ids.clone(), PlaylistKind::Archived));
                            ui.close_menu();
                        }
                        if want != PlaylistKind::Trashed && menu_row(ui, (G_TRASH, MUTED()), &format!("{}{sfx}", t!("Déplacer vers la corbeille")), can.delete) {
                            move_pl = Some((ids.clone(), PlaylistKind::Trashed));
                            ui.close_menu();
                        }
                        ui.separator();
                        let del = if want == PlaylistKind::Trashed { t!("Supprimer définitivement") } else { t!("Supprimer") };
                        if menu_row(ui, tinted(Icon::Cross), &format!("{del}{sfx}"), can.delete) {
                            del_pl = Some(ids);
                            ui.close_menu();
                        }
                    });
                }
            });
            let may = move_pl.as_ref().is_some_and(|(ids, kind)| {
                let can = self.can_on_all(ids.iter().copied(), |l| l.playlists);
                self.lock_says(if *kind == PlaylistKind::Trashed { can.delete } else { can.edit })
            });
            if let Some((ids, kind)) = move_pl.filter(|_| may) {
                let today = crate::ntp::now().date_naive();
                let (n, mut late) = (ids.len(), vec![]);
                for p in self.db.playlists.iter_mut().filter(|p| ids.contains(&p.id)) {
                    p.move_to(kind, today);
                    if kind == PlaylistKind::Scheduled && p.expired(today) {
                        late.push(p.title.clone());
                    }
                }
                match late.as_slice() {
                    [] if n < 2 => {}
                    [] => self.status = tf!("{n} playlists déplacées"),
                    [title] if n < 2 => self.status = tf!("« {} » est de retour dans Playlists. Sa date est passée : changez-la pour qu'elle repasse à l'antenne.", title),
                    l => self.status = tf!("{n} playlists déplacées. La date est passée pour {} d'entre elles : changez-la pour qu'elles repassent à l'antenne.", l.len()),
                }
                if self.w.ple.editing_id.is_some_and(|id| ids.contains(&id)) {
                    let clean = serde_json::to_string(&self.w.ple.edit).unwrap_or_default() == self.w.ple.saved_snapshot;
                    self.w.ple.edit.move_to(kind, today);
                    if clean {
                        self.w.ple.saved_snapshot = serde_json::to_string(&self.w.ple.edit).unwrap_or_default();
                    }
                }
                // Une playlist remise en place se voit même si la liste est réduite.
                self.w.ple.only.iter_mut().for_each(|o| o.extend(&ids));
                self.save();
            }
            if let Some(ids) = del_pl {
                self.ask_delete_playlists(ids);
            }
            if let Some(id) = load {
                self.leave_playlist(Some(id));
            }
        });

        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("ple_mid").max_rect(mid), |ui| self.ple_center(ui, mid.width()));
        if self.w.ple.keep_archive() {
            self.status = t!("Une archive ne se modifie pas : dupliquez-la ou déplacez-la vers Playlists").into();
        }

        // Programmation et options.
        ui.painter().rect_filled(insp, 10.0, PANEL());
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("ple_insp").max_rect(insp.shrink(14.0)), |ui| {
            egui::ScrollArea::vertical().id_salt("ple_insp").auto_shrink([false, false]).show(ui, |ui| {
                ui.set_max_width(rw - 40.0);
                let key = self.ple_key();
                let e = &mut self.w.ple.edit;
                if e.kind == PlaylistKind::Template {
                    heading(ui, t!("Modèle d'émission"));
                    hint(ui, t!("Un modèle sert uniquement de squelette (créneaux de chansons aléatoires, jingles, etc.). Il ne possède pas d'horaire de diffusion."));
                    self.batch_panel(ui, rw - 44.0);
                    if hints() {
                        ui.add_space(14.0);
                        heading(ui, t!("Autres façons de l'utiliser"));
                    }
                    hint(ui, t!("Double-cliquez dans la grille pour insérer des créneaux, puis cliquez sur « Élaborer » pour voir de vrais titres à la place des créneaux. « Rétablir modèle » remet les créneaux. Pour garder le résultat comme playlist, cliquez sur « Sauver » depuis l'onglet Playlists."));
                    ui.add_space(6.0);
                    hint(ui, t!("Vous pouvez aussi appeler ou insérer un modèle à l'intérieur d'un autre modèle ou d'une playlist (double-clic → Insérer → Modèle) : son contenu est généré automatiquement au moment du passage à l'antenne."));
                    return;
                }
                let is_archive = matches!(e.kind, PlaylistKind::Archived | PlaylistKind::Trashed);
                if e.kind == PlaylistKind::Trashed {
                    note(ui, t!("Dans la corbeille : cette playlist ne passera plus à l'antenne. Clic droit dans la liste pour la remettre en place."));
                    ui.add_space(6.0);
                } else if is_archive {
                    note(ui, t!("Archive (lecture seule) : cette playlist est conservée en sauvegarde et ne passera jamais à l'antenne."));
                    ui.add_space(6.0);
                }
                // Une archive est grisée de toute façon : elle n'a pas besoin du cadenas.
                let sheet = if is_archive { Key(true) } else { key };
                lock::sheet(ui, sheet, |ui| ui.add_enabled_ui(!is_archive, |ui| {
                    heading(ui, t!("Programmation"));
                    form(ui, t!("Horaire de début (HH:MM:SS)"), |ui| {
                        let mut secs = e.start_minute * 60 + e.start_second;
                        if time_edit(ui, &mut secs, true) {
                            e.start_minute = secs / 60;
                            e.start_second = secs % 60;
                        }
                    });
                    small_hint(ui, if e.append_previous { t!("La playlist est ajoutée à son horaire derrière celle en cours, sans la remplacer.") } else { t!("La playlist est lancée à son horaire et remplace directement celle en cours (elle n'est pas ajoutée à la suite).") });
                    ui.add_space(4.0);
                    form(ui, t!("Date de début"), |ui| date_edit(ui, "pl_start_date", &mut e.start_date, rw - 44.0, t!("Toutes les dates")));
                    form(ui, t!("Date de fin"), |ui| crate::windows::end_edit(ui, "pl_end_date", &mut e.end_date, rw - 44.0, t!("Jour unique si début seul")));
                    crate::windows::lone_date(ui, &e.start_date, &mut e.end_date, rw - 10.0);
                    form(ui, t!("Jours de diffusion"), |ui| days_edit(ui, &mut e.days));
                    let conflicts = crate::ple_tools::find_schedule_conflicts(e, self.w.ple.editing_id, &self.db.playlists);
                    if !conflicts.is_empty() {
                        ui.add_space(6.0);
                        crate::ple_tools::schedule_conflict_banner(ui, &conflicts, true);
                    }
                    ui.add_space(10.0);
                    heading(ui, t!("Options"));
                    for (flag, label, desc) in [
                        (&mut e.scheduled, t!("Active"), t!("Décochée, la playlist ne se lance plus toute seule à son horaire.")),
                        (&mut e.nonstop, t!("Playlist en boucle"), t!("Une fois terminée, la playlist recommence depuis le début.")),
                        (&mut e.stop_current, t!("Couper la diffusion en cours"), t!("Arrête immédiatement le titre à l'antenne au lancement.")),
                        (&mut e.no_cut, t!("Protéger contre les interruptions"), t!("Empêche une autre playlist programmée de la remplacer avant la fin.")),
                        (&mut e.append_previous, t!("Enchaîner après la playlist active"), t!("Attend la fin de la playlist précédente au lieu de la remplacer.")),
                        (&mut e.shuffle, t!("Lecture aléatoire"), t!("Mélange l'ordre des titres à chaque chargement.")),
                        (&mut e.cancel_if_missing, t!("Annuler si un fichier manque"), t!("Ne lance pas la playlist si un fichier audio est introuvable.")),
                        (&mut e.hide_title, t!("Masquer le nom à l'antenne"), t!("Ne publie pas le titre de cette playlist dans les métadonnées.")),
                        (&mut e.ignore_distance, t!("Ignorer les règles Day part"), t!("Ni délai entre un même artiste, album ou titre, ni règle de la veille.")),
                    ] {
                        check(ui, flag, label);
                        small_hint(ui, desc);
                        ui.add_space(3.0);
                    }
                }));
            });
        });
    }

    fn ple_center(&mut self, ui: &mut Ui, w: f32) {
        let today_date = crate::ntp::now().date_naive();
        let seq_est: Vec<Option<(chrono::NaiveDate, f64)>> = (0..self.w.ple.edit.items.len())
            .map(|i| {
                if !crate::ads::is_standalone_seq_marker(&self.w.ple.edit.items, i) {
                    return None;
                }
                let sid = self.w.ple.edit.items[i].sequence_id?;
                let seq = self.db.sequences.iter().find(|s| s.id == sid)?;
                Some(self.db.sequence_estimate(seq, &self.w.ple.edit, today_date))
            })
            .collect();
        let items = &self.w.ple.edit.items;
        let total: f64 = items
            .iter()
            .enumerate()
            .map(|(i, it)| seq_est[i].map(|(_, d)| d).unwrap_or_else(|| crate::app::advance(it, &items[i + 1..])))
            .sum();
        let known = self.w.ple.editing_id.is_some();
        let key = self.ple_key();
        let can = self.can(|l| l.playlists);
        // Élaborer un modèle sert aussi à en tirer une nouvelle playlist.
        let draw_key = key.or(can.add);
        let del_key = self.w.ple.editing_id.map_or(can, |id| self.can_on(id, |l| l.playlists)).delete;
        ui.horizontal(|ui| lock::gate(ui, key, |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.w.ple.edit.title).desired_width(w * 0.55 - 24.0).font(bold(17.0)).text_color(TEXT()).margin(egui::Margin::symmetric(8.0, 4.0)));
            field(ui, &mut self.w.ple.edit.comment, w * 0.45 - 8.0, t!("Commentaire"), false);
        }));
        ui.horizontal_wrapped(|ui| {
            let save_look = if self.w.ple.to_save() { Look::Primary } else { Look::Neutral };
            if action(ui, save_look, G_SAVE, t!("Sauver"), self.ple_save_key()) {
                self.ple_save();
            }
            let unsaved = self.w.ple.unsaved();
            if btn(ui, if unsaved { Look::Neutral } else { Look::Ghost }, &tf!("{G_X}  Annuler les changements"), vec2(0.0, 34.0), unsaved)
                .on_hover_text(t!("Abandonne tout ce qui n'est pas sauvé et revient à la dernière version enregistrée"))
                .clicked()
            {
                self.ple_revert();
            }
            if btn(ui, Look::Neutral, &tf!("{G_BROADCAST}  Charger"), vec2(0.0, 34.0), !self.w.ple.edit.items.is_empty()).on_hover_text(t!("Envoyer cette playlist à l'antenne")).clicked() {
                self.w.ple.confirm_air = Some(self.w.ple.edit.clone());
            }
            if action(ui, Look::Ghost, G_NEW, t!("Nouvelle"), can.add) {
                // Rien ne se crée dans la corbeille.
                self.w.ple.list_tab %= 3;
                self.leave_playlist(None);
            }
            if action(ui, Look::Ghost, G_COPY, t!("Dupliquer"), can.add) {
                let mut p = self.w.ple.edit.clone();
                p.id = self.db.new_id();
                p.title = tf!("{} (copie)", p.title);
                // Au même horaire que l'original, l'une des deux ne passerait jamais : la copie attend le sien.
                let paused = std::mem::take(&mut p.scheduled) && p.kind == PlaylistKind::Scheduled;
                // La copie d'une playlist jetée est une playlist ordinaire, visible dans son onglet.
                if p.kind == PlaylistKind::Trashed {
                    p.kind = PlaylistKind::Scheduled;
                    self.w.ple.list_tab = 0;
                }
                p.binned_at.clear();
                p.binned_for.clear();
                p.last_fired.clear();
                self.w.ple.saved_snapshot = serde_json::to_string(&p).unwrap_or_default();
                self.w.ple.editing_id = Some(p.id);
                self.w.ple.edit = p.clone();
                self.w.ple.only.iter_mut().for_each(|o| _ = o.insert(p.id));
                self.status = if paused { tf!("« {} » enregistrée, inactive : choisissez son horaire, puis cochez « Active »", p.title) } else { tf!("« {} » enregistrée", p.title) };
                self.note_made(p.id);
                self.db.playlists.push(p);
                self.save();
            }
            if action(ui, Look::Ghost, G_TRASH, t!("Supprimer"), del_key.when(known)) {
                if let Some(id) = self.w.ple.editing_id {
                    self.ask_delete_playlists(vec![id]);
                }
            }
            if btn(ui, Look::Ghost, &tf!("{G_CSV}  Exporter CSV"), vec2(0.0, 30.0), true)
                .on_hover_text(t!("Exporte la playlist ou le modèle au format CSV compatible Excel (avec règles aléatoires)"))
                .clicked()
            {
                let out = crate::csv_io::export_playlist_csv(&self.w.ple.edit.items);
                crate::pick::new("ple_csv").add_filter("CSV", &["csv"]).set_file_name(format!("{}.csv", self.w.ple.edit.title)).write(move |p| match std::fs::write(p, out) {
                    Ok(()) => tf!("Playlist exportée : {}", p.display()),
                    Err(e) => tf!("Erreur d'export CSV : {e}"),
                });
            }
            {
                let go = btn(ui, Look::Ghost, &tf!("{G_IMPORT}  Importer CSV"), vec2(0.0, 30.0), key)
                    .on_hover_text(t!("Importe une playlist ou un modèle depuis un fichier CSV (modifié dans Excel)"))
                    .clicked();
                if let Some(p) = crate::pick::new(("ple_import", self.w.ple.editing_id)).add_filter("CSV", &["csv"]).file(go) {
                    match std::fs::read(&p).map_err(|e| e.to_string()).and_then(|b| crate::csv_io::parse_playlist_csv(&mut self.db, &b)) {
                        Ok(res) => {
                            let n = res.items.len();
                            self.w.ple.edit.items = res.items;
                            self.w.ple.edit.template_items.clear();
                            self.w.ple.sel = if n > 0 { Some(0) } else { None };
                            let mut parts = vec![tf!("{n} élément(s)")];
                            if res.matched_songs > 0 {
                                parts.push(tf!("{} chanson(s) liée(s)", res.matched_songs));
                            }
                            if res.matched_jingles > 0 {
                                parts.push(tf!("{} jingle(s) lié(s)", res.matched_jingles));
                            }
                            if res.random_rules > 0 {
                                parts.push(tf!("{} créneau(x) aléatoire(s)", res.random_rules));
                            }
                            self.status = tf!("CSV importé : {}", parts.join(", "));
                        }
                        Err(e) => {
                            self.status = tf!("Erreur d'import CSV : {e}");
                        }
                    }
                }
            }
        });
        let (mut hits, mut scroll_to) = (vec![], None);
        ui.horizontal_wrapped(|ui| {
            small_label(ui, t!("Durée"));
            ui.label(RichText::new(format!("{}h:{:02}m:{:02}s", (total / 3600.0) as u32, (total / 60.0) as u32 % 60, total as u32 % 60)).font(mono(13.0)).color(ACCENT_TEXT()));
            // Ce qui est déjà élaboré ne bouge plus : il faut d'abord « Rétablir modèle ».
            let has_rules = self.w.ple.edit.items.iter().any(PlaylistItem::undecided);
            if btn(ui, Look::Ghost, &tf!("{G_WAND}  Élaborer"), vec2(0.0, 30.0), draw_key.when(has_rules))
                .on_hover_text(if has_rules {
                    t!("Remplace les créneaux aléatoires par de vrais titres et jingles. Les modèles intégrés, eux, ne sont générés qu'à l'antenne.")
                } else {
                    t!("Aucun créneau aléatoire à élaborer — utilisez « Rétablir » pour revenir au modèle d'origine")
                })
                .clicked()
            {
                let mut rng = Rng::seeded();
                // Sauvegarde les créneaux d'origine avant la première élaboration
                if self.w.ple.edit.template_items.is_empty() {
                    self.w.ple.edit.template_items = self.w.ple.edit.items.clone();
                }
                // Heure du prochain passage, et playlists prévues autour, pour les règles Day part.
                let now = crate::ntp::now().timestamp();
                let dated = engine::next_airing(&self.w.ple.edit, now).and_then(|t| chrono::DateTime::from_timestamp(t, 0));
                let (at, played) = engine::plays_around(&self.db, &self.db.playlists, &self.w.ple.edit, now);
                let items = self.w.ple.edit.items.clone();
                let mut resolved = engine::resolve_items(&self.db, &mut rng, items, at, played, self.w.ple.edit.ignore_distance);
                for it in &mut resolved {
                    it.uid = self.db.new_id();
                }
                self.w.ple.edit.items = resolved;
                self.status = match dated {
                    Some(d) => {
                        let day = fmt_date(&d.with_timezone(&Local).format("%Y-%m-%d").to_string());
                        tf!("Créneaux élaborés pour le {day} — utilisez « Rétablir » pour revenir au modèle d'origine")
                    }
                    None => t!("Créneaux élaborés — utilisez « Rétablir » pour revenir au modèle d'origine").into(),
                };
            }
            let drawn = self.w.ple.edit.items.iter().filter(|i| i.drawn_song()).count();
            if btn(ui, Look::Ghost, &tf!("{G_DICE}  Désélaborer"), vec2(0.0, 30.0), draw_key.when(drawn > 0))
                .on_hover_text(t!("Remet en aléatoire les chansons tirées au sort, avec leurs critères. Tout le reste de la liste ne bouge pas."))
                .clicked()
            {
                self.w.ple.edit.items.iter_mut().for_each(PlaylistItem::undraw);
                self.status = tf!("{drawn} chanson(s) remise(s) en aléatoire");
            }
            let can_restore = !self.w.ple.edit.template_items.is_empty();
            if btn(ui, Look::Ghost, t!("Rétablir modèle"), vec2(0.0, 30.0), draw_key.when(can_restore))
                .on_hover_text(t!("Annule l'élaboration et remet les créneaux aléatoires d'origine"))
                .clicked()
            {
                self.w.ple.edit.items = std::mem::take(&mut self.w.ple.edit.template_items);
                self.status = t!("Modèle d'origine rétabli").into();
            }
            let wants_kb = ui.ctx().wants_keyboard_input();
            self.w.ple.sync_history(wants_kb || ui.input(|i| i.pointer.any_down()));
            let k_undo = draw_key.0 && !wants_kb && ui.input(|i| i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::Z));
            let k_redo = draw_key.0 && !wants_kb && ui.input(|i| i.modifiers.command && (i.key_pressed(egui::Key::Y) || (i.modifiers.shift && i.key_pressed(egui::Key::Z))));
            let can_undo = self.w.ple.can_undo();
            let can_redo = !self.w.ple.redo_stack.is_empty();
            if (btn(ui, Look::Ghost, &tf!("{G_LEFT}  Annuler"), vec2(0.0, 30.0), draw_key.when(can_undo))
                .on_hover_text(t!("Annuler la dernière modification (Ctrl+Z)"))
                .clicked()
                || k_undo)
                && self.w.ple.undo()
            {
                self.status = t!("Modification annulée").into();
            }
            if (btn(ui, Look::Ghost, &tf!("{G_RIGHT}  Rétablir"), vec2(0.0, 30.0), draw_key.when(can_redo))
                .on_hover_text(t!("Rétablir la modification annulée (Ctrl+Y)"))
                .clicked()
                || k_redo)
                && self.w.ple.redo()
            {
                self.status = t!("Modification rétablie").into();
            }
            if ui.available_size_before_wrap().x < 390.0 {
                ui.end_row();
            }
            (hits, scroll_to) = self.ple_search_bar(ui);
        });

        let conflicts = crate::ple_tools::find_schedule_conflicts(&self.w.ple.edit, self.w.ple.editing_id, &self.db.playlists);
        if !conflicts.is_empty() {
            ui.add_space(4.0);
            crate::ple_tools::schedule_conflict_banner(ui, &conflicts, false);
            ui.add_space(4.0);
        }

        let gw = w - 14.0;
        let widths = col_widths(&[34.0, 74.0, 38.0, -0.62, 56.0, 56.0, 64.0, 34.0, -0.38], gw);
        header_row(ui, &["", t!("Horaire"), "^#", t!("playlist|Objet"), t!("^Intro"), t!("^Outro"), t!("^Durée"), "", t!("Propriétés")], &widths, None);
        let mut t = self.w.ple.edit.start_minute as f64 * 60.0 + self.w.ple.edit.start_second as f64;
        let mut remove = None;
        let mut remove_sel = false;
        let mut restore_removed = false;
        let mut copy_sel = false;
        let mut paste_at: Option<usize> = None;
        let mut dup_sel = false;
        let mut dbl = None;
        let mut mv: Option<(usize, i32)> = None;
        let mut preview_sid: Option<u64> = None;
        let mut props_sid: Option<u64> = None;
        let mut preview_item_idx: Option<usize> = None;
        let mut props_item_idx: Option<usize> = None;
        let mut mix_idx: Option<usize> = None;
        let mut refrain_idx: Option<usize> = None;
        let mut insert_at_idx: Option<usize> = None;
        let mut send_top_idx: Option<usize> = None;
        let mut stream_open: Option<Option<u64>> = None;
        let mut edit_rand: Option<(usize, Vec<usize>)> = None;
        let mut edit_comment_idx: Option<usize> = None;
        let mut edit_voice_idx: Option<usize> = None;
        let mut action_idx: Option<usize> = None;
        let mut replace_idx: Option<usize> = None;
        let mut replace_rand_idx: Option<usize> = None;
        let mut hist_drop_to: Option<usize> = None;
        let mut drop_to: Option<usize> = None;
        let released = ui.input(|inp| inp.pointer.any_released());
        let colors = crate::colors::row_colors(&self.db, &self.w.ple.edit.items);
        let links = crate::model::bed_links(&self.w.ple.edit.items, false);
        let twice = if self.db.settings.no_double_jingles { crate::model::double_jingles(&self.w.ple.edit.items, false) } else { vec![] };
        self.w.ple.follow();
        egui::ScrollArea::vertical().id_salt("plegrid").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let n = self.w.ple.edit.items.len();
            if n == 0 {
                ui.add_space(12.0);
                note(ui, t!("Playlist vide : double-cliquez pour insérer un objet ou choisissez une liste à gauche."));
            }
            for i in 0..n {
                let it = &self.w.ple.edit.items[i];
                let voice = it.kind.is_voice() || it.kind == ItemKind::Bed;
                let model = it.kind == ItemKind::Template;
                let lost = model && !self.db.has_template(it);
                let (artist, name) = if model { (String::new(), it.title.clone()) } else { names(&it.title) };
                let is_sel = self.w.ple.sel_set.contains(&i);
                let resp = if it.kind == ItemKind::Comment {
                    widgets::comment_row(
                        ui,
                        &fmt_hms(t as i64),
                        &(i + 1).to_string(),
                        &it.title,
                        &widths,
                        is_sel,
                        ui.id().with(("ple", it.uid, i)),
                    )
                } else {
                    let est = seq_est.get(i).copied().flatten();
                    let len_str = if let Some((_, d)) = est {
                        dur(d)
                    } else if it.open_ended() {
                        it.open_label().into()
                    } else if voice {
                        format!("({})", dur(it.length()))
                    } else {
                        dur(it.length())
                    };
                    let (props_text, props_fg) = if lost {
                        (t!("Modèle supprimé : la ligne sera ignorée").to_string(), BAD())
                    } else if twice.contains(&i) {
                        (t!("Jingle de suite : supprimé à l'antenne (option activée dans Configuration > Général)").to_string(), BAD())
                    } else if let Some((ref_date, _)) = est {
                        let d_key = ref_date.format("%Y-%m-%d").to_string();
                        (tf!("Séquence horaire · {} (habillage inclus)", fmt_date(&d_key)), WARN())
                    } else {
                        (it.properties(), MUTED())
                    };
                    let props_cell = Cell::new(props_text.clone()).fg(props_fg);
                    let cells = [
                        Cell::icon(widgets::item_icon(it)),
                        Cell::num(fmt_hms(t as i64)),
                        Cell::num((i + 1).to_string()).fg(if voice { K_VOICE() } else { MUTED() }).center(),
                        Cell::song(artist, name).fg(if matches!(it.kind, ItemKind::Delay | ItemKind::Command) { MUTED() } else { SOFT() }),
                        Cell::voice(it.intro_shown().filter(|_| !twice.contains(&i)), INTRO()),
                        Cell::voice(it.outro_shown().filter(|_| !twice.contains(&i)), OUTRO()),
                        Cell::num(len_str).fg(if est.is_some() { WARN() } else { TEXT() }).center(),
                        Cell::new(if key.0 { G_X } else { lock::padlock() }).fg(FAINT()).center(),
                        props_cell,
                    ];
                    let r = crate::widgets::grid_row_on(ui, &cells, &widths, is_sel, ui.id().with(("ple", it.uid, i)), colors[i]);
                    if twice.contains(&i) {
                        widgets::row_alert(ui.painter(), r.rect, &widths, t!("Jingle de suite : supprimé à l'antenne"));
                    }
                    if !props_text.is_empty() && r.hovered() {
                        let px: f32 = widths[..8].iter().sum();
                        let prop_rect = Rect::from_min_size(r.rect.min + vec2(px, 0.0), vec2(widths[8], r.rect.height()));
                        if ui.input(|inp| inp.pointer.hover_pos()).is_some_and(|q| prop_rect.contains(q)) {
                            egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), ui.id().with(("pprop_tip", it.uid, i)), |ui| {
                                ui.set_max_width(420.0);
                                ui.label(RichText::new(&props_text).font(reg(12.0)).color(if props_fg == BAD() { BAD() } else { TEXT() }));
                            });
                        }
                    }
                    r
                };
                t += seq_est.get(i).copied().flatten().map(|(_, d)| d).unwrap_or_else(|| crate::app::advance(it, &self.w.ple.edit.items[i + 1..]));
                t += crate::app::waits_after(&self.w.ple.edit.items[i], t);
                widgets::paint_bed_link(ui.painter(), resp.rect, links[i]);
                if hits.contains(&i) {
                    ui.painter().rect_filled(resp.rect, 0.0, ACCENT_TEXT().gamma_multiply(0.14));
                }
                if scroll_to == Some(i) {
                    ui.scroll_to_rect(resp.rect, Some(egui::Align::Center));
                }
                let x0: f32 = widths[..7].iter().sum();
                let eli = Rect::from_min_size(resp.rect.min + vec2(x0, 0.0), vec2(widths[7], ROW_H));
                let on_eli = ui.input(|i| i.pointer.interact_pos()).is_some_and(|q| eli.contains(q));
                if on_eli && resp.hovered() {
                    if key.0 {
                        ui.painter().rect_filled(eli.shrink(4.0), 5.0, INTRO().0);
                        center(ui.painter(), eli, G_X, reg(12.5), BAD());
                    }
                }
                if resp.clicked() {
                    if on_eli {
                        remove = key.0.then_some(i);
                    } else {
                        let (ctrl, shift) = ui.input(|inp| (inp.modifiers.command, inp.modifiers.shift));
                        self.w.ple.click(i, ctrl, shift);
                    }
                }
                let it = &self.w.ple.edit.items[i];
                if key.0 && !on_eli && widgets::double_click(ui, &resp) {
                    dbl = Some(i);
                }
                if key.0 && !on_eli && resp.drag_started() {
                    if !self.w.ple.sel_set.contains(&i) {
                        self.w.ple.sel_set.clear();
                        self.w.ple.sel_set.insert(i);
                        self.w.ple.sel = Some(i);
                        self.w.ple.last_sel = Some(i);
                    }
                    self.w.ple.drag_row = Some(i);
                }
                if self.w.ple.drag_row.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                if key.0 && (self.w.ple.drag_row.is_some_and(|d| d != i) || self.drag_history.is_some()) && resp.contains_pointer() {
                    ui.painter().line_segment([resp.rect.left_top(), resp.rect.right_top()], Stroke::new(2.5_f32, ACCENT_TEXT()));
                    ui.painter().circle_filled(resp.rect.left_top(), 3.5, ACCENT_TEXT());
                    if released {
                        if self.drag_history.is_some() {
                            hist_drop_to = Some(i);
                        } else {
                            drop_to = Some(i);
                        }
                    }
                }
                resp.context_menu(|ui| {
                    compact_menu(ui, 170.0);
                    if !self.w.ple.sel_set.contains(&i) {
                        self.w.ple.sel_set.clear();
                        self.w.ple.sel_set.insert(i);
                        self.w.ple.sel = Some(i);
                    }
                    let count = self.w.ple.sel_set.len();
                    let label_sfx = if count > 1 { format!(" ({count})") } else { String::new() };
                    let can_preview = it.song_id.is_some()
                        || (it.kind == ItemKind::Stream && self.db.stream_of(it).is_some())
                        || !it.path.is_empty();
                    let can_props = it.has_props();
                    let can_mix = !matches!(
                        it.kind,
                        ItemKind::SequenceMarker | ItemKind::Command | ItemKind::Bed | ItemKind::Stream | ItemKind::Template | ItemKind::Comment
                    );
                    if menu_row(ui, tinted(Icon::Headphones), t!("Pré-écoute"), can_preview) {
                        if let Some(sid) = it.song_id {
                            preview_sid = Some(sid);
                        } else {
                            preview_item_idx = Some(i);
                        }
                        ui.close_menu();
                    }
                    if menu_row(ui, tinted(Icon::Props), t!("Propriétés"), can_props) {
                        if let Some(sid) = it.song_id {
                            props_sid = Some(sid);
                        } else if it.kind == ItemKind::Stream {
                            stream_open = Some(it.stream_id);
                        } else {
                            props_item_idx = Some(i);
                        }
                        ui.close_menu();
                    }
                    if menu_row(ui, tinted(Icon::Bed), t!("Mix"), can_mix) {
                        mix_idx = Some(i);
                        ui.close_menu();
                    }
                    if menu_row(ui, tinted(Icon::Editor), t!("Éditeur"), can_props) {
                        if let Some(sid) = it.song_id {
                            props_sid = Some(sid);
                        } else if it.kind == ItemKind::Stream {
                            stream_open = Some(it.stream_id);
                        } else {
                            props_item_idx = Some(i);
                        }
                        ui.close_menu();
                    }
                    if it.kind.is_voice() {
                        if menu_row(ui, tinted(Icon::Mic), t!("Régler le voice track…"), key) {
                            edit_voice_idx = Some(i);
                            ui.close_menu();
                        }
                    }
                    if it.kind == ItemKind::Comment {
                        if menu_row(ui, tinted(Icon::EditList), t!("Modifier le commentaire…"), key) {
                            edit_comment_idx = Some(i);
                            ui.close_menu();
                        }
                    }
                    if menu_row(ui, tinted(Icon::Command), t!("Action"), key.when(!matches!(it.kind, ItemKind::SequenceMarker | ItemKind::Template | ItemKind::Comment))) {
                        action_idx = Some(i);
                        ui.close_menu();
                    }
                    ui.separator();
                    if menu_row(ui, tinted(Icon::Insert), t!("Insérer ici"), key) {
                        insert_at_idx = Some(i);
                        ui.close_menu();
                    }
                    if let Some(all) = random_rows(&self.w.ple.edit.items, &self.w.ple.sel_set, i) {
                        let label = if it.rule.is_some() { t!("Modifier les paramètres...") } else { t!("Remplacer par un jingle aléatoire...") };
                        let sfx = if all.len() > 1 { format!(" ({})", all.len()) } else { String::new() };
                        if menu_row(ui, tinted(Icon::Props), &format!("{label}{sfx}"), key) {
                            edit_rand = Some((i, all));
                            ui.close_menu();
                        }
                    }
                    let can_replace = it.kind == ItemKind::Song && (it.song_id.is_some() || it.rule.is_some());
                    if menu_row(ui, tinted(Icon::Repeat), t!("Remplacer"), key) {
                        replace_idx = Some(i);
                        ui.close_menu();
                    }
                    if menu_row(ui, tinted(Icon::Shuffle), t!("Remplacer aléatoire"), key.when(can_replace)) {
                        replace_rand_idx = Some(i);
                        ui.close_menu();
                    }
                    if menu_row(ui, tinted(Icon::Refrain), t!("Ajouter le refrain avant"), key.when(crate::refrain::of(&self.db, it).is_some())) {
                        refrain_idx = Some(i);
                        ui.close_menu();
                    }
                    if menu_row(ui, tinted(Icon::SendTop), t!("Envoi vers n. 1"), key.when(i > 0)) {
                        send_top_idx = Some(i);
                        ui.close_menu();
                    }
                    ui.separator();
                    if menu_row(ui, tinted(Icon::Copy), &tf!("Copier{label_sfx}"), true) {
                        copy_sel = true;
                        ui.close_menu();
                    }
                    let can_paste = !self.w.ple.clipboard.is_empty();
                    if menu_row(ui, tinted(Icon::Paste), t!("Coller ici"), key.when(can_paste)) {
                        paste_at = Some(i);
                        ui.close_menu();
                    }
                    if menu_row(ui, tinted(Icon::Insert), &tf!("Dupliquer{label_sfx}"), key) {
                        dup_sel = true;
                        ui.close_menu();
                    }
                    ui.separator();
                    if menu_row(ui, (G_UP, SOFT()), t!("Monter"), key.when(i > 0)) {
                        mv = Some((i, -1));
                        ui.close_menu();
                    }
                    if menu_row(ui, (G_DOWN, SOFT()), t!("Descendre"), key.when(i + 1 < n)) {
                        mv = Some((i, 1));
                        ui.close_menu();
                    }
                    ui.separator();
                    if menu_row(ui, tinted(Icon::Cross), &tf!("Éliminer{label_sfx}"), key) {
                        remove_sel = true;
                        ui.close_menu();
                    }
                    if !self.w.ple.last_removed.is_empty() {
                        let rlabel = if self.w.ple.last_removed.len() == 1 {
                            t!("Rétablir le fichier éliminé").to_string()
                        } else {
                            tf!("Rétablir ({} éliminés)", self.w.ple.last_removed.len())
                        };
                        if menu_row(ui, tinted(Icon::Insert), &rlabel, key) {
                            restore_removed = true;
                            ui.close_menu();
                        }
                    }
                });
            }
            // Ligne d'ajout en bas : double-clic gauche pour insérer (comme à l'antenne)
            let (r, resp) = ui.allocate_exact_size(vec2(gw, ROW_H + 2.0), Sense::click());
            let r = r.shrink2(vec2(0.0, 2.0));
            let hov = resp.contains_pointer();
            ui.painter().rect_filled(r, 6.0, if hov { CARD() } else { PANEL() });
            left(ui.painter(), r.with_min_x(r.left() + widths[0]), &fmt_hms(t as i64), mono(12.0), MUTED());
            let tr = r.with_min_x(r.left() + widths[..3].iter().sum::<f32>());
            let add_hint = if key.0 && hints() { tf!("{G_PLUS}  Double-clic gauche pour insérer  ·  Ctrl/Maj+clic : sélection multiple") } else if key.0 { tf!("{G_PLUS}  Insérer") } else { lock::locked_label(t!("Verrouillé : consultation seule")) };
            left(ui.painter(), tr, &add_hint, reg(12.0), if hov && key.0 { TEXT() } else { MUTED() });
            if key.0 && widgets::double_click(ui, &resp) {
                self.w.insert_to_editor = true;
                self.w.insert_at = Some(n);
            }
            if key.0 && hov && (self.w.ple.drag_row.is_some() || self.drag_history.is_some()) {
                ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(2.5_f32, ACCENT_TEXT()));
                if released {
                    if self.drag_history.is_some() {
                        hist_drop_to = Some(n);
                    } else {
                        drop_to = Some(n);
                    }
                }
            }
            if !self.w.ple.clipboard.is_empty() || !self.w.ple.last_removed.is_empty() {
                resp.context_menu(|ui| {
                    compact_menu(ui, 210.0);
                    if !self.w.ple.clipboard.is_empty() && menu_row(ui, tinted(Icon::Paste), t!("Coller à la fin"), key) {
                        paste_at = Some(n);
                        ui.close_menu();
                    }
                    if !self.w.ple.last_removed.is_empty() {
                        let rlabel = if self.w.ple.last_removed.len() == 1 {
                            t!("Rétablir le fichier éliminé").to_string()
                        } else {
                            tf!("Rétablir ({} éliminés)", self.w.ple.last_removed.len())
                        };
                        if menu_row(ui, tinted(Icon::Insert), &rlabel, key) {
                            restore_removed = true;
                            ui.close_menu();
                        }
                    }
                });
            }
        });
        if copy_sel {
            let mut copied = vec![];
            for &idx in &self.w.ple.sel_set {
                if let Some(it) = self.w.ple.edit.items.get(idx) {
                    copied.push(it.clone());
                }
            }
            let cnt = copied.len();
            self.w.ple.clipboard = copied;
            self.status = tf!("{cnt} élément(s) copié(s)");
        }
        if let Some(at) = paste_at {
            let mut ins = self.w.ple.clipboard.clone();
            let pos = at.min(self.w.ple.edit.items.len());
            self.w.ple.sel_set.clear();
            for (k, mut it) in ins.drain(..).enumerate() {
                it.uid = self.db.new_id();
                self.w.ple.edit.items.insert(pos + k, it);
                self.w.ple.sel_set.insert(pos + k);
            }
            self.w.ple.sel = Some(pos);
        }
        if dup_sel {
            let idxs: Vec<usize> = self.w.ple.sel_set.iter().copied().collect();
            if let Some(&last) = idxs.last() {
                let mut clones = vec![];
                for idx in idxs {
                    if let Some(it) = self.w.ple.edit.items.get(idx) {
                        let mut c = it.clone();
                        c.uid = self.db.new_id();
                        clones.push(c);
                    }
                }
                let pos = (last + 1).min(self.w.ple.edit.items.len());
                self.w.ple.sel_set.clear();
                for (k, c) in clones.into_iter().enumerate() {
                    self.w.ple.edit.items.insert(pos + k, c);
                    self.w.ple.sel_set.insert(pos + k);
                }
                self.w.ple.sel = Some(pos);
            }
        }
        if released {
            if let (Some(hist_item), Some(to)) = (self.drag_history.take(), hist_drop_to) {
                let pos = to.min(self.w.ple.edit.items.len());
                self.w.ple.edit.items.insert(pos, hist_item);
                self.w.ple.sel = Some(pos);
                self.w.ple.sel_set.clear();
                self.w.ple.sel_set.insert(pos);
            } else if let (Some(from), Some(to)) = (self.w.ple.drag_row.take(), drop_to) {
                let mut moving: Vec<usize> = self.w.ple.sel_set.iter().copied().collect();
                if moving.is_empty() {
                    moving.push(from);
                }
                let moving_before = moving.iter().filter(|&&idx| idx < to).count();
                let mut extracted: Vec<PlaylistItem> = Vec::with_capacity(moving.len());
                for &idx in moving.iter().rev() {
                    if idx < self.w.ple.edit.items.len() {
                        extracted.push(self.w.ple.edit.items.remove(idx));
                    }
                }
                extracted.reverse();
                let insert_at = to.saturating_sub(moving_before).min(self.w.ple.edit.items.len());
                self.w.ple.sel_set.clear();
                for (k, item) in extracted.into_iter().enumerate() {
                    self.w.ple.edit.items.insert(insert_at + k, item);
                    self.w.ple.sel_set.insert(insert_at + k);
                }
                self.w.ple.sel = Some(insert_at);
                self.w.ple.last_sel = Some(insert_at);
            } else {
                self.w.ple.drag_row = None;
            }
        }
        if let Some(sid) = preview_sid {
            self.preview_song(sid);
        }
        if let Some(idx) = preview_item_idx {
            if let Some(it) = self.w.ple.edit.items.get(idx).cloned() {
                if it.kind == ItemKind::Stream && self.db.stream_of(&it).is_some() {
                    self.open_stream(it.stream_id, true);
                } else if it.kind.is_voice() {
                    self.open_voice(idx, true, true);
                } else if !it.path.is_empty() {
                    self.open_jingle_item_props(&it, true);
                    self.status = tf!("Pré-écoute : {}", it.title);
                }
            }
        }
        if let Some(sid) = props_sid {
            self.open_song_props(sid);
        }
        if let Some(idx) = props_item_idx {
            if let Some(it) = self.w.ple.edit.items.get(idx).cloned() {
                if it.kind == ItemKind::Jingle {
                    self.open_jingle_item_props(&it, false);
                } else if it.kind.is_voice() {
                    self.open_voice(idx, true, true);
                } else if !it.path.trim().is_empty() {
                    // Fond sonore, superposition, fichier : le son et ses points, comme pour la pré-écoute.
                    self.open_jingle_item_props(&it, false);
                } else {
                    self.w.item_props = Some(it.uid);
                }
            }
        }
        if let Some(idx) = mix_idx {
            self.open_mix_editor_in(idx, true);
        }
        if let Some(idx) = refrain_idx {
            self.add_refrain(idx, true);
        }
        if let Some(idx) = insert_at_idx {
            self.w.insert_to_editor = true;
            self.w.insert_at = Some(idx);
        }
        if let Some(idx) = send_top_idx {
            if idx < self.w.ple.edit.items.len() {
                let it = self.w.ple.edit.items.remove(idx);
                self.w.ple.edit.items.insert(0, it);
                self.w.ple.sel = Some(0);
                self.w.ple.sel_set.clear();
                self.w.ple.sel_set.insert(0);
            }
        }
        if let Some(idx) = action_idx {
            self.open_actions(idx, true);
        }
        if let Some(id) = stream_open {
            self.open_stream(id, false);
        }
        if let Some(idx) = edit_voice_idx {
            self.open_voice(idx, true, true);
        }
        if let Some(idx) = edit_comment_idx {
            if let Some(it) = self.w.ple.edit.items.get(idx) {
                self.w.comment_edit = Some(crate::windows::CommentEdit {
                    at: idx,
                    to_editor: true,
                    insert: false,
                    text: it.title.clone(),
                });
            }
        }
        if let Some((idx, all)) = edit_rand {
            if let Some(it) = self.w.ple.edit.items.get(idx) {
                if it.kind == ItemKind::Song {
                    self.w.rand_song = Some((idx, true, it.rule.clone().unwrap_or_default()));
                    self.w.rand_song_edit = all;
                } else {
                    // Un jingle déjà choisi : sa famille et son groupe sont proposés.
                    let own = || {
                        let j = self.db.jingles.iter().find(|j| !it.path.is_empty() && j.path.eq_ignore_ascii_case(&it.path))?;
                        let one = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty()).into_iter().collect();
                        Some(RandomRule::jingles(one(&j.family), one(&j.group)))
                    };
                    self.w.rand_jingle = Some((idx, true, it.rule.clone().or_else(own).unwrap_or_default()));
                    self.w.rand_jingle_edit = all;
                }
            }
        }
        if let Some(idx) = replace_idx {
            self.swap_at(idx, true);
            if self.view != View::Playlists {
                return;
            }
        }
        if let Some(idx) = replace_rand_idx {
            if let Some(item) = self.w.ple.edit.items.get(idx).cloned() {
                let mut rng = Rng::seeded();
                let now = crate::ntp::now().timestamp();
                let (start, mut played) = engine::plays_around(&self.db, &self.db.playlists, &self.w.ple.edit, now);
                let (planned, times) = engine::planned_plays(&self.db, &self.w.ple.edit.items, start);
                played.extend(planned);
                let t_at = times[idx.min(times.len() - 1)];
                let others: Vec<u64> = self.w.ple.edit.items.iter().filter_map(|i| i.song_id).collect();
                if let Some(next_item) = engine::pick_replacement_song(&mut self.db, &mut rng, &item, &played, t_at, None, &others, self.w.ple.edit.ignore_distance) {
                    self.status = tf!("Remplacé par : {}", next_item.title);
                    self.w.ple.edit.items[idx] = next_item;
                } else {
                    self.status = t!("Aucune autre chanson correspondante trouvée").into();
                }
            }
        }
        if let Some(i) = dbl {
            if let Some(it) = self.w.ple.edit.items.get(i).filter(|it| it.kind == ItemKind::Comment) {
                self.w.comment_edit = Some(crate::windows::CommentEdit {
                    at: i,
                    to_editor: true,
                    insert: false,
                    text: it.title.clone(),
                });
            } else {
                self.w.insert_to_editor = true;
                self.w.insert_at = Some(i);
            }
        }
        if let Some((i, d)) = mv {
            let j = i as i32 + d;
            if j >= 0 && (j as usize) < self.w.ple.edit.items.len() {
                self.w.ple.edit.items.swap(i, j as usize);
                self.w.ple.sel = Some(j as usize);
                self.w.ple.sel_set.clear();
                self.w.ple.sel_set.insert(j as usize);
            }
        }
        if remove_sel {
            let mut saved = vec![];
            let idxs: Vec<usize> = self.w.ple.sel_set.iter().copied().rev().collect();
            for idx in idxs {
                if idx < self.w.ple.edit.items.len() {
                    let it = self.w.ple.edit.items.remove(idx);
                    saved.push((idx, it));
                }
            }
            saved.sort_by_key(|(idx, _)| *idx);
            if !saved.is_empty() {
                self.w.ple.last_removed = saved;
            }
            self.w.ple.sel_set.clear();
            self.w.ple.sel = None;
        } else if let Some(i) = remove {
            if i < self.w.ple.edit.items.len() {
                let it = self.w.ple.edit.items.remove(i);
                self.w.ple.last_removed = vec![(i, it)];
                self.w.ple.removed(i);
            }
        }
        if restore_removed {
            let mut restored = std::mem::take(&mut self.w.ple.last_removed);
            restored.sort_by_key(|(idx, _)| *idx);
            let cnt = restored.len();
            self.w.ple.sel_set.clear();
            for (idx, it) in restored {
                let pos = idx.min(self.w.ple.edit.items.len());
                self.w.ple.edit.items.insert(pos, it);
                self.w.ple.sel_set.insert(pos);
                self.w.ple.sel = Some(pos);
            }
            self.status = if cnt == 1 {
                t!("Fichier rétabli avec tous ses paramètres").into()
            } else {
                tf!("{cnt} fichier(s) rétabli(s) avec tous leurs paramètres")
            };
        }
    }

    /// Permission d'enregistrer la playlist ouverte : sur place, ou en copie dans la rubrique affichée.
    pub(crate) fn ple_save_key(&self) -> Key {
        let here = self.w.ple.editing_id.filter(|id| self.db.playlists.iter().any(|p| p.id == *id && p.kind == self.w.ple.tab_kind()));
        match here {
            Some(id) => self.can_on(id, |l| l.playlists).edit,
            None => self.can(|l| l.playlists).add,
        }
    }

    pub(crate) fn ple_save(&mut self) {
        if !self.lock_says(self.ple_save_key()) {
            return;
        }
        let mut p = self.w.ple.edit.clone();
        let target_kind = self.w.ple.tab_kind();
        let now_str = crate::ntp::now().format("%Y-%m-%d %H:%M:%S").to_string();
        match self.w.ple.editing_id {
            Some(id) => {
                let existing_kind = self.db.playlists.iter().find(|x| x.id == id).map(|x| x.kind);
                if existing_kind == Some(target_kind) {
                    // Même onglet : mise à jour sur place + incrément de révision
                    p.id = id;
                    p.kind = target_kind;
                    p.rev = self.db.playlists.iter().find(|x| x.id == id).map(|x| x.rev).unwrap_or(p.rev).saturating_add(1);
                    p.updated_at = now_str;
                    if let Some(dst) = self.db.playlists.iter_mut().find(|x| x.id == id) {
                        *dst = p.clone();
                    }
                    self.status = tf!("« {} » enregistrée (rév. {})", p.title, p.rev);
                } else {
                    // Onglet différent : duplique dans l'onglet actif sans déplacer l'original
                    p.id = self.db.new_id();
                    p.kind = target_kind;
                    p.rev = 1;
                    p.updated_at = now_str;
                    self.w.ple.editing_id = Some(p.id);
                    self.note_made(p.id);
                    self.db.playlists.push(p.clone());
                    let tab_name = match target_kind {
                        PlaylistKind::Scheduled => t!("Playlists"),
                        PlaylistKind::Template => t!("Modèles"),
                        PlaylistKind::Archived => t!("Archives"),
                        PlaylistKind::Trashed => t!("Corbeille"),
                    };
                    self.status = tf!("Copie de « {} » enregistrée dans {}", p.title, tab_name);
                }
            }
            None => {
                p.id = self.db.new_id();
                p.kind = target_kind;
                p.rev = 1;
                p.updated_at = now_str;
                self.w.ple.editing_id = Some(p.id);
                self.note_made(p.id);
                self.db.playlists.push(p.clone());
            }
        }
        // Une playlist créée pendant que la liste est réduite s'y voit aussi.
        self.w.ple.only.iter_mut().for_each(|o| _ = o.insert(p.id));
        self.w.ple.edit.kind = target_kind;
        self.w.ple.edit.id = p.id;
        self.w.ple.edit.rev = p.rev;
        self.w.ple.edit.updated_at = p.updated_at;
        self.db.playlists.sort_by_key(|p| p.start_minute);
        self.w.ple.saved_snapshot = serde_json::to_string(&self.w.ple.edit).unwrap_or_default();
        self.save();
    }

    // ------------------------------------------------------------ Publicité
    pub fn spots_view(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            title(ui, t!("Publicité"));
            if let Some(s) = self.w.spot.sel_seq.and_then(|id| self.db.sequences.iter().find(|s| s.id == id)).filter(|_| self.w.spot.tab == 0) {
                small_label(ui, &tf!("Séquence {}  ·  {}  ·  durée {}", fmt_hms(s.time as i64), s.title, fmt_hms(self.db.sequence_duration(s) as i64)));
            }
        });
        let n = tf!("Séquences ({})", self.db.sequences.len());
        let tabs = [(0usize, n.as_str()), (1, t!("Objets")), (2, t!("Clients")), (3, t!("Planning")), (4, t!("Rapport")), (5, t!("Habillage"))];
        let w = ui.available_width().min(860.0);
        segmented(ui, &tabs, &mut self.w.spot.tab, w, 6);
        ui.add_space(4.0);
        match self.w.spot.tab {
            0 => self.spot_sequences(ui),
            1 => self.spot_objects(ui),
            2 => self.spot_clients(ui),
            3 => self.spot_planning(ui),
            4 => self.spot_report(ui),
            _ => self.spot_packaging(ui),
        }
    }

    fn spot_packaging(&mut self, ui: &mut Ui) {
        hint(
            ui,
            t!("Créez un ou plusieurs habillages (jingles, fichiers, chansons, créneaux aléatoires…) joués avant, entre chaque spot et après la publicité, puis choisissez l'habillage voulu dans chaque séquence."),
        );
        ui.add_space(6.0);

        // Si l'habillage sélectionné n'existe plus, revenir à « Par défaut ».
        if let Some(id) = self.w.spot.sel_packaging {
            if !self.db.ad_packagings.iter().any(|p| p.id == id) {
                self.w.spot.sel_packaging = None;
            }
        }
        let pkg_list = self.db.packaging_list();
        let cur_sel = self.w.spot.sel_packaging;
        let cur_label = pkg_list
            .iter()
            .find(|(id, _)| *id == cur_sel)
            .map(|(_, n)| n.clone())
            .unwrap_or_else(|| t!("Par défaut").to_string());

        ui.horizontal_wrapped(|ui| {
            small_label(ui, t!("Habillage"));
            let can = self.can_on(cur_sel.unwrap_or(0), |l| l.ads);
            let mut next_sel = cur_sel;
            egui::ComboBox::from_id_salt("spot_pkg_sel_combo")
                .selected_text(cur_label)
                .width(220.0)
                .show_ui(ui, |ui| {
                    for (id, label) in &pkg_list {
                        ui.selectable_value(&mut next_sel, *id, label);
                    }
                });
            if next_sel != cur_sel {
                self.w.spot.sel_packaging = next_sel;
            }
            if btn(ui, Look::Primary, &tf!("{G_PLUS}  Nouveau"), vec2(0.0, 30.0), can.add).clicked() {
                let id = self.db.new_id();
                self.note_made(id);
                let n = self.db.ad_packagings.len() + 1;
                self.db.ad_packagings.push(AdPackaging {
                    id,
                    name: tf!("Habillage {n}"),
                    ..Default::default()
                });
                self.w.spot.sel_packaging = Some(id);
                self.save();
            }
            if btn(ui, Look::Ghost, &tf!("{G_COPY}  Dupliquer"), vec2(0.0, 30.0), can.add).clicked() {
                let mut copy = self.db.packaging_by_id(self.w.spot.sel_packaging).clone();
                let id = self.db.new_id();
                self.note_made(id);
                let base_name = if self.w.spot.sel_packaging.is_none() {
                    t!("Par défaut").to_string()
                } else {
                    copy.name.clone()
                };
                copy.id = id;
                copy.name = tf!("{base_name} (copie)");
                self.db.ad_packagings.push(copy);
                self.w.spot.sel_packaging = Some(id);
                self.save();
            }
            if let Some(sel_id) = self.w.spot.sel_packaging {
                if let Some(p) = self.db.ad_packagings.iter_mut().find(|p| p.id == sel_id) {
                    lock::gate(ui, can.edit, |ui| field(ui, &mut p.name, 190.0, t!("Nom de l'habillage"), false));
                }
                if btn(ui, Look::Ghost, &tf!("{G_TRASH}  Supprimer"), vec2(0.0, 30.0), can.delete).clicked() {
                    self.db.ad_packagings.retain(|p| p.id != sel_id);
                    for seq in &mut self.db.sequences {
                        if seq.packaging_id == Some(sel_id) {
                            seq.packaging_id = None;
                        }
                    }
                    self.w.spot.sel_packaging = None;
                    self.status = t!("Habillage supprimé (les séquences associées reviennent à l'habillage par défaut)").into();
                    self.save();
                }
            }
        });
        ui.add_space(6.0);

        let sections = [
            (0, t!("Avant les publicités (intro)"), t!("Joué juste avant le premier spot de chaque séquence publicitaire.")),
            (1, t!("Entre chaque publicité"), t!("Joué entre deux spots consécutifs lorsqu'une séquence contient plusieurs publicités.")),
            (2, t!("Après les publicités (outro)"), t!("Joué juste après le dernier spot de chaque séquence publicitaire.")),
        ];
        self.packaging_sections(ui, self.w.spot.sel_packaging, sections);
    }

    /// Les trois listes d'un habillage : avant, entre, après.
    pub(crate) fn packaging_sections(&mut self, ui: &mut Ui, sel_pkg: Option<u64>, sections: [(u8, &str, &str); 3]) {
        let mut insert_req: Option<(u8, usize)> = None;
        let mut edit_props: Option<(u8, PlaylistItem)> = None;
        let key = self.pack_key();
        egui::ScrollArea::vertical().id_salt("spot_packaging_scroll").auto_shrink([false, false]).show(ui, |ui| {
            for (slot, title_txt, desc) in sections {
                let pkg = self.db.active_packaging_mut(sel_pkg);
                let list = match slot {
                    0 => &mut pkg.before,
                    1 => &mut pkg.between,
                    _ => &mut pkg.after,
                };
                let mut remove_idx: Option<usize> = None;
                let mut move_up: Option<usize> = None;
                let mut move_down: Option<usize> = None;
                card().show(ui, |ui| {
                    ui.set_width((ui.available_width() - 8.0).max(320.0));
                    ui.horizontal(|ui| {
                        heading(ui, title_txt);
                        right(ui, |ui| {
                            if btn(ui, Look::Primary, &tf!("{G_PLUS}  Insérer"), vec2(0.0, 30.0), key).clicked() {
                                insert_req = Some((slot, list.len()));
                            }
                        });
                    });
                    small_hint(ui, desc);
                    ui.add_space(4.0);
                    if list.is_empty() {
                        small_label(ui, t!("Aucun élément défini — cliquez sur « Insérer » pour ajouter un habillage."));
                    } else {
                        let len = list.len();
                        for (i, it) in list.iter().enumerate() {
                            let can_mix = !it.path.is_empty() || (it.song_id.is_some() && it.rule.is_none());
                            let row = ui.horizontal(|ui| {
                                let g = kind_icon(it.kind);
                                let (gr, _) = ui.allocate_exact_size(vec2(20.0, 24.0), Sense::hover());
                                crate::widgets::draw_glyph(ui.painter(), gr, g, 14.0);
                                ui.label(RichText::new(it.kind.label()).font(reg(11.5)).color(MUTED()));
                                ui.label(RichText::new(&it.title).font(bold(12.5)).color(TEXT()));
                                if it.length() > 0.0 {
                                    ui.label(RichText::new(fmt_hms(it.length() as i64)).font(mono(11.5)).color(SOFT()));
                                }
                                right(ui, |ui| {
                                    if btn(ui, Look::Ghost, G_TRASH, vec2(28.0, 26.0), key)
                                        .on_hover_text(t!("Retirer"))
                                        .clicked()
                                    {
                                        remove_idx = Some(i);
                                    }
                                    if btn(ui, Look::Ghost, G_DOWN, vec2(28.0, 26.0), key.when(i + 1 < len))
                                        .on_hover_text(t!("Descendre"))
                                        .clicked()
                                    {
                                        move_down = Some(i);
                                    }
                                    if btn(ui, Look::Ghost, G_UP, vec2(28.0, 26.0), key.when(i > 0))
                                        .on_hover_text(t!("Monter"))
                                        .clicked()
                                    {
                                        move_up = Some(i);
                                    }
                                });
                            });
                            let left_rect = egui::Rect::from_min_max(
                                row.response.rect.min,
                                egui::pos2((row.response.rect.max.x - 102.0).max(row.response.rect.min.x), row.response.rect.max.y),
                            );
                            let resp = ui.interact(left_rect, ui.id().with(("ad_pkg_row", slot, i, it.uid)), Sense::click());
                            if resp.hovered() {
                                ui.painter().rect_filled(left_rect, 4.0, ACCENT().gamma_multiply(0.08));
                            }
                            if can_mix && resp.double_clicked() {
                                edit_props = Some((slot, it.clone()));
                            }
                            resp.context_menu(|ui| {
                                compact_menu(ui, 240.0);
                                if menu_row(ui, tinted(Icon::Props), t!("Propriétés / Points de mix"), can_mix) {
                                    edit_props = Some((slot, it.clone()));
                                    ui.close_menu();
                                }
                                ui.separator();
                                if menu_row(ui, (G_UP, TEXT()), t!("Monter"), key.when(i > 0)) {
                                    move_up = Some(i);
                                    ui.close_menu();
                                }
                                if menu_row(ui, (G_DOWN, TEXT()), t!("Descendre"), key.when(i + 1 < len)) {
                                    move_down = Some(i);
                                    ui.close_menu();
                                }
                                ui.separator();
                                if menu_row(ui, (G_TRASH, BAD()), t!("Retirer"), key) {
                                    remove_idx = Some(i);
                                    ui.close_menu();
                                }
                            });
                        }
                    }
                });
                if let Some(i) = remove_idx {
                    list.remove(i);
                } else if let Some(i) = move_up {
                    if i > 0 {
                        list.swap(i - 1, i);
                    }
                } else if let Some(i) = move_down {
                    if i + 1 < list.len() {
                        list.swap(i, i + 1);
                    }
                }
                ui.add_space(6.0);
            }
        });
        if let Some((slot, it)) = edit_props {
            let uid = it.uid;
            // Un fichier qui a sa fiche dans les jingles s'y règle, d'où qu'on l'ouvre.
            let sheet = it.external() && !it.passes_over() && self.db.jingles.iter().any(|j| crate::model::same_path(&j.path, &it.path));
            if it.kind == ItemKind::Jingle || sheet {
                self.open_jingle_item_props(&PlaylistItem { kind: ItemKind::Jingle, ..it.clone() }, false);
                if let Some(ps) = &mut self.w.props {
                    ps.ad_pkg_target = Some((slot, uid));
                }
            } else {
                let song = it
                    .song_id
                    .and_then(|id| self.db.song(id).cloned())
                    .or_else(|| {
                        if !it.path.is_empty() {
                            self.db.songs.iter().find(|s| s.path.eq_ignore_ascii_case(&it.path)).cloned()
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| Song {
                        id: 0,
                        title: it.title.clone(),
                        path: it.path.clone(),
                        duration: it.marks.end.max(0.0),
                        marks: it.marks.clone(),
                        fade_out: it.fade_out,
                        lufs: it.lufs,
                        peak: it.peak,
                        ..Default::default()
                    });
                let mut ps = PropsState::new(song);
                ps.ad_pkg_target = Some((slot, uid));
                self.w.props = Some(ps);
            }
        }
        if let Some((slot, pos)) = insert_req {
            self.w.insert_ad_slot = Some(slot);
            self.w.insert_to_editor = false;
            self.w.insert_at = Some(pos);
        }
    }

    fn selected_sequence(&self) -> Option<Sequence> {
        self.w.spot.sel_seq.and_then(|id| self.db.sequences.iter().find(|s| s.id == id)).cloned()
    }

    fn duplicate_selected_sequences(&mut self, planned: bool) {
        let today = crate::ntp::now().format("%Y-%m-%d").to_string();
        let made = self.db.duplicate_sequences(&self.w.spot.multi.seqs, planned.then_some(today.as_str()));
        made.iter().for_each(|id| self.note_made(*id));
        let time = |id: &u64| self.db.sequences.iter().find(|s| s.id == *id).map(|s| fmt_hms(s.time as i64)).unwrap_or_default();
        self.status = match made.as_slice() {
            [] => return,
            [one] => tf!("Séquence dupliquée à {}", time(one)),
            many => tf!("{} séquences dupliquées", many.len()),
        };
        self.w.spot.sel_seq = made.first().copied();
        self.w.spot.multi.seqs = made.into_iter().collect();
    }

    fn spot_sequences(&mut self, ui: &mut Ui) {
        let order: Vec<u64> = self.db.sequences.iter().map(|s| s.id).collect();
        crate::ads::keep_selection(ui, &mut self.w.spot.sel_seq, &mut self.w.spot.multi.seqs, &order);
        // Insérer et copier ne portent que sur une séquence à la fois.
        let has = self.w.spot.multi.seqs.len() == 1;
        let can = self.can_on_all(self.w.spot.multi.seqs.iter().copied(), |l| l.ads);
        // Barre d'actions.
        ui.horizontal_wrapped(|ui| {
            if action(ui, Look::Primary, G_PLUS, t!("Nouvelle séquence horaire"), can.add) {
                let id = self.db.new_id();
                self.note_made(id);
                let sod = chrono::Timelike::num_seconds_from_midnight(&crate::ntp::now());
                self.db.sequences.push(Sequence { id, time: (sod / 900 + 1) * 900 % 86400, ..Default::default() });
                self.db.sequences.sort_by_key(|s| s.time);
                self.w.spot.sel_seq = Some(id);
                self.w.spot.copy_until = 23 * 3600 + 45 * 60;
                self.w.spot.copy_every = 60;
            }
            if btn(ui, Look::Neutral, &tf!("{G_BROADCAST}  Insérer maintenant"), vec2(0.0, 34.0), has && !self.engine.block).on_hover_text(t!("Place la séquence en tête de la playlist à l'antenne")).clicked() {
                if let Some(seq) = self.selected_sequence() {

                    let today = crate::ntp::now().format("%Y-%m-%d").to_string();
                    let hour = chrono::Timelike::hour(&crate::ntp::now()) as usize;
                    let wd = chrono::Datelike::weekday(&crate::ntp::now()).num_days_from_monday() as usize;
                    let items = self.engine.build_sequence_items(&mut self.db, &seq, &today, hour, wd);
                    if items.iter().any(|i| i.kind == ItemKind::Spot) {
                        let at = self.engine.next_place(&self.db.queue);
                        self.db.queue.splice(at..at, items);
                    } else {
                        self.status = tf!("« {} » : aucune publicité à diffuser en ce moment", seq.title);
                    }
                }
            }
            if btn(ui, Look::Ghost, &tf!("{G_COPY}  Copier"), vec2(0.0, 34.0), can.add.when(has)).on_hover_text(t!("Copie la séquence au prochain quart d'heure libre, sans les passages programmés")).clicked() {
                self.duplicate_selected_sequences(false);
            }
            let m = &mut self.w.spot.multi;
            if crate::ads::delete_button(ui, &mut m.ask, &m.seqs, t!("Supprimer"), t!("séquences"), false, can.delete) {
                self.db.remove_sequences(&m.seqs);
                self.w.spot.sel_seq = None;
            }
            if action(ui, Look::Ghost, G_CSV, t!("Exporter .csv"), true) {

                {
                    use crate::csv_io::csv_escape;
                    let mut out = format!("\u{FEFF}{}\r\n", t!("Horaire;Titre;Commentaire;Semaine;Début;Fin;Durée;Objets"));
                    for s in &self.db.sequences {
                        out.push_str(&format!("{};{};{};{};{};{};{:.0};{}\r\n", fmt_hms(s.time as i64), csv_escape(&s.title), csv_escape(&s.comment), csv_escape(&days_label(&s.days)), s.start_date, s.end_date, self.db.sequence_duration(s), s.spot_ids.len()));
                    }
                    crate::pick::new("seq_csv").set_file_name("sequences.csv").write(move |p| match std::fs::write(p, out) {
                        Ok(()) => tf!("Exporté : {}", p.display()),
                        Err(e) => tf!("Erreur export CSV : {e}"),
                    });
                }
            }
        });
        ui.add_space(2.0);
        let spot_list: Vec<(u64, String, f64)> = self.db.spots.iter().map(|s| (s.id, format!("{} - {}", self.db.client_name(s.client_id), s.title), s.length())).collect();
        let mut clicked = None;
        let (mut copy, mut see) = (false, false);
        let mut done = None;
        let mut right_clicked = None;
        let mut act = None;
        let sel_seq = self.w.spot.sel_seq;
        let today = crate::ntp::now().format("%Y-%m-%d").to_string();
        let planned_seqs: HashSet<u64> = self.db.spot_plan.iter().filter(|p| p.date >= today).map(|p| p.seq_id).collect();
        // Passages à venir programmés dans la séquence choisie depuis les fiches client.
        let mut coming: Vec<Placement> = self.db.spot_plan.iter().filter(|p| Some(p.seq_id) == sel_seq && p.date >= today).cloned().collect();
        coming.sort_by(|a, b| a.date.cmp(&b.date));
        let coming: Vec<(String, String)> = coming.into_iter().map(|p| (fmt_date(&p.date), self.db.ad_label(p.spot_id))).collect();
        let pkg_list = self.db.packaging_list();
        let mut seq_titles: Vec<String> = vec![];
        for s in &self.db.sequences {
            let trimmed = s.title.trim();
            if !trimmed.is_empty() && !seq_titles.iter().any(|t| crate::ads::same_name(t, trimmed)) {
                seq_titles.push(trimmed.to_string());
            }
        }
        seq_titles.sort_by_key(|t| t.to_lowercase());
        let db = &mut self.db;
        let spot = &mut self.w.spot;
        let area = ui.available_rect_before_wrap();
        let side = if area.width() > 1200.0 { 420.0 } else { 350.0 };
        let list = area.with_max_x(area.right() - side - 12.0);
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("seq_list").max_rect(list), |ui| {
            let widths = if list.width() > 800.0 {
                col_widths(&[34.0, 74.0, -1.1, -1.0, -0.9, 74.0, 74.0, 56.0, 52.0, -1.1], list.width() - 14.0)
            } else {
                // À l'étroit, commentaire et propriétés se lisent dans le panneau de droite.
                col_widths(&[34.0, 74.0, -1.1, 0.01, -0.9, 68.0, 68.0, 52.0, 52.0, 0.01], list.width() - 14.0)
            };
            let roomy = list.width() > 800.0;
            let (com, prop) = if roomy { (t!("Commentaire"), t!("Propriétés")) } else { ("", "") };
            header_row(ui, &["", t!("Horaire"), t!("Titre"), com, t!("Semaine"), t!("^Début"), t!("^Fin"), t!("^Durée"), t!("^Objets"), prop], &widths, None);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            egui::ScrollArea::vertical().id_salt("seqs").auto_shrink([false, false]).show_rows(ui, ROW_H, db.sequences.len(), |ui, range| {
                for i in range {
                    let s = &db.sequences[i];
                    let c = |c: Color32| if s.enabled { c } else { FAINT() };
                    let placed = db.placed_in(s.id, &today);
                    let extra: f64 = placed.iter().filter(|x| !s.spot_ids.contains(x)).map(|x| db.ad_seconds(*x, &today)).sum();
                    let count = placed.len().to_string();
                    let props = tf!(
                        "Liner: {}{}{}{}",
                        s.liner,
                        if s.forced { t!(" - Forcée") } else { "" },
                        if s.rotation { t!(" - Rotation") } else { "" },
                        if s.group_rotation { t!(" - Alternance") } else { "" }
                    );
                    let cells = [
                        Cell::icon((widgets::glyph(Icon::Spot), c(WARN()))),
                        Cell::num(fmt_hms(s.time as i64)).fg(c(TEXT())),
                        Cell::new(s.title.clone()).bold().fg(c(TEXT())),
                        Cell::new(s.comment.clone()).fg(c(MUTED())),
                        Cell::new(days_label(&s.days)).fg(c(SOFT())),
                        Cell::num(fmt_date(&s.start_date)).fg(c(MUTED())).center(),
                        Cell::num(fmt_date(&s.end_date)).fg(c(MUTED())).center(),
                        Cell::num(dur(db.sequence_duration(s) + extra)).fg(c(TEXT())).center(),
                        Cell::num(count).fg(c(ACCENT_TEXT())).center(),
                        Cell::new(props).fg(c(MUTED())),
                    ];
                    let resp = grid_row(ui, &cells, &widths, spot.multi.seqs.contains(&s.id), ui.id().with(("seq", s.id)));
                    if resp.clicked() {
                        clicked = Some(s.id);
                    }
                    if resp.secondary_clicked() {
                        right_clicked = Some(s.id);
                    }
                    let of = |id: u64| id == s.id || (spot.multi.seqs.contains(&s.id) && spot.multi.seqs.contains(&id));
                    let planned = planned_seqs.iter().any(|id| of(*id));
                    act = crate::ads::seq_menu(&resp, &spot.multi.seqs, s.id, planned, can).or(act);
                }
            });
        });
        let panel = area.with_min_x(area.right() - side);
        ui.painter().rect_filled(panel, 10.0, PANEL());
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("seq_edit").max_rect(panel.shrink(14.0)), |ui| {
            egui::ScrollArea::vertical().id_salt("seq_edit").auto_shrink([false, false]).show(ui, |ui| {
                let w = side - 40.0;
                ui.set_max_width(w);
                let half = (w - 12.0) / 2.0;
                if spot.multi.seqs.len() > 1 {
                    done = lock::sheet(ui, can.edit, |ui| crate::ads::seq_bulk(ui, w, db, &mut spot.multi, &spot_list));
                    return;
                }
                let Some(seq) = sel_seq.and_then(|id| db.sequences.iter_mut().find(|s| s.id == id)) else {
                    note(ui, t!("Choisissez une séquence dans la liste pour la modifier."));
                    return;
                };
                lock::sheet(ui, can.edit, |ui| {
                ui.horizontal(|ui| {
                    form(ui, t!("Horaire"), |ui| time_edit(ui, &mut seq.time, true));
                    ui.add_space(8.0);
                    form(ui, "", |ui| check(ui, &mut seq.enabled, t!("Active")));
                });
                form(ui, t!("Titre de la séquence"), |ui| editable_combo(ui, "seq_title_combo", &mut seq.title, &seq_titles, w));
                form(ui, t!("Commentaire"), |ui| field(ui, &mut seq.comment, w, "", false));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    date_field(ui, t!("Date de début"), &mut seq.start_date, half);
                    date_field(ui, t!("Date de fin"), &mut seq.end_date, half);
                });
                form(ui, t!("Jours"), |ui| days_edit(ui, &mut seq.days));
                form(ui, t!("Habillage (intro / entre / outro)"), |ui| {
                    let cur_pkg_label = pkg_list
                        .iter()
                        .find(|(id, _)| *id == seq.packaging_id)
                        .map(|(_, n)| n.clone())
                        .unwrap_or_else(|| t!("Par défaut").to_string());
                    egui::ComboBox::from_id_salt(("seq_pkg", seq.id))
                        .selected_text(cur_pkg_label)
                        .width(w)
                        .show_ui(ui, |ui| {
                            for (id, label) in &pkg_list {
                                ui.selectable_value(&mut seq.packaging_id, *id, label);
                            }
                        });
                });
                form(ui, t!("Mode"), |ui| {
                    egui::ComboBox::from_id_salt(("seq_timing", seq.id))
                        .selected_text(seq.timing.label())
                        .width(w)
                        .show_ui(ui, |ui| {
                            for mode in EventTiming::ALL {
                                ui.selectable_value(&mut seq.timing, mode, mode.label());
                            }
                        });
                });
                if seq.timing == EventTiming::AtPosition {
                    form(ui, t!("Position dans la liste"), |ui| {
                        ui.horizontal(|ui| {
                            if seq.position < 1 {
                                seq.position = 1;
                            }
                            ui.add_sized(vec2(68.0, 28.0), egui::DragValue::new(&mut seq.position).range(1..=200));
                            ui.label(RichText::new(t!("(si trop loin, ajouté à la fin)")).font(reg(11.0)).color(MUTED()));
                        });
                    });
                }
                check(ui, &mut seq.forced, t!("Diffusion forcée (coupe la chanson)"));
                if !seq.forced && seq.timing != EventTiming::Overlay {
                    form(ui, t!("Délai max avant forçage"), |ui| {
                        ui.horizontal(|ui| {
                            ui.add_sized(vec2(72.0, 28.0), egui::DragValue::new(&mut seq.max_wait_secs).range(0..=3600).suffix(" s"));
                            ui.label(RichText::new(t!("(0 = sans forçage)")).font(reg(11.0)).color(MUTED()));
                        });
                    });
                }
                check(ui, &mut seq.rotation, t!("Rotation interne (ordre des spots)"));
                small_hint(
                    ui,
                    t!("Fait tourner aléatoirement l'ordre des spots à l'intérieur de cette séquence."),
                );
                check(ui, &mut seq.group_rotation, t!("Alterner les horaires (même nom)"));
                small_hint(
                    ui,
                    t!("Attention : inverse chaque jour les spots entre les séquences actives portant le même nom pour varier leurs heures de passage, ce qui ne respecte plus les horaires programmés à une date spécifique."),
                );
                });
                ui.add_space(6.0);
                see = push(ui, t!("Voir ce que contient cette plage"));
                ui.add_space(6.0);
                heading(ui, t!("Passages programmés à venir"));
                if coming.is_empty() {
                    note(ui, t!("Aucun. Ils se choisissent date par date dans l'onglet Clients."));
                }
                for (date, name) in coming.iter().take(8) {
                    ui.add(egui::Label::new(RichText::new(format!("{date}   {name}")).font(reg(12.0)).color(SOFT())).truncate());
                }
                if coming.len() > 8 {
                    note(ui, &tf!("et {} autres", coming.len() - 8));
                }
                ui.add_space(6.0);
                heading(ui, t!("Copier cette séquence"));
                lock::gate(ui, can.add, |ui| ui.horizontal_wrapped(|ui| {
                    ui.label(t!("toutes les"));
                    ui.add_sized(vec2(72.0, 28.0), egui::DragValue::new(&mut spot.copy_every).range(5..=720).suffix(t!(" min")));
                    ui.label(t!("jusqu'à"));
                    time_edit(ui, &mut spot.copy_until, false);
                    copy = btn(ui, Look::Neutral, t!("Copier"), vec2(0.0, 30.0), can.add).clicked();
                }));
            });
        });
        if let Some(id) = clicked {
            crate::ads::pick(ui, &mut self.w.spot.sel_seq, &mut self.w.spot.multi.seqs, &order, id);
        }
        if let Some(id) = right_clicked.filter(|id| !self.w.spot.multi.seqs.contains(id)) {
            self.w.spot.sel_seq = Some(id);
            self.w.spot.multi.seqs = HashSet::from([id]);
        }
        match act {
            Some(a @ (RowAct::Duplicate | RowAct::DuplicatePlanned)) => self.duplicate_selected_sequences(a == RowAct::DuplicatePlanned),
            Some(RowAct::Delete) => {
                let m = &mut self.w.spot.multi;
                // Plusieurs lignes ou des passages programmés : même confirmation que le bouton.
                if m.seqs.len() > 1 || self.db.spot_plan.iter().any(|p| m.seqs.contains(&p.seq_id)) {
                    m.ask = Some(m.seqs.clone());
                    self.status = t!("Suppression à confirmer en haut de la liste").into();
                } else {
                    self.db.remove_sequences(&m.seqs);
                    self.w.spot.sel_seq = None;
                    self.status = t!("Séquence supprimée").into();
                }
            }
            None => {}
        }
        if let Some(m) = done {
            self.status = m;
        }

        if see {
            (self.w.spot.tab, self.w.spot.all_spots, self.w.spot.content_day) = (1, false, 0);
        }
        if copy {
            if let Some(src) = self.w.spot.sel_seq.and_then(|id| self.db.sequences.iter().find(|s| s.id == id)).cloned() {
                let every = self.w.spot.copy_every.max(5) * 60;
                let mut t = src.time + every;
                while t <= self.w.spot.copy_until && t < 86400 {
                    let mut c = src.clone();
                    c.id = self.db.new_id();
                    self.note_made(c.id);
                    c.time = t;
                    c.last_fired.clear();
                    self.db.sequences.push(c);
                    t += every;
                }
                self.db.sequences.sort_by_key(|s| s.time);
            }
        }
    }

    fn spot_objects(&mut self, ui: &mut Ui) {
        segmented(ui, &[(false, t!("Contenu d'une plage")), (true, t!("Toutes les publicités"))], &mut self.w.spot.all_spots, 420.0, 2);
        ui.add_space(4.0);
        let clients: Vec<(u64, String)> = self.db.clients.iter().map(|c| (c.id, c.name.clone())).collect();
        let all = self.w.spot.all_spots;
        if !all {
            self.content_bar(ui);
        }
        let content = if all { None } else { self.content_lines() };
        let order: Vec<u64> = match &content {
            _ if all => self.db.spots.iter().filter(|s| self.w.spot.filter_client.map_or(true, |c| s.client_id == c)).map(|s| s.id).collect(),
            Some((_, lines, _)) => lines.iter().filter_map(|l| l.spot).collect(),
            None => vec![],
        };
        crate::ads::keep_selection(ui, &mut self.w.spot.sel_spot, &mut self.w.spot.multi.spots, &order);
        let can = self.can_on_all(self.w.spot.multi.spots.iter().copied(), |l| l.ads);
        if all {
            ui.horizontal_wrapped(|ui| {
                if action(ui, Look::Primary, G_PLUS, t!("Nouvel objet"), can.add) {
                    let id = self.db.new_id();
                    self.note_made(id);
                    let client_id = self.w.spot.filter_client.or(self.db.clients.first().map(|c| c.id)).unwrap_or(0);
                    let today = crate::ntp::now().format("%Y-%m-%d").to_string();
                    self.db.spots.push(Spot { id, client_id, start_date: today, ..Default::default() });
                    self.w.spot.sel_spot = Some(id);
                }
                {
                    let go = action(ui, Look::Neutral, G_IMPORT, t!("Importer"), can.add);
                    if let Some(files) = crate::pick::audio("spots").files(go) {
                        let today = crate::ntp::now().format("%Y-%m-%d").to_string();
                        let client_id = self.w.spot.filter_client.or(self.db.clients.first().map(|c| c.id)).unwrap_or(0);
                        for f in files {
                            let path = f.to_string_lossy().to_string();
                            let id = self.db.new_id();
                            self.note_made(id);
                            let d = crate::audio::quick_duration(&path).unwrap_or(30.0);
                            self.db.spots.push(Spot { id, client_id, title: f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(), path, duration: d, start_date: today.clone(), ..Default::default() });
                        }
                    }
                }
                let m = &mut self.w.spot.multi;
                if crate::ads::delete_button(ui, &mut m.ask, &m.spots, t!("Supprimer"), t!("objets"), false, can.delete) {
                    self.db.remove_spots(&m.spots.iter().copied().collect::<Vec<_>>());
                    self.w.spot.sel_spot = None;
                }
                // Ceux de la liste affichée, donc du client choisi, et après confirmation.
                let today = crate::ntp::now().format("%Y-%m-%d").to_string();
                let client = self.w.spot.filter_client;
                let expired: std::collections::HashSet<u64> = self.db.spots.iter().filter(|s| !s.end_date.is_empty() && s.end_date < today && client.is_none_or(|c| s.client_id == c)).map(|s| s.id).collect();
                let key = self.can(|l| l.ads).delete;
                if crate::ads::delete_button(ui, &mut self.w.spot.multi.old, &expired, t!("Supprimer objets échus"), t!("objets"), true, key) {
                    self.db.remove_spots(&expired.iter().copied().collect::<Vec<_>>());
                    self.status = tf!("{} publicité(s) périmée(s) supprimée(s)", expired.len());
                }
                ui.add_space(8.0);
                small_label(ui, t!("Visualiser"));
                let cname = self.w.spot.filter_client.map(|id| self.db.client_name(id)).unwrap_or_else(|| t!("Tous les clients").into());
                egui::ComboBox::from_id_salt("spf").selected_text(cname).width(200.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.w.spot.filter_client, None, t!("Tous les clients"));
                    for (id, n) in &clients {
                        ui.selectable_value(&mut self.w.spot.filter_client, Some(*id), n);
                    }
                });
            });
        }
        ui.add_space(2.0);
        let today = crate::ntp::now().format("%Y-%m-%d").to_string();
        let mut clicked = None;
        let mut right_clicked = None;
        let mut act = None;
        let area = ui.available_rect_before_wrap();
        let side = if area.width() > 1200.0 { 420.0 } else { 350.0 };
        let list = area.with_max_x(area.right() - side - 12.0);
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("obj_list").max_rect(list), |ui| {
            if !all {
                let Some((seq, lines, notes)) = &content else {
                    note(ui, t!("Aucune séquence publicitaire configurée."));
                    return;
                };
                let (n, secs) = crate::ads_content::totals(lines);
                ui.label(RichText::new(tf!("{} publicité(s)  ·  {} au total", n, fmt_hms(secs.round() as i64))).font(bold(13.0)).color(TEXT()));
                for x in notes {
                    ui.label(RichText::new(x).font(reg(12.0)).color(WARN()));
                }
                if n == 0 {
                    note(ui, t!("Aucune publicité ne passe dans cette plage ce jour-là."));
                }
                ui.add_space(4.0);
                if !lines.is_empty() {
                    clicked = crate::ads_content::table(ui, "content", lines, seq.time, false, |id| self.w.spot.multi.spots.contains(&id));
                }
                return;
            }
            let widths = col_widths(&[34.0, -1.2, -1.4, 58.0, 74.0, 74.0, -0.9, 66.0, 46.0, 50.0], list.width() - 14.0);
            header_row(ui, &["", t!("Client"), t!("Titre"), t!("^Durée"), t!("^Début"), t!("^Fin"), t!("Jours"), t!("^Max/jour"), t!("^Auj."), t!("^Total")], &widths, None);
            egui::ScrollArea::vertical().id_salt("spots").auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                for s in self.db.spots.iter().filter(|s| self.w.spot.filter_client.map(|c| s.client_id == c).unwrap_or(true)) {
                    if widgets::far_row(ui, ROW_H) {
                        continue;
                    }
                    // Hors de sa période, un objet est grisé.
                    let active = engine::date_in(&today, &s.start_date, &s.end_date);
                    let c = |c: Color32| if active { c } else { FAINT() };
                    let cells = [
                        Cell::icon((widgets::glyph(Icon::Spot), c(WARN()))),
                        Cell::new(self.db.client_name(s.client_id)).bold().fg(c(TEXT())),
                        Cell::new(s.title.clone()).fg(c(SOFT())),
                        Cell::num(dur(s.length())).fg(c(TEXT())).center(),
                        Cell::num(fmt_date(&s.start_date)).fg(c(MUTED())).center(),
                        Cell::num(fmt_date(&s.end_date)).fg(c(MUTED())).center(),
                        Cell::new(days_label(&s.days)).fg(c(SOFT())),
                        Cell::num(if s.max_per_day == 0 { "—".into() } else { s.max_per_day.to_string() }).fg(c(SOFT())).center(),
                        Cell::num(if s.plays_date == today { s.plays_today.to_string() } else { "0".into() }).fg(c(ACCENT_TEXT())).center(),
                        Cell::num(s.plays_total.to_string()).fg(c(SOFT())).center(),
                    ];
                    let resp = grid_row(ui, &cells, &widths, self.w.spot.multi.spots.contains(&s.id), ui.id().with(("spot", s.id)));
                    if resp.clicked() {
                        clicked = Some(s.id);
                    }
                    if resp.secondary_clicked() {
                        right_clicked = Some(s.id);
                    }
                    act = crate::ads::row_menu(&resp, &self.w.spot.multi.spots, s.id, can).or(act);
                }
            });
        });
        let panel = area.with_min_x(area.right() - side);
        ui.painter().rect_filled(panel, 10.0, PANEL());
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("obj_edit").max_rect(panel.shrink(14.0)), |ui| {
            egui::ScrollArea::vertical().id_salt("obj_edit").auto_shrink([false, false]).show(ui, |ui| {
                let w = side - 40.0;
                ui.set_max_width(w);
                let half = (w - 12.0) / 2.0;
                if self.w.spot.multi.spots.len() > 1 {
                    if let Some(m) = lock::sheet(ui, can.edit, |ui| crate::ads::spot_bulk(ui, w, &mut self.db, &mut self.w.spot.multi)) {
                        self.status = m;
                    }
                    return;
                }
                let mut points = None;
                let Some(sp) = self.w.spot.sel_spot.and_then(|id| self.db.spots.iter_mut().find(|s| s.id == id)) else {
                    note(ui, if all { t!("Choisissez un objet dans la liste pour le modifier.") } else { t!("Cliquez sur une publicité de la plage pour voir sa fiche et la modifier.") });
                    return;
                };
                lock::sheet(ui, can.edit, |ui| {
                form(ui, t!("Client"), |ui| {
                    let cname = clients.iter().find(|c| c.0 == sp.client_id).map(|c| c.1.clone()).unwrap_or_default();
                    egui::ComboBox::from_id_salt("spc").selected_text(cname).width(w).show_ui(ui, |ui| {
                        for (id, n) in &clients {
                            ui.selectable_value(&mut sp.client_id, *id, n);
                        }
                    });
                });
                form(ui, t!("Titre"), |ui| field(ui, &mut sp.title, w, "", false));
                form(ui, t!("Fichier"), |ui| {
                    ui.horizontal(|ui| {
                        if let Some(f) = crate::pick::audio(("spot", sp.id)).file(push(ui, &tf!("{G_FOLDER}  Choisir..."))) {
                            sp.replace_file(f.to_string_lossy().to_string());
                        }
                        ui.add(egui::Label::new(if sp.path.is_empty() { "—".to_string() } else { short_name(&sp.path) }).truncate());
                    });
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    form(ui, t!("Durée"), |ui| ui.add_sized(vec2(half, 28.0), egui::Label::new(dur(sp.length()))));
                    form(ui, t!("Diffusions quotidiennes max."), |ui| ui.add_sized(vec2(half, 28.0), egui::DragValue::new(&mut sp.max_per_day).range(0..=200)));
                });
                points = spot_points(ui, sp, w);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    date_field(ui, t!("Date de début"), &mut sp.start_date, half);
                    date_field(ui, t!("Date de fin"), &mut sp.end_date, half);
                });
                form(ui, t!("Position dans la séquence"), |ui| {
                    segmented(ui, &[(0u8, t!("Premier")), (1, t!("Dernier")), (2, t!("Aléatoire")), (3, t!("Libre"))], &mut sp.position, w, 4);
                });
                form(ui, t!("Jours"), |ui| days_edit(ui, &mut sp.days));
                form(ui, t!("Heures autorisées"), |ui| hours_edit(ui, &mut sp.hours));
                });
                let from = PlaylistItem { kind: ItemKind::Spot, path: sp.path.clone(), marks: sp.marks.clone(), fade_out: sp.fade_out, ..Default::default() };
                match points {
                    Some(true) => self.share_file(&from),
                    Some(false) => self.db.recalc.push(from.path),
                    None => {}
                }
            });
        });
        if let Some(id) = clicked {
            crate::ads::pick(ui, &mut self.w.spot.sel_spot, &mut self.w.spot.multi.spots, &order, id);
        }
        if let Some(id) = right_clicked.filter(|id| !self.w.spot.multi.spots.contains(id)) {
            self.w.spot.sel_spot = Some(id);
            self.w.spot.multi.spots = HashSet::from([id]);
        }
        match act {
            Some(RowAct::Duplicate | RowAct::DuplicatePlanned) => {
                let made = self.db.duplicate_spots(&self.w.spot.multi.spots);
                made.iter().for_each(|id| self.note_made(*id));
                self.status = tf!("{} objet(s) dupliqué(s), à placer dans les séquences voulues", made.len());
                self.w.spot.sel_spot = made.first().copied();
                self.w.spot.multi.spots = made.into_iter().collect();
            }
            Some(RowAct::Delete) => {
                let m = &mut self.w.spot.multi;
                let ids: Vec<u64> = m.spots.iter().copied().collect();
                // Plusieurs lignes ou un objet programmé : même confirmation que le bouton.
                let used = self.db.spot_plan.iter().any(|p| ids.contains(&p.spot_id)) || self.db.sequences.iter().any(|q| q.spot_ids.iter().any(|x| ids.contains(x)));
                if ids.len() > 1 || used {
                    m.ask = Some(m.spots.clone());
                    self.status = t!("Suppression à confirmer en haut de la liste").into();
                } else {
                    self.db.remove_spots(&ids);
                    self.w.spot.sel_spot = None;
                    self.status = t!("Objet supprimé").into();
                }
            }
            None => {}
        }
    }

    // ------------------------------------------------------------ Événements
    pub fn events_view(&mut self, ui: &mut Ui) {
        // Ce qui est montré et modifié ici n'arrive à l'antenne qu'avec « Enregistrer ».
        let mut shown = self.w.ev.drafts.show(&self.db.events);
        let mut keep: Vec<u64> = vec![];
        let mut undo: Vec<u64> = vec![];
        let playlists: Vec<(u64, String)> = self
            .db
            .playlists
            .iter()
            .filter(|p| !matches!(p.kind, PlaylistKind::Template | PlaylistKind::Trashed))
            .map(|p| (p.id, format!("{} {}", engine::fmt_hm(p.start_minute), p.title)))
            .collect();
        let templates: Vec<(u64, String)> = self
            .db
            .playlists
            .iter()
            .filter(|p| p.kind == PlaylistKind::Template)
            .map(|p| (p.id, p.title.clone()))
            .collect();
        let all_playlists: Vec<(u64, String)> = self
            .db
            .playlists
            .iter()
            .map(|p| (p.id, format!("{} {}", engine::fmt_hm(p.start_minute), p.title)))
            .collect();
        let sequences: Vec<(u64, String)> = self
            .db
            .sequences
            .iter()
            .map(|s| (s.id, format!("{} {}", fmt_hms(s.time as i64), s.title)))
            .collect();
        let bulletins: Vec<(u64, String)> = self.db.bulletins.iter().map(|b| (b.id, b.name.clone())).collect();
        let event_choices: Vec<(u64, String)> = shown
            .iter()
            .map(|ev| (ev.id, format!("{} {}", fmt_hms(ev.time as i64), ev.full_name())))
            .collect();
        let mut names: Vec<String> = vec![];
        for n in shown.iter().map(|e| e.name.trim()).filter(|n| !n.is_empty()) {
            if !names.iter().any(|x| crate::ads::same_name(x, n)) {
                names.push(n.to_string());
            }
        }
        names.sort_by_key(|n| n.to_lowercase());
        // Alternance de l'événement choisi : ce qui passe aujourd'hui à chaque horaire du groupe.
        let day = crate::ntp::now().date_naive();
        let turns: Vec<(u64, String)> = self
            .w
            .ev
            .sel
            .and_then(|id| shown.iter().find(|e| e.id == id && e.alternate))
            .map(|e| event_group(&shown, e, day))
            .unwrap_or_default()
            .into_iter()
            .map(|e| {
                let real = event_on(&shown, e, day);
                let what = if real.comment.trim().is_empty() { real.action.label() } else { real.comment };
                (e.id, format!("{}   {what}", fmt_at(e.hourly, e.time)))
            })
            .collect();
        let rec_choices: Vec<(u64, String)> = self
            .db
            .scheduled_recordings
            .iter()
            .map(|r| (r.id, r.name.clone()))
            .collect();
        let ftp_ready = self.ftp.wants_scheduled();
        let enc_count = self.db.webcast.encoders.len();
        let enc_names: Vec<String> = self
            .db
            .webcast
            .encoders
            .iter()
            .enumerate()
            .map(|(i, enc)| {
                let host = enc.host.trim();
                if host.is_empty() {
                    tf!("Encodeur {}", i + 1)
                } else {
                    tf!("Encodeur {} ({}:{})", i + 1, host, enc.port)
                }
            })
            .collect();

        if self.w.ev.list_of != self.w.ev.sel {
            (self.w.ev.list, self.w.ev.list_of) = (Default::default(), self.w.ev.sel);
        }
        let mut run_now: Option<Event> = None;
        let mut duplicate_ids: Option<Vec<u64>> = None;
        let mut delete_ids: Option<Vec<u64>> = None;
        let mut bulk_delete_ids: Option<Vec<u64>> = None;

        // Garde la sélection multiple synchronisée avec `sel`
        self.w.ev.selected.retain(|id| self.db.events.iter().any(|e| e.id == *id));
        if let Some(id) = self.w.ev.sel {
            if !self.db.events.iter().any(|e| e.id == id) {
                self.w.ev.sel = None;
            } else if self.w.ev.selected.is_empty() {
                self.w.ev.selected.insert(id);
            }
        }
        // Montrés : ceux que la recherche trouve, et ceux qui sont choisis, même si leur nouveau titre ne convient plus.
        let q = crate::story::query(&self.w.ev.search);
        let mut ordered_ids: Vec<u64> = {
            let mut tmp: Vec<(u32, u64)> = shown.iter().filter(|e| e.matches(&q) || self.w.ev.selected.contains(&e.id)).map(|e| (e.time, e.id)).collect();
            tmp.sort_by_key(|(t, _)| *t);
            tmp.into_iter().map(|(_, id)| id).collect()
        };

        if !ordered_ids.is_empty()
            && !ui.ctx().wants_keyboard_input()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
        {
            self.w.ev.selected = ordered_ids.iter().copied().collect();
            if self.w.ev.sel.is_none() {
                self.w.ev.sel = ordered_ids.first().copied();
            }
            self.w.ev.anchor = ordered_ids.first().copied();
        }

        let nsel = self.w.ev.selected.len();
        let can = self.can_on_all(self.w.ev.selected.iter().copied(), |l| l.events);
        let has = nsel > 0;

        ui.horizontal(|ui| {
            title(ui, t!("Événements à horaire précis"));
            small_label(ui, &tf!("{} événement(s)", self.db.events.len()));
            right(ui, |ui| {
                if field(ui, &mut self.w.ev.search, 220.0, t!("Rechercher..."), false).changed() {
                    // Rien de caché ne reste choisi : « Supprimer » ne touche que ce qui se voit.
                    let q = crate::story::query(&self.w.ev.search);
                    let ev = &mut self.w.ev;
                    ev.selected.retain(|id| shown.iter().any(|e| e.id == *id && e.matches(&q)));
                    ev.sel = ev.sel.filter(|id| ev.selected.contains(id)).or(ev.selected.iter().copied().next());
                    ev.anchor = ev.sel;
                }
            });
        });
        hint(ui, t!("Chaque événement s'exécute à l'heure exacte indiquée selon les jours et la période de dates configurés."));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if action(ui, Look::Primary, G_PLUS, t!("Nouvel événement"), can.add) {
                let id = self.db.new_id();
                self.note_made(id);
                let sod = chrono::Timelike::num_seconds_from_midnight(&crate::ntp::now());
                let e = Event { id, time: (sod / 60 + 5) * 60 % 86400, ..Default::default() };
                self.w.ev.drafts.add(&mut self.db.events, e.clone());
                self.w.ev.search.clear();
                shown.push(e);
                self.w.ev.sel = Some(id);
                self.w.ev.anchor = Some(id);
                self.w.ev.selected.clear();
                self.w.ev.selected.insert(id);
                ordered_ids.push(id);
            }
            let dup_lbl = if nsel > 1 { tf!("Dupliquer ({nsel})") } else { t!("Dupliquer").into() };
            if action(ui, Look::Neutral, G_COPY, &dup_lbl, can.add.when(has)) {
                duplicate_ids = Some(ordered_ids.iter().copied().filter(|id| self.w.ev.selected.contains(id)).collect());
            }
            let del_lbl = if nsel > 1 { tf!("Supprimer ({nsel})") } else { t!("Supprimer").into() };
            if action(ui, Look::Ghost, G_TRASH, &del_lbl, can.delete.when(has)) {
                delete_ids = Some(self.w.ev.selected.iter().copied().collect());
            }
            if nsel > 0 {
                small_label(ui, &tf!("{nsel} sélectionné(s)"));
            }
            let open = self.w.ev.drafts.ids();
            // Un seul, et il est choisi : ses boutons sont dans sa fiche.
            if !open.is_empty() && !(nsel == 1 && open.len() == 1 && self.w.ev.selected.contains(&open[0])) {
                ui.add_space(8.0);
                ui.label(RichText::new(tf!("●  {} événement(s) à enregistrer", open.len())).font(bold(12.0)).color(CAUTION()));
                if btn(ui, Look::Primary, t!("Tout enregistrer"), vec2(0.0, 28.0), self.can_on_all(open.iter().copied(), |l| l.events).edit).clicked() {
                    keep = open.clone();
                }
                if btn(ui, Look::Neutral, t!("Tout annuler"), vec2(0.0, 28.0), true).clicked() {
                    undo = open;
                }
            }
        });
        ui.add_space(6.0);
        let mut clicked: Option<(u64, bool, bool)> = None;
        let sel_set = self.w.ev.selected.clone();
        let sel = self.w.ev.sel;
        let waiting = self.w.ev.drafts.ids();
        // Pour les actions, celles de la fenêtre « Action » : ce qu'elles peuvent viser.
        let place = self.rec_place();
        let (act_lists, act_sheets) = self.playlist_choices();
        let lists = self.command_lists();
        let mut named = self.rec_context(0, false).1;
        for e in &shown {
            if let EventAction::Run(l) = &e.action {
                crate::action_list::add_names(&mut named, l);
            }
        }
        let cx = crate::action_list::Around { recs: &rec_choices, named: &named, before: &[], place: &place, playlists: &act_lists, sheets: &act_sheets, lists: &lists };
        let mut list_state = std::mem::take(&mut self.w.ev.list);
        let row_can = |id: u64| if sel_set.contains(&id) { can } else { self.can_on(id, |l| l.events) };
        let events = std::cell::RefCell::new(&mut shown);
        split_view(
            ui,
            430.0,
            |ui| {
                let roomy = ui.available_width() > 800.0;
                let widths = if roomy {
                    col_widths(&[34.0, 80.0, -1.1, -1.0, -1.3, -0.9, 176.0, 96.0], ui.available_width() - 14.0)
                } else {
                    // À l'étroit, le commentaire suit le titre.
                    col_widths(&[30.0, 74.0, -1.5, 0.01, -1.3, -0.9, -0.7, 92.0], ui.available_width() - 14.0)
                };
                header_row(ui, &["", t!("Horaire"), t!("Titre"), if roomy { t!("Commentaire") } else { "" }, t!("Action"), t!("Jours / Période"), t!("Mode"), t!("^Dernière exéc.")], &widths, None);
                let events = events.borrow();
                let mut evs: Vec<&Event> = events.iter().collect();
                evs.retain(|e| ordered_ids.contains(&e.id));
                evs.sort_by_key(|e| e.time);
                if evs.is_empty() && !events.is_empty() {
                    note(ui, t!("Aucun résultat."));
                }
                egui::ScrollArea::vertical().id_salt("evs").auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    for e in evs {
                        if widgets::far_row(ui, ROW_H) {
                            continue;
                        }
                        let c = |c: Color32| if e.enabled { c } else { FAINT() };
                        let df = e.date_from.trim();
                        let dt = e.date_to.trim();
                        let period = match (df.is_empty(), dt.is_empty()) {
                            (true, true) => days_label(&e.days),
                            (false, true) => tf!("Le {}", fmt_date(df)),
                            (true, false) => tf!("{} · jusqu'au {}", days_label(&e.days), fmt_date(dt)),
                            (false, false) if dt == NO_END => tf!("{} · dès {}", days_label(&e.days), fmt_date(df)),
                            (false, false) => format!("{} · {} → {}", days_label(&e.days), fmt_date(df), fmt_date(dt)),
                        };
                        let mode_lbl = if matches!(e.action, EventAction::Nothing | EventAction::Run(_)) {
                            "—".to_string()
                        } else if e.timing == EventTiming::AtPosition {
                            tf!("Position {}", e.position.max(1))
                        } else {
                            e.timing.label().to_string()
                        };
                        let cells = [
                            if waiting.contains(&e.id) { Cell::new("●").fg(CAUTION()).center() } else { Cell::icon((widgets::glyph(Icon::Event), c(K_EVENT()))) },
                            Cell::num(fmt_at(e.hourly, e.time)).fg(c(TEXT())),
                            Cell::new(if roomy { e.name.clone() } else { e.full_name() }).bold().fg(c(TEXT())),
                            Cell::new(if roomy { e.comment.clone() } else { String::new() }).fg(c(MUTED())),
                            Cell::new(format!("{}{}{}", if e.alternate { format!("{}  ", widgets::glyph(Icon::Repeat)) } else { String::new() }, e.action.label(), e.loop_note())).fg(c(SOFT())),
                            Cell::new(period).fg(c(SOFT())),
                            Cell::new(mode_lbl).fg(c(MUTED())),
                            Cell::num(fmt_date(e.last_fired.get(..10).unwrap_or(""))).fg(c(MUTED())).center(),
                        ];
                        let eid = e.id;
                        let resp = grid_row(ui, &cells, &widths, sel_set.contains(&eid), ui.id().with(("ev", eid)));
                        widgets::cut_tip(ui, &resp, &cells, &widths);
                        if resp.clicked() {
                            let mods = ui.input(|i| i.modifiers);
                            clicked = Some((eid, mods.command || mods.ctrl, mods.shift));
                        }
                        resp.context_menu(|ui| {
                            compact_menu(ui, 210.0);
                            let ids = if sel_set.contains(&eid) {
                                ordered_ids.iter().copied().filter(|x| sel_set.contains(x)).collect()
                            } else {
                                vec![eid]
                            };
                            let can = row_can(eid);
                            if menu_row(ui, (G_COPY, SOFT()), t!("Dupliquer"), can.add) {
                                duplicate_ids = Some(ids.clone());
                                ui.close_menu();
                            }
                            if menu_row(ui, (G_TRASH, BAD()), t!("Supprimer"), can.delete) {
                                delete_ids = Some(ids);
                                ui.close_menu();
                            }
                        });
                    }
                });
            },
            |ui, w| {
                let mut events = events.borrow_mut();
                if sel_set.len() > 1 {
                    heading(ui, &tf!("{} événements sélectionnés", sel_set.len()));
                    hint(ui, t!("Utilisez les actions ci-dessous pour modifier la sélection en lot."));
                    ui.add_space(10.0);
                    if btn(ui, Look::Primary, t!("Activer la sélection"), vec2(w, 34.0), can.edit).clicked() {
                        for e in events.iter_mut().filter(|e| sel_set.contains(&e.id)) {
                            e.enabled = true;
                        }
                    }
                    ui.add_space(4.0);
                    if btn(ui, Look::Neutral, t!("Désactiver la sélection"), vec2(w, 34.0), can.edit).clicked() {
                        for e in events.iter_mut().filter(|e| sel_set.contains(&e.id)) {
                            e.enabled = false;
                        }
                    }
                    ui.add_space(10.0);
                    lock::sheet(ui, can.edit, |ui| {
                        let mut all = events.iter().filter(|e| sel_set.contains(&e.id)).all(|e| e.loop_only);
                        if check(ui, &mut all, t!("Seulement pendant une playlist en boucle")).clicked() {
                            events.iter_mut().filter(|e| sel_set.contains(&e.id)).for_each(|e| e.loop_only = all);
                        }
                    });
                    ui.add_space(10.0);
                    if btn(ui, Look::Danger, &tf!("{G_TRASH}  Supprimer la sélection"), vec2(w, 34.0), can.delete).clicked() {
                        bulk_delete_ids = Some(sel_set.iter().copied().collect());
                    }
                    return;
                }
                let edit_id = sel.or_else(|| sel_set.iter().copied().next());
                let Some(e) = edit_id.and_then(|id| events.iter_mut().find(|e| e.id == id)) else {
                    note(ui, t!("Choisissez un événement dans la liste pour le modifier."));
                    return;
                };
                let dirty = waiting.contains(&e.id);
                ui.horizontal(|ui| {
                    if btn(ui, Look::Primary, &tf!("{G_SAVE}  Enregistrer"), vec2(w * 0.5 - 4.0, 34.0), can.edit.when(dirty)).clicked() {
                        keep.push(e.id);
                    }
                    if btn(ui, Look::Neutral, t!("Annuler"), vec2(w * 0.5 - 4.0, 34.0), dirty).on_hover_text(t!("Revient à l'événement tel qu'il était enregistré")).clicked() {
                        undo.push(e.id);
                    }
                });
                if dirty {
                    ui.add(egui::Label::new(RichText::new(t!("●  Pas encore enregistré : à l'antenne, rien n'a changé.")).font(reg(11.5)).color(CAUTION())).wrap());
                }
                ui.add_space(4.0);
                lock::sheet(ui, can.edit, |ui| {
                form(ui, t!("Titre"), |ui| editable_combo(ui, "ev_title", &mut e.name, &names, w));
                form(ui, t!("Commentaire"), |ui| field(ui, &mut e.comment, w, "", false));
                form(ui, t!("Horaire"), |ui| crate::windows::when_edit(ui, "ev_when", &mut e.hourly, &mut e.time, w));
                check(ui, &mut e.enabled, t!("Actif"));
                ui.horizontal(|ui| {
                    form(ui, t!("Date de début (optionnelle)"), |ui| date_edit(ui, "ev_from", &mut e.date_from, (w - 16.0) * 0.5, t!("AAAA-MM-JJ")));
                    ui.add_space(8.0);
                    form(ui, t!("Date de fin (optionnelle)"), |ui| crate::windows::end_edit(ui, "ev_to", &mut e.date_to, (w - 16.0) * 0.5, t!("AAAA-MM-JJ")));
                });
                crate::windows::lone_date(ui, &e.date_from, &mut e.date_to, w);
                form(ui, t!("Jours"), |ui| days_edit(ui, &mut e.days));
                check(ui, &mut e.loop_only, t!("Seulement pendant une playlist en boucle"));
                check(ui, &mut e.alternate, t!("Alterner les horaires (même titre)"));
                if e.alternate {
                    small_hint(ui, t!("Chaque jour, les événements actifs du même titre qui ont cette case cochée échangent leur contenu : chacun change d'horaire."));
                    if turns.len() > 1 {
                        small_label(ui, t!("Aujourd'hui :"));
                        for (id, line) in &turns {
                            let color = if *id == e.id { K_EVENT() } else { SOFT() };
                            ui.add(egui::Label::new(RichText::new(line).font(reg(12.0)).color(color)).truncate());
                        }
                    } else {
                        note(ui, t!("Rien à échanger aujourd'hui : il faut au moins un autre événement de même titre, actif, avec cette case cochée."));
                    }
                }
                form(ui, t!("Action"), |ui| {
                    let labels = EventAction::KIND_LABELS;
                    let mut k = e.action.kind_index();
                    let mut one = None;
                    let now = match &e.action {
                        EventAction::Run(l) if l.len() == 1 => l[0].label(),
                        _ => tr(labels[k]).to_string(),
                    };
                    egui::ComboBox::from_id_salt("evk").selected_text(now).width(w).truncate().height(420.0).show_ui(ui, |ui| {
                        // « Rien » en tête, avant les vraies actions.
                        // Le fichier à balises vient juste après le fichier.
                        for i in [18, 0, 16, 1, 2, 3, 19].into_iter().chain(4..15).chain([17, 15]) {
                            ui.selectable_value(&mut k, i, tr(labels[i]));
                        }
                        ui.selectable_value(&mut k, 20, tr(labels[20]));
                        // Toutes les autres actions d'une playlist, comme dans « Insérer une action ».
                        for (family, all) in crate::action_list::choices(&cx, &[]) {
                            let all: Vec<_> = all.into_iter().filter(|(_, c)| !as_event(c)).collect();
                            if all.is_empty() {
                                continue;
                            }
                            ui.add_space(4.0);
                            ui.label(RichText::new(family).font(bold(12.0)).color(ACCENT_TEXT()));
                            for (label, c) in all {
                                if ui.selectable_label(false, label).clicked() {
                                    one = Some(c);
                                }
                            }
                        }
                    });
                    if let Some(c) = one {
                        e.action = EventAction::Run(vec![c]);
                        list_state = crate::action_list::ListState { open: Some(0), ..Default::default() };
                    } else if k != e.action.kind_index() {
                        e.action = EventAction::from_index(k);
                        list_state = Default::default();
                    }
                });
                match &mut e.action {
                    EventAction::Run(l) => {
                        hint(ui, t!("Ces actions s'exécutent l'une après l'autre, à l'heure de l'événement. « Ici » veut dire en tête de la playlist à l'antenne."));
                        let old = l.clone();
                        ui.push_id(e.id, |ui| crate::action_list::list_edit(ui, "ev", l, &mut list_state, &cx, w));
                        let new = l.clone();
                        crate::action_list::follow_names(&old, &new, l);
                    }
                    EventAction::Nothing => hint(ui, t!("Événement vide : à cet horaire, rien n'est chargé à l'antenne. Utile pour laisser un horaire libre dans une alternance.")),
                    EventAction::PlayFile(p) => {
                        form(ui, t!("Fichier"), |ui| {
                            ui.horizontal(|ui| {
                                if let Some(f) = crate::pick::audio(("ev_file", e.id)).file(push(ui, &tf!("{G_FOLDER}  Choisir..."))) {
                                    *p = f.to_string_lossy().to_string();
                                }
                                ui.add(egui::Label::new(if p.is_empty() { "—".to_string() } else { short_name(p) }).truncate());
                            });
                        });
                    }
                    EventAction::DatedFile(d) => {
                        ui.push_id(e.id, |ui| crate::action_list::dated_edit(ui, d, true, w));
                        if let Some(l) = d.lack() {
                            ui.label(RichText::new(l).font(reg(11.5)).color(WARN()));
                        }
                    }
                    EventAction::LoadPlaylist { id, insert } => {
                        form(ui, t!("Playlist"), |ui| {
                            let cur = playlists.iter().find(|p| p.0 == *id).map(|p| p.1.clone()).unwrap_or_else(|| t!("Choisir...").into());
                            egui::ComboBox::from_id_salt("evpl").selected_text(cur).width(w).show_ui(ui, |ui| {
                                for (pid, n) in &playlists {
                                    ui.selectable_value(id, *pid, n);
                                }
                            });
                        });
                        form(ui, t!("Insertion"), |ui| {
                            for opt in QueueInsert::ALL {
                                ui.radio_value(insert, opt, opt.label());
                            }
                        });
                    }
                    EventAction::LoadTemplate { id, insert } => {
                        form(ui, t!("Modèle"), |ui| {
                            let cur = templates.iter().find(|p| p.0 == *id).map(|p| p.1.clone()).unwrap_or_else(|| t!("Choisir...").into());
                            egui::ComboBox::from_id_salt("evtpl").selected_text(cur).width(w).show_ui(ui, |ui| {
                                for (pid, n) in &templates {
                                    ui.selectable_value(id, *pid, n);
                                }
                            });
                        });
                        form(ui, t!("Insertion"), |ui| {
                            for opt in QueueInsert::ALL {
                                ui.radio_value(insert, opt, opt.label());
                            }
                        });
                    }
                    EventAction::LoadSequence(id) => {
                        form(ui, t!("Publicité (séquence)"), |ui| {
                            let cur = sequences.iter().find(|s| s.0 == *id).map(|s| s.1.clone()).unwrap_or_else(|| t!("Choisir...").into());
                            egui::ComboBox::from_id_salt("evseq").selected_text(cur).width(w).show_ui(ui, |ui| {
                                for (sid, n) in &sequences {
                                    ui.selectable_value(id, *sid, n);
                                }
                            });
                        });
                    }
                    EventAction::LoadNews(id) => {
                        form(ui, t!("Agenda ou flash info"), |ui| {
                            let cur = bulletins.iter().find(|s| s.0 == *id).map(|s| s.1.clone()).unwrap_or_else(|| t!("Choisir...").into());
                            egui::ComboBox::from_id_salt("evnews").selected_text(cur).width(w).show_ui(ui, |ui| {
                                for (nid, n) in &bulletins {
                                    ui.selectable_value(id, *nid, n);
                                }
                            });
                        });
                        hint(ui, t!("Seules les infos dont les dates le permettent passent. S'il n'y en a aucune, rien n'est chargé."));
                    }
                    EventAction::TriggerEvent(id) => {
                        form(ui, t!("Événement à déclencher"), |ui| {
                            let cur = event_choices.iter().find(|x| x.0 == *id).map(|x| x.1.clone()).unwrap_or_else(|| t!("Choisir...").into());
                            egui::ComboBox::from_id_salt("evtrg").selected_text(cur).width(w).show_ui(ui, |ui| {
                                for (tid, n) in &event_choices {
                                    ui.selectable_value(id, *tid, n);
                                }
                            });
                        });
                    }
                    act @ (EventAction::StartRecorder(_) | EventAction::StopRecorder(_)) => {
                        let starts = matches!(act, EventAction::StartRecorder(_));
                        let (EventAction::StartRecorder(r) | EventAction::StopRecorder(r)) = act else { return };
                        form(ui, t!("Enregistreur"), |ui| {
                            let cur = if r.id.is_none() && r.name.trim().is_empty() {
                                t!("Enregistreur par défaut / nouveau").to_string()
                            } else if let Some(rid) = r.id {
                                rec_choices.iter().find(|(id, _)| *id == rid).map(|(_, n)| n.clone()).unwrap_or_else(|| r.name.clone())
                            } else {
                                r.name.clone()
                            };
                            egui::ComboBox::from_id_salt("evrec").selected_text(cur).width(w).show_ui(ui, |ui| {
                                if ui.selectable_label(r.id.is_none() && r.name.trim().is_empty(), t!("Nouveau / par défaut")).clicked() {
                                    r.id = None;
                                    r.name.clear();
                                }
                                for (rid, n) in &rec_choices {
                                    if ui.selectable_label(r.id == Some(*rid), n).clicked() {
                                        r.id = Some(*rid);
                                        r.name = n.clone();
                                    }
                                }
                            });
                        });
                        if r.id.is_none() {
                            form(ui, t!("Nom (nouvel enregistreur)"), |ui| field(ui, &mut r.name, w, t!("Ex: Direct soir (vide = défaut)"), false));
                            if starts && !r.name.trim().is_empty() {
                                crate::action_list::ftp_check(ui, &mut r.ftp, ftp_ready);
                            }
                        }
                    }
                    EventAction::SetEnabled { target, id, .. } => {
                        form(ui, t!("Type d'élément"), |ui| {
                            egui::ComboBox::from_id_salt("evtgt").selected_text(target.label()).width(w).show_ui(ui, |ui| {
                                for tg in ToggleTarget::ALL {
                                    if ui.selectable_label(*target == tg, tg.label()).clicked() {
                                        *target = tg;
                                        *id = 0;
                                    }
                                }
                            });
                        });
                        let list = match target {
                            ToggleTarget::Playlist => &all_playlists,
                            ToggleTarget::Sequence => &sequences,
                            ToggleTarget::Event => &event_choices,
                        };
                        form(ui, t!("Élément"), |ui| {
                            let cur = if *target == ToggleTarget::Sequence && *id == 0 {
                                t!("Toutes les séquences pub").to_string()
                            } else {
                                list.iter().find(|(x, _)| *x == *id).map(|(_, n)| n.clone()).unwrap_or_else(|| t!("Choisir...").into())
                            };
                            egui::ComboBox::from_id_salt("evitem").selected_text(cur).width(w).show_ui(ui, |ui| {
                                if *target == ToggleTarget::Sequence {
                                    ui.selectable_value(id, 0, t!("Toutes les séquences pub"));
                                }
                                for (x, n) in list {
                                    ui.selectable_value(id, *x, n);
                                }
                            });
                        });
                    }
                    EventAction::TimeStretch { hourly, at } => {
                        form(ui, t!("Finir la chanson à"), |ui| crate::windows::when_edit(ui, "ev_goal", hourly, at, w));
                        hint(ui, t!("Les chansons sont légèrement accélérées ou ralenties, sans changer de hauteur, pour que l'une d'elles se termine à cette heure. Celle qui passe déjà n'est pas modifiée."));
                        hint(ui, t!("Plus l'événement démarre tôt, mieux il tombe juste : par exemple toutes les heures à 05 min pour finir à l'heure pile. L'intensité maximum se règle dans Configuration > Time stretch."));
                    }
                    EventAction::FitLast => hint(ui, t!("Pendant un time stretch, la dernière chanson avant l'heure visée est remplacée par celle, parmi les chansons permises à cette place, qui fait finir au plus près de l'heure. Sans effet s'il n'y a pas de time stretch en cours, ou si la playlist tombe déjà juste.")),
                    EventAction::SetEncoder { index, .. } => {
                        form(ui, t!("Encodeur"), |ui| {
                            let cur = match *index {
                                None => t!("Tous les encodeurs").to_string(),
                                Some(i) => enc_names.get(i).cloned().unwrap_or_else(|| tf!("Encodeur {}", i + 1)),
                            };
                            egui::ComboBox::from_id_salt("evenc").selected_text(cur).width(w).show_ui(ui, |ui| {
                                ui.selectable_value(index, None, t!("Tous les encodeurs"));
                                for i in 0..enc_count {
                                    let lbl = enc_names.get(i).cloned().unwrap_or_else(|| tf!("Encodeur {}", i + 1));
                                    ui.selectable_value(index, Some(i), lbl);
                                }
                            });
                        });
                    }
                    EventAction::LaunchProgram { path, args } => {
                        form(ui, t!("Programme / fichier"), |ui| {
                            ui.horizontal(|ui| {
                                if let Some(f) = crate::pick::new(("ev_run", e.id)).file(push(ui, &tf!("{G_FOLDER}  Choisir..."))) {
                                    *path = f.to_string_lossy().to_string();
                                }
                                let fw = (w - 115.0).max(120.0);
                                field(ui, path, fw, t!("Exécutable, fichier ou URL"), false);
                            });
                        });
                        form(ui, t!("Arguments (optionnel)"), |ui| {
                            field(ui, args, w, t!("Ex: --mode=auto"), false);
                        });
                    }
                    _ => {}
                }
                if matches!(e.action, EventAction::PlayFile(_) | EventAction::DatedFile(_) | EventAction::LoadPlaylist { .. } | EventAction::LoadTemplate { .. } | EventAction::LoadSequence(_) | EventAction::LoadNews(_)) {
                    let whole = matches!(e.action, EventAction::LoadNews(_) | EventAction::LoadPlaylist { .. } | EventAction::LoadTemplate { .. });
                    if whole && e.timing == EventTiming::Overlay {
                        e.timing = EventTiming::First;
                    }
                    form(ui, t!("Mode"), |ui| {
                        egui::ComboBox::from_id_salt("ev_timing")
                            .selected_text(e.timing.label())
                            .width(w)
                            .show_ui(ui, |ui| {
                                for mode in EventTiming::ALL.into_iter().filter(|m| !whole || *m != EventTiming::Overlay) {
                                    ui.selectable_value(&mut e.timing, mode, mode.label());
                                }
                            });
                    });
                    if matches!(e.action, EventAction::PlayFile(_) | EventAction::DatedFile(_)) && e.timing != EventTiming::Overlay {
                        check(ui, &mut e.lock_first, t!("Verrouiller en première position"));
                        small_hint(ui, t!("Reste en tête de file même si une playlist, une publicité ou un autre événement se charge (ex. top horaire)."));
                    }
                    if e.timing == EventTiming::AtPosition {
                        form(ui, t!("Position dans la liste"), |ui| {
                            ui.horizontal(|ui| {
                                if e.position < 1 {
                                    e.position = 1;
                                }
                                ui.add_sized(vec2(68.0, 28.0), egui::DragValue::new(&mut e.position).range(1..=200));
                                ui.label(RichText::new(t!("(si trop loin, ajouté à la fin)")).font(reg(11.0)).color(MUTED()));
                            });
                        });
                    }
                    if matches!(e.timing, EventTiming::Immediate | EventTiming::First | EventTiming::Last | EventTiming::AtPosition) {
                        form(ui, t!("Délai max avant forçage"), |ui| {
                            ui.horizontal(|ui| {
                                ui.add_sized(vec2(72.0, 28.0), egui::DragValue::new(&mut e.max_wait_secs).range(0..=3600).suffix(" s"));
                                ui.label(RichText::new(t!("(0 = sans forçage)")).font(reg(11.0)).color(MUTED()));
                            });
                        });
                    }
                }
                });
                ui.add_space(8.0);
                let ready = match &e.action {
                    EventAction::Nothing => false,
                    EventAction::PlayFile(p) => !p.trim().is_empty(),
                    EventAction::DatedFile(w) => !w.path.trim().is_empty(),
                    EventAction::Run(l) => !l.is_empty() && !crate::actions::lacks(l),
                    _ => true,
                };
                if btn(ui, Look::Primary, &tf!("{G_PLAY}  Exécuter maintenant"), vec2(w, 34.0), ready).clicked() {
                    run_now = Some(e.clone());
                }
            },
        );
        self.w.ev.list = list_state;
        self.w.ev.drafts.note(&self.db.events, &shown);
        if !undo.is_empty() {
            self.w.ev.drafts.undo(&mut self.db.events, &undo);
            self.status = t!("Modifications annulées").into();
        } else if !keep.is_empty() && self.lock_says(self.can_on_all(keep.iter().copied(), |l| l.events).edit) {
            self.w.ev.drafts.keep(&mut self.db.events, &keep);
            self.save();
            self.status = tf!("{} événement(s) enregistré(s)", keep.len());
        }
        if let Some((id, ctrl, shift)) = clicked {
            if shift {
                if let Some(anc) = self.w.ev.anchor.or(self.w.ev.sel) {
                    if let (Some(a), Some(b)) = (ordered_ids.iter().position(|x| *x == anc), ordered_ids.iter().position(|x| *x == id)) {
                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                        if !ctrl {
                            self.w.ev.selected.clear();
                        }
                        for &eid in &ordered_ids[lo..=hi] {
                            self.w.ev.selected.insert(eid);
                        }
                    } else {
                        self.w.ev.selected.insert(id);
                    }
                } else {
                    self.w.ev.selected.clear();
                    self.w.ev.selected.insert(id);
                    self.w.ev.anchor = Some(id);
                }
                self.w.ev.sel = Some(id);
            } else if ctrl {
                if !self.w.ev.selected.remove(&id) {
                    self.w.ev.selected.insert(id);
                }
                self.w.ev.sel = if self.w.ev.selected.contains(&id) {
                    Some(id)
                } else {
                    self.w.ev.selected.iter().copied().next()
                };
                self.w.ev.anchor = Some(id);
            } else {
                self.w.ev.selected.clear();
                self.w.ev.selected.insert(id);
                self.w.ev.sel = Some(id);
                self.w.ev.anchor = Some(id);
            }
        }
        if let Some(ids) = duplicate_ids {
            let mut new_sel = HashSet::new();
            let mut first_new = None;
            for id in ids {
                if let Some(orig) = shown.iter().find(|e| e.id == id).cloned() {
                    let mut copy = orig;
                    copy.id = self.db.new_id();
                    self.note_made(copy.id);
                    // En alternance, la copie garde le titre : c'est lui qui fait le groupe.
                    if !copy.alternate {
                        copy.name = tf!("{} (copie)", copy.name);
                    }
                    copy.last_fired.clear();
                    if first_new.is_none() {
                        first_new = Some(copy.id);
                    }
                    new_sel.insert(copy.id);
                    self.w.ev.drafts.add(&mut self.db.events, copy);
                }
            }
            if !new_sel.is_empty() {
                self.w.ev.selected = new_sel;
                self.w.ev.sel = first_new;
                self.w.ev.anchor = first_new;
                self.save();
            }
        }
        if let Some(ids) = delete_ids.or(bulk_delete_ids) {
            if !ids.is_empty() {
                let n = ids.len();
                let msg = if n == 1 {
                    let name = shown.iter().find(|e| e.id == ids[0]).map(|e| e.name.clone()).unwrap_or_default();
                    if name.trim().is_empty() {
                        t!("Voulez-vous vraiment supprimer cet événement ?").into()
                    } else {
                        tf!("Voulez-vous vraiment supprimer l'événement « {name} » ?")
                    }
                } else {
                    tf!("Voulez-vous vraiment supprimer {n} événements ?")
                };
                self.ask_delete(crate::windows::DeleteTarget::Events(ids), t!("Supprimer les événements"), msg);
            }
        }
        if let Some(e) = run_now {
            self.engine.run_event(&mut self.db, &self.audio, &e);
        }
    }

    // ------------------------------------------------------------ Enregistrements programmés
    pub fn scheduled_rec_view(&mut self, ui: &mut Ui) {
        let mut start_id: Option<u64> = None;
        // Copie montrée à l'écran : rien ne change avant « Enregistrer ».
        let mut shown = self.w.sched_rec.drafts.show(&self.db.scheduled_recordings);
        let (mut keep, mut undo): (Vec<u64>, Vec<u64>) = (vec![], vec![]);
        let mut drop_ids: HashSet<u64> = HashSet::new();
        let mut stop_ids: Vec<u64> = Vec::new();
        let mut pause_ids: Vec<(u64, bool)> = Vec::new();
        // En pause, et si c'est à cause d'une publicité.
        let paused: std::collections::BTreeMap<u64, bool> = self.sched_recs.iter().filter(|r| r.paused()).map(|r| (r.id, r.in_ads())).collect();

        // Garde la sélection multiple synchronisée avec `sel` (si ouvert via action / raccourci externe)
        self.w.sched_rec.selected.retain(|id| self.db.scheduled_recordings.iter().any(|r| r.id == *id));
        if let Some(id) = self.w.sched_rec.sel {
            if !self.db.scheduled_recordings.iter().any(|r| r.id == id) {
                self.w.sched_rec.sel = None;
            } else if self.w.sched_rec.selected.is_empty() {
                self.w.sched_rec.selected.insert(id);
            }
        }
        let nsel = self.w.sched_rec.selected.len();
        let can = self.can_on_all(self.w.sched_rec.selected.iter().copied(), |l| l.recordings);
        let has = nsel > 0;
        let active_status: std::collections::BTreeMap<u64, String> = self
            .sched_recs
            .iter()
            .map(|r| (r.id, r.status.lock().map(|s| s.clone()).unwrap_or_else(|_| t!("En cours").into())))
            .collect();
        let logger = self.db.webcast.logger.clone();
        let ftp_ready = self.ftp.wants_scheduled();
        let ftp_dir = self.db.ftp.rec_dir.clone();
        let codecs = crate::ffmpeg::Codecs::of(&self.db.webcast.ffmpeg);
        let like = tf!("Comme la Pige ({})", logger.quality().label());

        // Ordre affiché (trié par heure de début) pour Shift+clic et Ctrl+A
        let mut ordered_ids: Vec<u64> = {
            let mut tmp: Vec<(u32, u64)> = shown.iter().map(|r| (r.start_time, r.id)).collect();
            tmp.sort_by_key(|(t, _)| *t);
            tmp.into_iter().map(|(_, id)| id).collect()
        };

        if !ordered_ids.is_empty()
            && !ui.ctx().wants_keyboard_input()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
        {
            self.w.sched_rec.selected = ordered_ids.iter().copied().collect();
            if self.w.sched_rec.sel.is_none() {
                self.w.sched_rec.sel = ordered_ids.first().copied();
            }
            self.w.sched_rec.anchor = ordered_ids.first().copied();
        }

        ui.horizontal(|ui| {
            title(ui, t!("Enregistrements programmés"));
            small_label(ui, &tf!("{} enregistrement(s)", self.db.scheduled_recordings.len()));
        });
        hint(
            ui,
            t!("Programmez vos enregistrements (émissions, tranches horaires) avec récurrence hebdomadaire, intervalle de dates et choix du traitement VST. Ctrl+clic, Maj+clic ou Ctrl+A pour la sélection multiple."),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if action(ui, Look::Primary, G_PLUS, t!("Nouvel enregistrement"), can.add) {
                let id = self.db.new_id();
                self.note_made(id);
                let sod = chrono::Timelike::num_seconds_from_midnight(&crate::ntp::now());
                let start = ((sod / 3600 + 1) % 24) * 3600;
                let end = (start + 3600) % 86400;
                let r = ScheduledRecording { id, name: tf!("Émission {}", shown.len() + 1), start_time: start, end_time: end, ..Default::default() };
                self.w.sched_rec.drafts.add(&mut self.db.scheduled_recordings, r.clone());
                shown.push(r);
                self.w.sched_rec.sel = Some(id);
                self.w.sched_rec.anchor = Some(id);
                self.w.sched_rec.selected.clear();
                self.w.sched_rec.selected.insert(id);
                ordered_ids.push(id);
            }
            let dup_lbl = if nsel > 1 { tf!("Dupliquer ({nsel})") } else { t!("Dupliquer").into() };
            if action(ui, Look::Neutral, G_COPY, &dup_lbl, can.add.when(has)) {
                let ids: Vec<u64> = ordered_ids
                    .iter()
                    .copied()
                    .filter(|id| self.w.sched_rec.selected.contains(id))
                    .collect();
                let mut new_sel = HashSet::new();
                let mut first_new = None;
                for id in ids {
                    if let Some(orig) = shown.iter().find(|r| r.id == id).cloned() {
                        let new_id = self.db.new_id();
                        self.note_made(new_id);
                        let mut copy = orig;
                        copy.id = new_id;
                        copy.name = tf!("{} (copie)", copy.name);
                        copy.last_recorded.clear();
                        copy.last_slot.clear();
                        self.w.sched_rec.drafts.add(&mut self.db.scheduled_recordings, copy.clone());
                        shown.push(copy);
                        if first_new.is_none() {
                            first_new = Some(new_id);
                        }
                        new_sel.insert(new_id);
                    }
                }
                if !new_sel.is_empty() {
                    self.w.sched_rec.selected = new_sel;
                    self.w.sched_rec.sel = first_new;
                    self.w.sched_rec.anchor = first_new;
                }
            }
            let del_lbl = if nsel > 1 { tf!("Supprimer ({nsel})") } else { t!("Supprimer").into() };
            if action(ui, Look::Ghost, G_TRASH, &del_lbl, can.delete.when(has)) {
                drop_ids = self.w.sched_rec.selected.clone();
            }
            if nsel > 0 {
                small_label(ui, &tf!("{nsel} sélectionné(s)"));
            }
            let open = self.w.sched_rec.drafts.ids();
            // Un seul, et il est choisi : ses boutons sont dans sa fiche.
            if !open.is_empty() && !(nsel == 1 && open.len() == 1 && self.w.sched_rec.selected.contains(&open[0])) {
                ui.add_space(8.0);
                ui.label(RichText::new(tf!("●  {} fiche(s) à enregistrer", open.len())).font(bold(12.0)).color(CAUTION()));
                if btn(ui, Look::Primary, t!("Tout enregistrer"), vec2(0.0, 28.0), self.can_on_all(open.iter().copied(), |l| l.recordings).edit).clicked() {
                    keep = open.clone();
                }
                if btn(ui, Look::Neutral, t!("Tout annuler"), vec2(0.0, 28.0), true).clicked() {
                    undo = open;
                }
            }
        });
        ui.add_space(6.0);

        // Enregistrements lancés par une action sous un simple nom : ils n'ont pas de fiche.
        for r in &self.named_recs {
            ui.horizontal(|ui| {
                ui.label(RichText::new("●").color(REC_HOVER()).font(bold(13.0)));
                if btn(ui, Look::Danger, &tf!("{G_STOP}  Arrêter"), vec2(0.0, 26.0), true).clicked() {
                    stop_ids.push(r.id);
                }
                pause_ids.extend(pause_button(ui, r.id, &paused));
                let st = if paused.contains_key(&r.id) { t!("En pause") } else { active_status.get(&r.id).map(String::as_str).unwrap_or("") };
                ui.label(RichText::new(tf!("« {} », lancé par une action  ·  {st}", r.name)).color(TEXT()).font(reg(12.5)));
            });
        }

        let mut clicked: Option<(u64, bool, bool)> = None;
        let sel_set = self.w.sched_rec.selected.clone();
        let sel = self.w.sched_rec.sel;
        let waiting = self.w.sched_rec.drafts.ids();
        let recs = std::cell::RefCell::new(&mut shown);
        split_view(
            ui,
            430.0,
            |ui| {
                let widths = if ui.available_width() > 800.0 {
                    col_widths(&[34.0, 172.0, -1.3, -1.4, 72.0, 96.0], ui.available_width() - 14.0)
                } else {
                    col_widths(&[30.0, 172.0, -1.2, -1.2, 48.0, 84.0], ui.available_width() - 14.0)
                };
                header_row(ui, &["", t!("Horaires"), t!("Nom"), t!("Jours / Période"), t!("^VST"), t!("^État")], &widths, None);
                let recs = recs.borrow();
                let mut list: Vec<&ScheduledRecording> = recs.iter().collect();
                list.sort_by_key(|r| r.start_time);
                egui::ScrollArea::vertical().id_salt("sched_recs").auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    if list.is_empty() {
                        ui.add_space(12.0);
                        note(ui, t!("Aucun enregistrement programmé. Cliquez sur « Nouvel enregistrement » pour en créer un."));
                    }
                    for r in list {
                        let running = active_status.contains_key(&r.id);
                        let c = |c: Color32| if running || r.enabled { c } else { FAINT() };
                        let slot = format!("{} → {}", fmt_hms(r.start_time as i64), fmt_hms(r.end_time as i64));
                        let period = match (r.date_from.trim().is_empty(), r.date_to.trim().is_empty()) {
                            (true, true) => days_label(&r.days),
                            (false, true) => tf!("{} · dès {}", days_label(&r.days), fmt_date(&r.date_from)),
                            (true, false) => tf!("{} · jusqu'au {}", days_label(&r.days), fmt_date(&r.date_to)),
                            (false, false) => format!("{} · {} → {}", days_label(&r.days), fmt_date(&r.date_from), fmt_date(&r.date_to)),
                        };
                        let dsp_lbl = if r.apply_dsp { t!("Oui") } else { t!("Non") };
                        let (state_lbl, state_col) = if paused.contains_key(&r.id) {
                            (t!("EN PAUSE"), CAUTION())
                        } else if running {
                            (t!("EN COURS"), REC_HOVER())
                        } else if r.enabled {
                            (t!("Prévu"), OK())
                        } else {
                            (t!("Inactif"), FAINT())
                        };
                        let ic_col = if running { REC_HOVER() } else { c(MUTED()) };
                        let cells = [
                            if waiting.contains(&r.id) { Cell::new("●").fg(CAUTION()).center() } else { Cell::icon((widgets::glyph(Icon::Record), ic_col)) },
                            Cell::num(slot).fg(c(TEXT())),
                            Cell::new(r.name.clone()).bold().fg(c(TEXT())),
                            Cell::new(period).fg(c(SOFT())),
                            Cell::new(dsp_lbl).fg(c(if r.apply_dsp { ACCENT_TEXT() } else { SOFT() })).center(),
                            Cell::new(state_lbl).fg(state_col).center(),
                        ];
                        if grid_row(ui, &cells, &widths, sel_set.contains(&r.id), ui.id().with(("srec", r.id))).clicked() {
                            let mods = ui.input(|i| i.modifiers);
                            clicked = Some((r.id, mods.command || mods.ctrl, mods.shift));
                        }
                    }
                });
            },
            |ui, w| {
                let mut recs = recs.borrow_mut();
                if sel_set.len() > 1 {
                    heading(ui, &tf!("{} enregistrements sélectionnés", sel_set.len()));
                    hint(ui, t!("Utilisez les actions ci-dessous pour modifier la sélection en lot."));
                    ui.add_space(10.0);
                    if btn(ui, Look::Primary, t!("Activer la sélection"), vec2(w, 34.0), can.edit).clicked() {
                        for r in recs.iter_mut().filter(|r| sel_set.contains(&r.id)) {
                            r.enabled = true;
                        }
                    }
                    ui.add_space(4.0);
                    if btn(ui, Look::Neutral, t!("Désactiver la sélection"), vec2(w, 34.0), can.edit).clicked() {
                        for r in recs.iter_mut().filter(|r| sel_set.contains(&r.id)) {
                            r.enabled = false;
                        }
                    }
                    ui.add_space(10.0);
                    if btn(ui, Look::Danger, &tf!("{G_TRASH}  Supprimer la sélection"), vec2(w, 34.0), can.delete).clicked() {
                        drop_ids = sel_set.clone();
                    }
                    return;
                }
                let edit_id = sel.or_else(|| sel_set.iter().copied().next());
                let Some(r) = edit_id.and_then(|id| recs.iter_mut().find(|r| r.id == id)) else {
                    note(ui, t!("Choisissez un enregistrement programmé dans la liste pour le modifier."));
                    return;
                };
                let running = active_status.get(&r.id);
                if let Some(st) = running {
                    egui::Frame::none()
                        .fill(CARD())
                        .rounding(8.0)
                        .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("●").color(REC_HOVER()).font(bold(13.0)));
                                ui.add(egui::Label::new(RichText::new(st).color(TEXT()).font(bold(12.5))).truncate());
                            });
                            pause_ids.extend(pause_button(ui, r.id, &paused));
                            if let Some(ads) = paused.get(&r.id) {
                                ui.label(RichText::new(if *ads { t!("En pause pendant la publicité") } else { t!("En pause : rien n'est écrit") }).color(CAUTION()).font(bold(12.5)));
                            }
                        });
                    ui.add_space(6.0);
                }
                let dirty = waiting.contains(&r.id);
                ui.horizontal(|ui| {
                    if btn(ui, Look::Primary, &tf!("{G_SAVE}  Enregistrer"), vec2(w * 0.5 - 4.0, 34.0), can.edit.when(dirty)).clicked() {
                        keep.push(r.id);
                    }
                    if btn(ui, Look::Neutral, t!("Annuler"), vec2(w * 0.5 - 4.0, 34.0), dirty).on_hover_text(t!("Revient à la fiche telle qu'elle était enregistrée")).clicked() {
                        undo.push(r.id);
                    }
                });
                if dirty {
                    ui.add(egui::Label::new(RichText::new(t!("●  Fiche pas encore enregistrée : ses anciens réglages restent en place.")).font(reg(11.5)).color(CAUTION())).wrap());
                }
                ui.add_space(4.0);
                lock::sheet(ui, can.edit, |ui| {
                form(ui, t!("Nom"), |ui| field(ui, &mut r.name, w, t!("Ex: Émission du matin"), false));
                form(ui, "", |ui| check(ui, &mut r.enabled, t!("Enregistrement actif")));
                ui.push_id(("srec_start", r.id), |ui| {
                    form(ui, t!("Heure de début"), |ui| time_edit(ui, &mut r.start_time, true));
                });
                ui.push_id(("srec_end", r.id), |ui| {
                    form(ui, t!("Heure de fin"), |ui| time_edit(ui, &mut r.end_time, true));
                });
                if r.end_time <= r.start_time {
                    let msg = if r.end_time == r.start_time {
                        t!("L'heure de fin doit être différente de l'heure de début.")
                    } else {
                        t!("Plage nocturne : l'enregistrement se terminera le lendemain.")
                    };
                    ui.label(RichText::new(msg).font(reg(11.5)).color(if r.end_time == r.start_time { WARN() } else { SOFT() }));
                }
                ui.add_space(4.0);
                form(ui, t!("Jours (récurrence hebdomadaire)"), |ui| days_edit(ui, &mut r.days));
                ui.horizontal(|ui| {
                    form(ui, t!("Date de début (optionnelle)"), |ui| date_edit(ui, "srec_from", &mut r.date_from, (w - 16.0) * 0.5, t!("AAAA-MM-JJ")));
                    ui.add_space(8.0);
                    form(ui, t!("Date de fin (optionnelle)"), |ui| date_edit(ui, "srec_to", &mut r.date_to, (w - 16.0) * 0.5, t!("AAAA-MM-JJ")));
                });
                small_hint(ui, t!("Les jours cochés ci-dessus restent respectés à l'intérieur de la période choisie."));
                ui.add_space(4.0);
                check(ui, &mut r.apply_dsp, t!("Appliquer le traitement VST (MasterMe / Stereo Tools)"));
                if running.is_some() && r.apply_dsp {
                    crate::windows::vst_status(ui, &self.bus.vst);
                }
                ui.add_space(4.0);
                crate::action_list::quality_edit(ui, ("srec", r.id), &mut r.format, &like, &codecs);
                });
                let codec = logger.with(r.format).codec;
                let lack = codecs.file_error(codec);
                if let Some(e) = lack.as_ref().filter(|_| running.is_none()) {
                    ui.add(egui::Label::new(RichText::new(e).font(reg(11.5)).color(BAD())).wrap());
                }
                lock::gate(ui, can.edit, |ui| {
                form(ui, t!("Dossier de destination"), |ui| {
                    let hint = if logger.folder.is_empty() { t!("Défaut : dossier Enregistrements") } else { t!("Défaut : dossier de la Pige") };
                    ui.horizontal(|ui| {
                        let fw = (w - 110.0).max(120.0);
                        field(ui, &mut r.folder, fw, hint, false);
                        if let Some(d) = crate::pick::new(("srec", r.id)).folder(push(ui, &tf!("{G_FOLDER}  Choisir"))) {
                            r.folder = d.to_string_lossy().to_string();
                        }
                    });
                });
                check(ui, &mut r.pause_ads, t!("Pause automatique pendant les publicités")).on_hover_text(t!("L'enregistrement s'arrête au début de chaque publicité et reprend après, dans le même fichier"));
                check(ui, &mut r.ftp, t!("Envoyer sur le serveur FTP une fois terminé"));
                if r.ftp && !ftp_ready {
                    ui.label(RichText::new(t!("L'envoi FTP n'est pas activé : voir Configuration > Serveur FTP.")).font(reg(11.5)).color(WARN()));
                } else if r.ftp {
                    ui.label(RichText::new(tf!("Dossier distant : {}", if ftp_dir.trim().is_empty() { t!("accueil du compte") } else { &ftp_dir })).font(reg(11.0)).color(MUTED()));
                }
                ui.add_space(4.0);
                form(ui, t!("Si un fichier du même nom existe déjà"), |ui| {
                    egui::ComboBox::from_id_salt(("srec_conflict", r.id))
                        .selected_text(r.conflict.label())
                        .width(w)
                        .show_ui(ui, |ui| {
                            for opt in RecConflict::ALL {
                                ui.selectable_value(&mut r.conflict, opt, opt.label());
                            }
                        });
                    let ex_stem = crate::streaming::scheduled_rec_stem(&r.name, r.conflict, crate::ntp::now());
                    ui.label(
                        RichText::new(tf!("Exemple : {ex_stem}.{}", codec.ext()))
                            .font(reg(11.0))
                            .color(MUTED()),
                    );
                });
                });
                if !r.last_recorded.is_empty() {
                    ui.label(RichText::new(tf!("Dernier enreg. : {}", fmt_date(&r.last_recorded))).font(reg(11.0)).color(MUTED()));
                }
                ui.add_space(10.0);
                if running.is_some() {
                    if btn(ui, Look::Danger, &tf!("{G_STOP}  Arrêter l'enregistrement"), vec2(w, 34.0), true).clicked() {
                        stop_ids.push(r.id);
                    }
                } else if btn(ui, Look::Primary, &tf!("{G_PLAY}  Démarrer maintenant"), vec2(w, 34.0), !dirty && r.start_time != r.end_time && lack.is_none()).on_disabled_hover_text(if dirty { t!("Enregistrez d'abord la fiche") } else { t!("À corriger d'abord : voir plus haut") }).clicked() {
                    start_id = Some(r.id);
                }
            },
        );

        self.w.sched_rec.drafts.note(&self.db.scheduled_recordings, &shown);
        if !undo.is_empty() {
            self.w.sched_rec.drafts.undo(&mut self.db.scheduled_recordings, &undo);
            self.status = t!("Modifications annulées").into();
        } else if !keep.is_empty() && self.lock_says(self.can_on_all(keep.iter().copied(), |l| l.recordings).edit) {
            self.w.sched_rec.drafts.keep(&mut self.db.scheduled_recordings, &keep);
            self.save();
            self.status = tf!("{} enregistrement(s) programmé(s) sauvegardé(s)", keep.len());
        }
        if !drop_ids.is_empty() {
            let ids: Vec<u64> = drop_ids.iter().copied().collect();
            let name = |id: u64| shown.iter().find(|r| r.id == id).map(|r| r.name.trim()).filter(|n| !n.is_empty());
            let msg = match ids[..] {
                [id] => name(id).map_or_else(|| t!("Voulez-vous vraiment supprimer cet enregistrement programmé ?").into(), |n| tf!("Voulez-vous vraiment supprimer l'enregistrement programmé « {n} » ?")),
                _ => tf!("Voulez-vous vraiment supprimer {} enregistrements programmés ?", ids.len()),
            } + t!(" Les fichiers déjà enregistrés restent.");
            self.ask_delete(crate::windows::DeleteTarget::Recordings(ids), t!("Supprimer des enregistrements programmés"), msg);
        }
        if let Some((id, ctrl, shift)) = clicked {
            if shift {
                if let Some(anc) = self.w.sched_rec.anchor.or(self.w.sched_rec.sel) {
                    if let (Some(a), Some(b)) = (ordered_ids.iter().position(|x| *x == anc), ordered_ids.iter().position(|x| *x == id)) {
                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                        if !ctrl {
                            self.w.sched_rec.selected.clear();
                        }
                        for &rid in &ordered_ids[lo..=hi] {
                            self.w.sched_rec.selected.insert(rid);
                        }
                    } else {
                        self.w.sched_rec.selected.insert(id);
                    }
                } else {
                    self.w.sched_rec.selected.clear();
                    self.w.sched_rec.selected.insert(id);
                    self.w.sched_rec.anchor = Some(id);
                }
                self.w.sched_rec.sel = Some(id);
            } else if ctrl {
                if !self.w.sched_rec.selected.remove(&id) {
                    self.w.sched_rec.selected.insert(id);
                }
                self.w.sched_rec.sel = if self.w.sched_rec.selected.contains(&id) {
                    Some(id)
                } else {
                    self.w.sched_rec.selected.iter().copied().next()
                };
                self.w.sched_rec.anchor = Some(id);
            } else {
                self.w.sched_rec.selected.clear();
                self.w.sched_rec.selected.insert(id);
                self.w.sched_rec.sel = Some(id);
                self.w.sched_rec.anchor = Some(id);
            }
        }
        for (id, on) in pause_ids {
            self.pause_scheduled_rec(id, on);
        }
        for id in stop_ids {
            self.stop_scheduled_rec(id);
        }
        if let Some(id) = start_id {
            self.start_scheduled_rec_now(id, true);
        }
    }
}

impl App {
    /// Retire des enregistrements programmés, après confirmation, et arrête ceux en cours.
    pub fn drop_recordings(&mut self, ids: &[u64]) {
        self.db.scheduled_recordings.retain(|r| !ids.contains(&r.id));
        self.w.sched_rec.selected.clear();
        (self.w.sched_rec.sel, self.w.sched_rec.anchor) = (None, None);
        ids.iter().for_each(|id| self.stop_scheduled_rec(*id));
        self.save();
    }
}

pub fn fmt_date(s: &str) -> String {
    // AAAA-MM-JJ -> JJ-MM-AA
    let p: Vec<&str> = s.split('-').collect();
    if p.len() == 3 && p[0].len() == 4 {
        format!("{}-{}-{}", p[2], p[1], &p[0][2..])
    } else {
        s.to_string()
    }
}

/// Début, Next et fondu d'une publicité, calculés à l'ajout et réglables ici.
/// Vrai : réglés à la main ; faux : à recalculer.
fn spot_points(ui: &mut Ui, sp: &mut Spot, w: f32) -> Option<bool> {
    if sp.path.trim().is_empty() {
        return None;
    }
    let third = vec2((w - 24.0) / 3.0, 28.0);
    let mut m = sp.air_marks();
    let len = sp.duration.max(m.end);
    let mut hand = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let mut one = |ui: &mut Ui, label: &str, v: &mut f64, range: std::ops::RangeInclusive<f64>| {
            form(ui, label, |ui| hand |= ui.add_sized(third, egui::DragValue::new(v).range(range).speed(0.02).fixed_decimals(2).suffix(" s")).changed());
        };
        one(ui, t!("Début"), &mut m.start, 0.0..=(m.end - 0.2).max(0.0));
        one(ui, t!("Next"), &mut m.end, m.start + 0.2..=len.max(m.start + 0.2));
        one(ui, t!("Fade out"), &mut sp.fade_out, 0.0..=15.0);
    });
    if hand {
        (sp.marks, sp.points) = (m, Points::Done);
    }
    let hint = t!("Recalculer Début et Next d'après le son : la publicité passe en entier, seuls les blancs sont retirés");
    let auto = sp.points == Points::Done && btn(ui, Look::Ghost, t!("Points auto"), vec2(0.0, 28.0), true).on_hover_text(hint).clicked();
    if auto {
        sp.replace_file(sp.path.clone());
    }
    ui.add_space(4.0);
    if auto { Some(false) } else { hand.then_some(true) }
}

/// Colonnes de la liste des chansons, dans l'ordre ; vide : toujours montrée.
const SONG_COLS: [&str; 16] = ["", "", "", "langue", "styles", "annee", "bpm", "appreciation", "priorite", "intro", "refrain", "outro", "duree", "lectures", "ajoutee", "diffusee"];

#[cfg(test)]
mod list_tests {
    use super::*;

    /// « Annuler les changements » : la playlist redevient celle de la base, et rien n'attend plus d'être sauvé.
    #[test]
    fn annuler_les_changements() {
        let mut p = PleState::default();
        let jeu = |s: &str| PlaylistItem { title: s.into(), ..Default::default() };
        p.edit.items = vec![jeu("a")];
        assert!(p.unsaved());
        p.sync_history(false);
        p.edit.items.push(jeu("b"));
        p.sync_history(false);
        p.blank();
        assert!(!p.unsaved() && !p.to_save() && p.edit.items.is_empty());
        assert!(p.undo() && p.edit.items.len() == 2, "Ctrl+Z ramène les changements");
    }

    #[test]
    fn maj_clic_ne_prend_que_les_lignes_visibles() {
        // La base contient 1 à 9 ; le filtre ne montre que ces lignes.
        let shown = [2, 5, 9, 4];
        assert_eq!(shown_between(&shown, 2, 9), [2, 5, 9]);
        assert_eq!(shown_between(&shown, 4, 5), [5, 9, 4]);
        // La première ligne n'est plus visible : seule la deuxième est prise.
        assert_eq!(shown_between(&shown, 7, 9), [9]);
    }

    #[test]
    fn liste_filtree_triee_et_rapide() {
        let mut db = Database::default();
        db.songs = (1..=17_000).map(|id| Song { id, artist: format!("Artiste {}", (id * 7919) % 5000), title: format!("Titre {id}"), album: "Un album".into(), year: 1960 + (id % 60) as i32, path: format!("D:/Musique/Dossier/{id}.mp3"), ..Default::default() }).collect();
        let mut f = LibState::default();
        let rows = lib_rows(&db.songs, &f, &|_| false, 0);
        assert_eq!(rows.len(), 17_000);
        assert!(rows.windows(2).all(|w| db.songs[w[0]].artist.to_lowercase() <= db.songs[w[1]].artist.to_lowercase()));
        // La liste gardée n'est réutilisée que si rien n'a changé.
        let key = f.key(17_000);
        assert!(key == f.key(17_000) && key != f.key(16_999));
        f.artist = "ARTISTE 12".into();
        assert_ne!(key, f.key(17_000));
        f.sort = 6;
        f.asc = false;
        let rows = lib_rows(&db.songs, &f, &|id| id % 2 == 0, 0);
        assert!(!rows.is_empty() && rows.iter().all(|i| db.songs[*i].artist.starts_with("Artiste 12")));
        assert!(rows.windows(2).all(|w| db.songs[w[0]].year >= db.songs[w[1]].year));
        f = LibState::default();
        let t = std::time::Instant::now();
        let mut l = LibRows::new(&db, &f, 0, &|_| false, None);
        println!("première fois : {:?}", t.elapsed());
        let t = std::time::Instant::now();
        for _ in 0..20 {
            l = LibRows::new(&db, &f, 0, &|_| false, Some(&l));
        }
        println!("liste refaite : {:?}", t.elapsed() / 20);
        // Ce que l'ancienne vue refaisait à chaque image.
        let t = std::time::Instant::now();
        for _ in 0..5 {
            let mut r: Vec<&Song> = db.songs.iter().collect();
            r.sort_by(|a, b| a.artist.to_lowercase().cmp(&b.artist.to_lowercase()));
            std::hint::black_box((r, db.songs.iter().map(|s| s.artist.to_lowercase()).collect::<HashSet<String>>(), all_styles(&db), all_languages(&db)));
        }
        println!("avant, à chaque image : {:?}", t.elapsed() / 5);
    }

    #[test]
    fn renommer_sans_rien_perdre() {
        let d = std::env::temp_dir().join(format!("rt-renomme-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let file = |n: &str| d.join(n).to_string_lossy().to_string();
        std::fs::write(file("a.mp3"), "a").unwrap();
        std::fs::write(file("Pris - Titre.mp3"), "b").unwrap();
        let mut s = Song { path: file("a.mp3"), artist: "Pris".into(), title: "Titre".into(), ..Default::default() };
        assert!(rename_song(&s).unwrap_err().contains("existe"));
        (s.artist, s.title) = ("AC/DC".into(), "Who? \"Live\"...".into());
        let new = rename_song(&s).unwrap();
        assert_eq!(new, file("AC_DC - Who_ _Live_.mp3"));
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "a");
        let mut db = Database { songs: vec![s.clone()], queue: vec![PlaylistItem { path: s.path.clone(), ..Default::default() }], ..Default::default() };
        db.moved_file(&s.path, &new);
        assert!(db.songs[0].path == new && db.queue[0].path == new);
        s.title.clear();
        assert!(rename_song(&s).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Fichier nommé en japonais : ouvert, décodé, renommé, exporté en CSV et relu.
    #[test]
    fn fichier_japonais_de_bout_en_bout() {
        let d = std::env::temp_dir().join(format!("rtone_ja_{}", std::process::id())).join("音楽　フォルダ");
        std::fs::create_dir_all(&d).unwrap();
        let old = d.join("ｶﾞﾝﾀﾞﾑ・夜（ライブ）.wav");
        let mut w = hound::WavWriter::create(&old, hound::WavSpec { channels: 1, sample_rate: 44100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
        (0..44100).for_each(|i| w.write_sample(((i as f32 * 0.06).sin() * 9000.0) as i16).unwrap());
        w.finalize().unwrap();
        let mut s = Song { id: 1, path: old.to_string_lossy().into(), artist: "宇多田ヒカル".into(), title: "桜流し".into(), ..Default::default() };
        let plays = |p: &str| crate::audio::quick_duration(p).is_some_and(|l| (l - 1.0).abs() < 0.05) && crate::audio::decoder(p, false).unwrap().any(|v| v.unsigned_abs() > 3000);
        assert!(plays(&s.path));
        s.path = rename_song(&s).unwrap();
        assert!(s.path.ends_with("宇多田ヒカル - 桜流し.wav") && plays(&s.path) && !old.exists());
        let csv = d.join("楽曲.csv");
        std::fs::write(&csv, crate::csv_io::export_songs_csv(&[s.clone()])).unwrap();
        let back = crate::csv_io::parse_native_csv(&std::fs::read(&csv).unwrap(), 0.0).unwrap();
        assert_eq!((&back[0].artist, &back[0].title, &back[0].path), (&s.artist, &s.title, &s.path));
        assert_eq!(parse_file_name(&s.path.replace('\\', "/")).0, "宇多田ヒカル");
        std::fs::remove_dir_all(d.parent().unwrap()).unwrap();
    }

    #[test]
    fn barre_alphabetique_et_recherche() {
        let who = ["Abba", "Édith Piaf", "宇多田ヒカル", "ＡＫＢ４８", "50 Cent", "Кино", "", "ｶﾞﾝﾀﾞﾑ"];
        let songs: Vec<Song> = who.iter().enumerate().map(|(i, a)| Song { id: i as u64 + 1, artist: a.to_string(), ..Default::default() }).collect();
        let shown = |f: &LibState| {
            let mut v = lib_rows(&songs, f, &|_| false, 0);
            v.sort();
            v
        };
        let base = || LibState { rating_to: 10, ..Default::default() };
        let letter = |c| shown(&LibState { letter: Some(c), ..base() });
        assert_eq!((letter('A'), letter('E'), letter('#')), (vec![0, 3], vec![1], vec![2, 4, 5, 6, 7]));
        assert_eq!(shown(&base()).len(), who.len());
        let find = |t: &str| shown(&LibState { artist: t.into(), ..base() });
        assert_eq!((find("akb48"), find("ガンダム"), find("ＡＢＢＡ"), find("ヒカル")), (vec![3], vec![7], vec![0], vec![2]));
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;

    /// Un point reste dans le fichier, et le Début avant Next.
    #[test]
    fn points_dans_le_fichier() {
        let mut m = Marks { start: 1.0, end: 180.0, ..Default::default() };
        mark_set(&mut m, 5, 900.0, 200.0);
        assert_eq!(m.end, 200.0);
        mark_set(&mut m, 0, 250.0, 200.0);
        assert!((m.start - 199.9).abs() < 1e-6);
        mark_set(&mut m, 0, f64::NAN, 200.0);
        assert_eq!(m.start, 0.0);
        mark_set(&mut m, 0, 10.0, 200.0);
        mark_set(&mut m, 5, 2.0, 200.0);
        assert!((m.end - 10.1).abs() < 1e-6);
        mark_put(&mut m, 1, 0.0, 200.0);
        assert_eq!(m.intro, 0.01);
        // Durée inconnue : pas de borne haute.
        mark_set(&mut m, 4, 500.0, 0.0);
        assert_eq!(m.outro, 500.0);
    }

    /// Le nom, l'horaire et les options s'annulent aussi ; un texte tapé compte comme un seul changement.
    /// Après une suppression, la playlist vide qui s'ouvre n'a rien à sauver.
    #[test]
    fn playlist_vide_rien_a_sauver() {
        let mut p = PleState { list_tab: 1, ..Default::default() };
        p.edit = SavedPlaylist { id: 7, title: "Matinale".into(), kind: PlaylistKind::Template, items: vec![PlaylistItem::default()], ..Default::default() };
        p.editing_id = Some(7);
        assert!(p.is_dirty() && p.to_save());
        p.blank();
        assert!(!p.is_dirty() && !p.to_save());
        assert!(p.editing_id.is_none() && p.edit.items.is_empty() && p.edit.kind == PlaylistKind::Template);
        p.edit.title = "Soirée".into();
        p.dirty = None;
        assert!(p.is_dirty() && p.to_save());
    }

    #[test]
    fn regler_plusieurs_lignes_aleatoires() {
        let slot = PlaylistItem::random_song(Default::default());
        let fixed = PlaylistItem { rule: None, ..slot.clone() };
        let jingle = PlaylistItem { uid: 7, kind: ItemKind::Jingle, path: "a.mp3".into(), on_end: vec![crate::command::Command::StopAutomation], ..Default::default() };
        let mut l = vec![slot.clone(), fixed, jingle, slot, PlaylistItem::random_jingle(Default::default())];
        let sel = (0..5).collect();
        assert_eq!(random_rows(&l, &sel, 0), Some(vec![0, 3]));
        assert_eq!(random_rows(&l, &sel, 1), None);
        assert_eq!(random_rows(&l, &sel, 2), Some(vec![2, 4]));
        // Un jingle précis devient un tirage au sort, à la même place et avec ses actions.
        l[2].to_random_jingle(RandomRule::jingles(vec!["Sweeper".into()], vec![]));
        assert!(l[2].undecided() && l[2].uid == 7 && l[2].on_end.len() == 1 && l[2].title.ends_with("Sweeper"));
    }

    #[test]
    fn famille_et_groupe_de_plusieurs_jingles() {
        let mut l: Vec<Jingle> = (1..=3).map(|id| Jingle { id, family: "F".into(), group: "G".into(), ..Default::default() }).collect();
        let ids = [1, 3].into();
        assert_eq!((super::set_label(&mut l, &ids, true, " Sweeper "), super::set_label(&mut l, &ids, false, "Matin")), (2, 2));
        let got: Vec<_> = l.iter().map(|j| (j.family.as_str(), j.group.as_str())).collect();
        assert_eq!(got, [("Sweeper", "Matin"), ("F", "G"), ("Sweeper", "Matin")]);
    }

    #[test]
    fn annuler_les_reglages_de_la_playlist() {
        let mut p = PleState { editing_id: Some(1), ..Default::default() };
        p.edit.rev = 3;
        p.edit.title.clear();
        p.sync_history(false);
        for t in ["M", "Ma", "Mat"] {
            p.edit.title = t.into();
            p.sync_history(true);
        }
        assert!(p.can_undo() && p.undo_stack.is_empty());
        p.sync_history(false);
        p.edit.start_minute = 480;
        p.sync_history(false);
        p.edit.ignore_distance = true;
        p.edit.rev = 4;
        assert!(p.undo() && !p.edit.ignore_distance && p.edit.start_minute == 480);
        assert!(p.undo() && p.edit.start_minute == 0 && p.edit.title == "Mat");
        assert!(p.undo() && p.edit.title.is_empty() && !p.undo());
        assert!(p.redo() && p.redo() && p.edit.start_minute == 480);
        assert_eq!(p.edit.rev, 4, "ce que RT One note lui-même ne revient pas en arrière");
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    #[test]
    fn retirer_une_ligne_de_la_selection() {
        let mut p = PleState::default();
        p.edit.items = vec![PlaylistItem::default(); 6];
        let set = |p: &PleState| p.sel_set.iter().copied().collect::<Vec<_>>();
        p.click(1, false, false);
        p.click(3, true, false);
        p.click(4, true, false);
        p.click(3, true, false);
        p.follow();
        assert_eq!((set(&p), p.sel), (vec![1, 4], Some(1)), "la ligne 3 n'est plus choisie, ni courante");
        // La croix d'une autre ligne : les mêmes lignes restent choisies.
        p.edit.items.remove(0);
        p.removed(0);
        assert_eq!((set(&p), p.sel), (vec![0, 3], Some(0)));
        p.click(0, true, false);
        p.click(3, true, false);
        p.follow();
        assert_eq!((set(&p), p.sel), (vec![], None));
        p.click(1, false, false);
        p.click(3, false, true);
        p.click(2, true, false);
        assert_eq!((set(&p), p.sel), (vec![1, 3], Some(1)));
        // Un ajout choisit sa ligne : elle devient la seule.
        p.sel = Some(4);
        p.follow();
        assert_eq!(set(&p), [4]);
    }
}
