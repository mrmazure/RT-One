//! Configuration > Quotas : part des chansons diffusées qui répondent à des critères (langue, style, interprète...),
//! par jour et sur une période, d'après les relevés d'antenne (`logs/chansons`).

use crate::app::App;
use crate::audience::day_name;
use crate::command::hm;
use crate::csv_io::{csv_escape, parse_csv_rows};
use crate::editors::{action, right, year_edit};
use crate::model::{fmt_dec1, Song};
use crate::theme::*;
use crate::widgets::{col_widths, cut_tip, grid_row, header_row, Cell};
use crate::windows::{all_languages, all_styles, date_edit, time_edit};
use chrono::{Datelike, Duration, NaiveDate};
use egui::{pos2, vec2, Align2, Color32, Rect, RichText, Sense, Ui};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::Instant;

/// Un quota : ce qui compte, et l'objectif.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Quota {
    pub name: String,
    /// L'objectif est un maximum.
    pub most: bool,
    /// L'objectif est un nombre de chansons par jour, sinon un pourcentage.
    pub per_day: bool,
    pub goal: f64,
    /// Un seul critère rempli suffit.
    pub any: bool,
    pub languages: Vec<String>,
    pub styles: Vec<String>,
    /// Interprètes, séparés par des virgules.
    pub artists: String,
    pub comment: String,
    pub year_from: i32,
    pub year_to: i32,
}

impl Default for Quota {
    fn default() -> Self {
        Quota { name: String::new(), most: false, per_day: false, goal: 30.0, any: false, languages: vec![], styles: vec![], artists: String::new(), comment: String::new(), year_from: 0, year_to: 0 }
    }
}

/// Ce que les quotas regardent dans une chanson.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Facts {
    path: String,
    artist: String,
    title: String,
    album: String,
    styles: [String; 3],
    language: String,
    year: i32,
    comment: String,
}

fn low(s: &str) -> String {
    s.trim().to_lowercase()
}

/// `name` est dans `text`, en mots entiers (« Mika » n'est pas dans « Mikado »).
fn has_name(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(i, _)| {
        let out = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        out(text[..i].chars().next_back()) && out(text[i + name.len()..].chars().next())
    })
}

impl Quota {
    fn label(&self) -> String {
        if self.name.trim().is_empty() { t!("Quota sans nom").into() } else { self.name.trim().into() }
    }

    fn names(&self) -> Vec<String> {
        self.artists.split([',', ';', '\n']).map(low).filter(|n| !n.is_empty()).collect()
    }

    /// Rien à chercher : le quota n'est pas encore défini.
    fn blank(&self) -> bool {
        self.languages.is_empty() && self.styles.is_empty() && self.names().is_empty() && self.comment.trim().is_empty() && self.year_from <= 0 && self.year_to <= 0
    }

    fn accepts(&self, f: &Facts) -> bool {
        let mut tests = vec![];
        if !self.languages.is_empty() {
            tests.push(self.languages.iter().any(|l| low(l) == low(&f.language)));
        }
        if !self.styles.is_empty() {
            tests.push(self.styles.iter().any(|l| f.styles.iter().any(|s| low(l) == low(s))));
        }
        let names = self.names();
        if !names.is_empty() {
            let artist = low(&f.artist);
            tests.push(names.iter().any(|n| has_name(&artist, n)));
        }
        let c = low(&self.comment);
        if !c.is_empty() {
            tests.push(f.comment.to_lowercase().contains(&c));
        }
        if self.year_from > 0 || self.year_to > 0 {
            tests.push(f.year > 0 && f.year >= self.year_from && (self.year_to <= 0 || f.year <= self.year_to));
        }
        if self.any { tests.contains(&true) } else { !tests.is_empty() && !tests.contains(&false) }
    }

    fn goal_text(&self) -> String {
        let n = fmt_dec1(self.goal);
        match (self.most, self.per_day) {
            (false, false) => tf!("au moins {n} %"),
            (true, false) => tf!("au plus {n} %"),
            (false, true) => tf!("au moins {n} par jour"),
            (true, true) => tf!("au plus {n} par jour"),
        }
    }

    fn criteria(&self) -> String {
        let mut p = vec![];
        if !self.languages.is_empty() {
            p.push(self.languages.join(", "));
        }
        if !self.styles.is_empty() {
            p.push(tf!("Styles: {}", self.styles.join(", ")));
        }
        if !self.names().is_empty() {
            p.push(tf!("Interprètes : {}", self.artists.trim()));
        }
        if !self.comment.trim().is_empty() {
            p.push(tf!("Comm: {}", self.comment.trim()));
        }
        if self.year_from > 0 || self.year_to > 0 {
            let y = |v: i32| if v > 0 { v.to_string() } else { "…".into() };
            p.push(format!("{}-{}", y(self.year_from), y(self.year_to)));
        }
        if p.is_empty() { t!("Aucun critère").into() } else { p.join(if self.any { t!("  ou  ") } else { t!("  et  ") }) }
    }

    /// Valeur comparée à l'objectif, sur `days` jours, et objectif tenu ou non.
    fn value(&self, hits: usize, songs: usize, days: usize) -> (f64, bool) {
        let v = if self.per_day { hits as f64 / days.max(1) as f64 } else { 100.0 * hits as f64 / songs.max(1) as f64 };
        (v, if self.most { v <= self.goal + 1e-9 } else { v + 1e-9 >= self.goal })
    }

    /// Valeur lisible. L'arrondi ne fait jamais croire à un objectif tenu qui ne l'est pas.
    fn shown(&self, (v, ok): (f64, bool)) -> String {
        let r = match (ok, self.most) {
            (false, false) => (v * 10.0).floor() / 10.0,
            (false, true) => (v * 10.0).ceil() / 10.0,
            _ => v,
        };
        if self.per_day { fmt_dec1(r) } else { format!("{} %", fmt_dec1(r)) }
    }
}

// ---------------------------------------------------------------- relevés

/// Chansons diffusées dans la période : chacune une seule fois dans `songs`, ses passages dans `plays`.
#[derive(Default, PartialEq)]
struct Data {
    songs: Vec<Facts>,
    /// Jour, heure, place dans `songs`.
    plays: Vec<(NaiveDate, String, usize)>,
    /// Fichiers impossibles à lire.
    failed: usize,
}

/// « chansons-2026-12-25.csv » ou « chansons-2026-12-25 (suite).csv ».
fn file_day(name: &str) -> Option<NaiveDate> {
    let rest = name.strip_prefix("chansons-")?;
    let day = NaiveDate::parse_from_str(rest.get(..10)?, "%Y-%m-%d").ok()?;
    [".csv", " (suite).csv"].contains(&&rest[10..]).then_some(day)
}

fn load(dir: &Path, from: Option<NaiveDate>, to: Option<NaiveDate>) -> Data {
    let mut out = Data::default();
    let mut known: HashMap<Facts, usize> = HashMap::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Some(day) = e.file_name().to_str().and_then(file_day) else { continue };
        if from.is_some_and(|d| day < d) || to.is_some_and(|d| day > d) {
            continue;
        }
        let Ok(bytes) = std::fs::read(e.path()) else {
            out.failed += 1;
            continue;
        };
        // L'ordre des colonnes est celui de `airlog::SONGS`.
        for r in parse_csv_rows(&bytes).1 {
            let c = |i: usize| r.get(i).map(|s| s.trim().to_string()).unwrap_or_default();
            if c(3).is_empty() && c(4).is_empty() && c(18).is_empty() {
                continue;
            }
            let f = Facts { artist: c(3), title: c(4), album: c(5), styles: [c(8), c(9), c(10)], language: c(11), year: c(12).parse().unwrap_or(0), comment: c(17), path: c(18) };
            let n = known.len();
            let i = *known.entry(f).or_insert(n);
            out.plays.push((day, c(1), i));
        }
    }
    out.songs = vec![Facts::default(); known.len()];
    for (f, i) in known {
        out.songs[i] = f;
    }
    out.plays.sort();
    out
}

/// Heures retenues chaque jour, en secondes : du début compris à la fin non comprise.
type Slot = Option<(u32, u32)>;

/// « 14:00:35 » en secondes.
fn seconds(time: &str) -> Option<u32> {
    let mut p = time.split(':').map(|n| n.trim().parse::<u32>().ok());
    let (h, m, s) = (p.next()??, p.next()??, p.next().unwrap_or(Some(0))?);
    (h < 24 && m < 60 && s < 60).then_some(h * 3600 + m * 60 + s)
}

/// De 22:00 à 02:00 garde le début et la fin de chaque jour ; deux heures égales gardent tout le jour.
fn in_slot(slot: Slot, time: &str) -> bool {
    let Some((a, b)) = slot.filter(|(a, b)| a != b) else { return true };
    seconds(time).is_some_and(|t| if a < b { (a..b).contains(&t) } else { t >= a || t < b })
}

#[derive(Clone, Default, Debug, PartialEq)]
struct Tally {
    songs: usize,
    /// Par quota.
    hits: Vec<usize>,
}

#[derive(Default)]
struct Report {
    slot: Slot,
    /// Les chansons de `Data`, telles que leur fiche les décrit aujourd'hui.
    songs: Vec<Facts>,
    /// Par chanson, puis par quota.
    fits: Vec<Vec<bool>>,
    days: BTreeMap<NaiveDate, Tally>,
    all: Tally,
    /// Passages de chansons sans langue.
    no_language: usize,
}

fn path_key(p: &str) -> String {
    p.trim().replace('/', "\\").to_ascii_lowercase()
}

fn report(data: &Data, quotas: &[Quota], base: &[Song], slot: Slot) -> Report {
    // La fiche actuelle l'emporte sur le relevé : une langue ajoutée après coup compte aussi pour le passé.
    let wanted: HashSet<String> = data.songs.iter().map(|s| path_key(&s.path)).filter(|p| !p.is_empty()).collect();
    let mut sheets: HashMap<String, &Song> = HashMap::new();
    for s in base {
        let k = path_key(&s.path);
        if wanted.contains(&k) {
            sheets.entry(k).or_insert(s);
        }
    }
    let songs: Vec<Facts> = data
        .songs
        .iter()
        .map(|f| match sheets.get(&path_key(&f.path)) {
            Some(s) => Facts {
                path: f.path.clone(),
                artist: s.artist.clone(),
                title: s.title.clone(),
                album: s.album.clone(),
                styles: [s.genre.clone(), s.style.clone(), s.genre3.clone()],
                language: s.language.clone(),
                year: s.year,
                comment: s.comment.clone(),
            },
            None => f.clone(),
        })
        .collect();
    let mut out = Report { slot, fits: songs.iter().map(|f| quotas.iter().map(|q| q.accepts(f)).collect()).collect(), ..Default::default() };
    out.all.hits = vec![0; quotas.len()];
    for (day, _, i) in data.plays.iter().filter(|p| in_slot(slot, &p.1)) {
        let d = out.days.entry(*day).or_insert_with(|| Tally { songs: 0, hits: vec![0; quotas.len()] });
        for t in [d, &mut out.all] {
            t.songs += 1;
            t.hits.iter_mut().zip(&out.fits[*i]).for_each(|(n, y)| *n += *y as usize);
        }
        out.no_language += songs[*i].language.trim().is_empty() as usize;
    }
    out.songs = songs;
    out
}

fn yes(b: bool) -> &'static str {
    if b { t!("Oui") } else { t!("Non") }
}

fn row(cells: &[String]) -> String {
    cells.iter().map(|c| csv_escape(c)).collect::<Vec<_>>().join(";") + "\r\n"
}

fn slot_text(slot: Slot) -> String {
    match slot.filter(|(a, b)| a != b) {
        Some((a, b)) => format!("{}-{}", hm(a), hm(b)),
        None => t!("Toute la journée").into(),
    }
}

/// Une ligne par jour, puis le total.
fn days_csv(r: &Report, quotas: &[Quota]) -> String {
    let mut head = vec![t!("Date").to_string(), t!("Tranche horaire").into(), t!("Chansons diffusées").into()];
    for q in quotas {
        let n = q.label();
        head.extend([n.clone(), if q.per_day { tf!("{n} (par jour)") } else { format!("{n} (%)") }, tf!("{n} : {}", q.goal_text())]);
    }
    let line = |name: String, t: &Tally, days: usize| {
        let mut c = vec![name, slot_text(r.slot), t.songs.to_string()];
        for (q, n) in quotas.iter().zip(&t.hits) {
            let pct = 100.0 * *n as f64 / t.songs.max(1) as f64;
            // La mesure est celle de l'objectif : une part des chansons, ou un nombre par jour.
            let shown = if q.per_day { *n as f64 / days.max(1) as f64 } else { pct };
            let ok = q.value(*n, t.songs, days).1;
            // Un quota sans critère ne se juge pas.
            c.extend([n.to_string(), format!("{shown:.2}").replace('.', ","), if q.blank() { "—" } else if ok { t!("Respecté") } else { t!("Non respecté") }.into()]);
        }
        row(&c)
    };
    let mut out = format!("\u{feff}{}", row(&head));
    r.days.iter().for_each(|(d, t)| out += &line(d.format("%d/%m/%Y").to_string(), t, 1));
    out + &line(t!("Total").into(), &r.all, r.days.len())
}

/// Chaque passage, avec les quotas où il compte.
fn plays_csv(d: &Data, r: &Report, quotas: &[Quota]) -> String {
    let mut head: Vec<String> = t!("Date;Heure;Interprète;Titre;Album;Langue;Style 1;Style 2;Style 3;Année;Fichier").split(';').map(String::from).collect();
    head.extend(quotas.iter().map(|q| q.label()));
    let mut out = format!("\u{feff}{}", row(&head));
    for (day, time, i) in d.plays.iter().filter(|p| in_slot(r.slot, &p.1)) {
        let f = &r.songs[*i];
        let [a, b, c] = f.styles.clone();
        let year = if f.year > 0 { f.year.to_string() } else { String::new() };
        let mut cells = vec![day.format("%d/%m/%Y").to_string(), time.clone(), f.artist.clone(), f.title.clone(), f.album.clone(), f.language.clone(), a, b, c, year, f.path.clone()];
        cells.extend(r.fits[*i].iter().map(|y| yes(*y).to_string()));
        out += &row(&cells);
    }
    out
}

fn export(name: &str, text: String) {
    crate::pick::new("export").add_filter("CSV", &["csv"]).set_file_name(format!("{name}.csv")).write(move |p| match std::fs::write(p, text) {
        Ok(()) => tf!("Quotas exportés : {}", p.display()),
        Err(e) => tf!("Quotas non exportés : {e}"),
    });
}

// ---------------------------------------------------------------- écran

pub struct Win {
    /// Onglet « Quotas à respecter ».
    pub define: bool,
    from: String,
    to: String,
    /// Ne compter que de `slot.0` à `slot.1`, chaque jour.
    hours: bool,
    slot: (u32, u32),
    /// Quota ouvert pour être modifié.
    pub edit: Option<usize>,
    data: Data,
    report: Report,
    /// Période lue, et quand.
    read: Option<(String, String, Instant)>,
    rx: Option<Receiver<Data>>,
    /// Quotas, heures et version de la base du calcul affiché.
    made: Option<(Vec<Quota>, Slot, u64)>,
    /// Données inventées pour une capture.
    sample: bool,
}

impl Default for Win {
    fn default() -> Self {
        let from = key(crate::ntp::now().date_naive() - Duration::days(6));
        Win { define: false, from, to: String::new(), hours: false, slot: (8 * 3600, 20 * 3600), edit: None, data: Data::default(), report: Report::default(), read: None, rx: None, made: None, sample: false }
    }
}

fn key(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn valid(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()
}

impl Win {
    /// Relit les relevés en arrière-plan : à l'ouverture, quand la période change et toutes les 30 secondes.
    fn refresh(&mut self, quotas: &[Quota], base: &[Song]) {
        if let Some(d) = crate::reply::take(&mut self.rx) {
            // Relus sans rien de nouveau : le calcul tient toujours.
            if d != self.data {
                (self.data, self.made) = (d, None);
            }
        }
        let old = self.read.as_ref().is_none_or(|(a, b, t)| *a != self.from || *b != self.to || t.elapsed().as_secs() >= 30);
        if self.rx.is_none() && old && !self.sample {
            let (tx, rx) = std::sync::mpsc::channel();
            let (from, to) = (valid(&self.from), valid(&self.to));
            let dir = crate::logger::logs_dir().join("chansons");
            std::thread::spawn(move || {
                let _ = tx.send(load(&dir, from, to));
            });
            (self.read, self.rx) = (Some((self.from.clone(), self.to.clone(), Instant::now())), Some(rx));
        }
        let slot = self.hours.then_some(self.slot);
        // Refait aussi quand une fiche a changé.
        let no = crate::model::BASE_NO.load(std::sync::atomic::Ordering::Relaxed);
        if self.made.as_ref().is_none_or(|(q, s, n)| q != quotas || *s != slot || *n != no) {
            self.report = report(&self.data, quotas, base, slot);
            self.made = Some((quotas.to_vec(), slot, no));
        }
    }

    /// Jours passés de la période sans aucun relevé. Sans date de début, rien n'est attendu.
    fn holes(&self) -> usize {
        let Some(from) = valid(&self.from) else { return 0 };
        let today = crate::ntp::now().date_naive();
        let to = valid(&self.to).unwrap_or(today).min(today);
        let all = ((to - from).num_days() + 1).max(0) as usize;
        all.saturating_sub(self.report.days.range(from..).take_while(|(d, _)| **d <= to).count())
    }
}

fn state(ok: bool) -> (Color32, &'static str) {
    if ok { (OK(), t!("Respecté")) } else { (BAD(), t!("Non respecté")) }
}

/// Un quota sur la période : sa valeur, une barre et l'objectif marqué dessus.
fn result(ui: &mut Ui, w: f32, q: &Quota, hits: usize, songs: usize, days: usize) {
    let v = q.value(hits, songs, days);
    let (color, word) = if q.blank() || songs == 0 { (MUTED(), "—") } else { state(v.1) };
    let (r, resp) = ui.allocate_exact_size(vec2(w, 74.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 8.0, CARD());
    let r = r.shrink2(vec2(12.0, 9.0));
    let line = |y: f32, h: f32| Rect::from_min_size(pos2(r.left() - 6.0, r.top() + y), vec2(r.width() + 12.0, h));
    let (top, low) = (line(0.0, 20.0), line(42.0, 16.0));
    let big = if q.blank() || songs == 0 { "—".into() } else { q.shown(v) };
    cell(p, top.with_max_x(top.right() - 220.0), &q.label(), bold(13.5), TEXT(), Align2::LEFT_CENTER);
    cell(p, top.with_min_x(top.right() - 110.0), &big, bold(17.0), color, Align2::RIGHT_CENTER);
    cell(p, top.with_min_x(top.right() - 220.0).with_max_x(top.right() - 110.0), word, bold(12.0), color, Align2::RIGHT_CENTER);
    let bar = Rect::from_min_size(pos2(r.left(), r.top() + 27.0), vec2(r.width(), 8.0));
    let full = if q.per_day { (v.0.max(q.goal) * 1.25).max(1.0) } else { 100.0 };
    let x = |n: f64| bar.left() + bar.width() * (n / full).clamp(0.0, 1.0) as f32;
    p.rect_filled(bar, 4.0, FIELD());
    if v.0 > 0.0 {
        p.rect_filled(bar.with_max_x(x(v.0).max(bar.left() + 4.0)), 4.0, color);
    }
    let g = x(q.goal).clamp(bar.left() + 1.0, bar.right() - 1.0);
    p.rect_filled(Rect::from_center_size(pos2(g, bar.center().y), vec2(2.0, 16.0)), 1.0, TEXT());
    let what = if q.blank() { t!("Aucun critère : à compléter dans « Quotas à respecter »").into() } else { tf!("{hits} chanson(s) sur {songs}") };
    cell(p, low.with_max_x(low.center().x + 60.0), &what, reg(11.0), SOFT(), Align2::LEFT_CENTER);
    cell(p, low.with_min_x(low.center().x + 60.0), &tf!("Objectif : {}", q.goal_text()), reg(11.0), MUTED(), Align2::RIGHT_CENTER);
    resp.on_hover_text(q.criteria());
}

fn track(ui: &mut Ui, w: f32, st: &mut Win, quotas: &[Quota], logging: bool) -> Option<String> {
    let said = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        small_label(ui, t!("Du"));
        date_edit(ui, "quota_from", &mut st.from, 150.0, t!("début"));
        small_label(ui, t!("au"));
        date_edit(ui, "quota_to", &mut st.to, 150.0, t!("aujourd'hui"));
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let today = crate::ntp::now().date_naive();
        let first = today.with_day(1).unwrap_or(today);
        let last = first - Duration::days(1);
        for (label, range) in [
            (t!("Aujourd'hui"), Some((today, today))),
            (t!("Hier"), Some((today - Duration::days(1), today - Duration::days(1)))),
            (t!("7 jours"), Some((today - Duration::days(6), today))),
            (t!("Ce mois"), Some((first, today))),
            (t!("Mois dernier"), Some((last.with_day(1).unwrap_or(last), last))),
            (t!("Cette année"), Some((today.with_ordinal(1).unwrap_or(today), today))),
            (t!("Tout"), None),
        ] {
            if btn(ui, Look::Ghost, label, vec2(0.0, 28.0), true).clicked() {
                (st.from, st.to) = range.map(|(a, b)| (key(a), key(b))).unwrap_or_default();
            }
        }
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        segmented(ui, &[(false, t!("Toute la journée")), (true, t!("Entre deux heures"))], &mut st.hours, 320.0, 2);
        if st.hours {
            ui.push_id("quota_h1", |ui| time_edit(ui, &mut st.slot.0, false));
            small_label(ui, t!("plage|à"));
            ui.push_id("quota_h2", |ui| time_edit(ui, &mut st.slot.1, false));
        }
    });
    if st.hours && st.slot.0 > st.slot.1 {
        note(ui, t!("La tranche passe minuit : pour chaque jour comptent ses premières et ses dernières heures."));
    }
    let warn = |ui: &mut Ui, s: &str| drop(ui.add(egui::Label::new(RichText::new(s).font(reg(11.5)).color(CAUTION())).wrap()));
    if [&st.from, &st.to].iter().any(|d| !d.trim().is_empty() && valid(d).is_none()) {
        warn(ui, t!("Date incomplète ou incorrecte : elle est ignorée (format AAAA-MM-JJ)."));
    }
    if valid(&st.from).zip(valid(&st.to)).is_some_and(|(a, b)| a > b) {
        warn(ui, t!("La date de début est après la date de fin : la période est vide."));
    }
    if !logging {
        warn(ui, t!("Le relevé d'antenne est coupé : les chansons diffusées ne sont plus comptées. Il se remet dans Configuration > Log."));
    }
    if st.data.failed > 0 {
        warn(ui, &tf!("{} relevé(s) illisible(s) : ces jours sont incomplets.", st.data.failed));
    }
    let r = &st.report;
    if r.days.is_empty() {
        ui.add_space(10.0);
        note(ui, if st.rx.is_some() { t!("Lecture des relevés...") } else if r.slot.is_some() { t!("Aucune chanson relevée à ces heures dans cette période.") } else { t!("Aucune chanson relevée dans cette période.") });
        return None;
    }
    let holes = st.holes();
    if holes > 0 {
        note(ui, &if r.slot.is_some() { tf!("{holes} jour(s) de la période sans chanson relevée à ces heures : ils ne comptent pas.") } else { tf!("{holes} jour(s) de la période sans aucun relevé : ils ne comptent pas.") });
    }
    if r.no_language > 0 && quotas.iter().any(|q| !q.languages.is_empty()) {
        warn(ui, &tf!("{} passage(s) d'une chanson sans langue dans sa fiche : ils ne comptent dans aucune langue.", r.no_language));
    }
    ui.add_space(2.0);
    if quotas.is_empty() {
        note(ui, t!("Aucun quota défini."));
        if action(ui, Look::Primary, G_PLUS, t!("Définir un quota"), true) {
            st.define = true;
        }
        return None;
    }
    for (q, n) in quotas.iter().zip(&r.all.hits) {
        result(ui, w, q, *n, r.all.songs, r.days.len());
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        heading(ui, &r.slot.map_or(t!("Par jour").to_string(), |_| format!("{} · {}", t!("Par jour"), slot_text(r.slot))));
        right(ui, |ui| {
            let ends = r.days.keys().next().zip(r.days.keys().next_back());
            let mut span = ends.map(|(a, b)| format!("{}_{}", key(*a), key(*b))).unwrap_or_default();
            if r.slot.is_some() {
                span += &format!("_{}", slot_text(r.slot).replace(':', "h"));
            }
            if action(ui, Look::Primary, G_CSV, t!("Exporter les jours (CSV)"), true) {
                export(&format!("quotas_{span}"), days_csv(r, quotas));
            }
            if action(ui, Look::Neutral, G_CSV, t!("Exporter les chansons (CSV)"), true) {
                export(&format!("quotas_chansons_{span}"), plays_csv(&st.data, r, quotas));
            }
        });
    });
    egui::ScrollArea::horizontal().id_salt("quota_days").auto_shrink([false, true]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut spec = vec![130.0, 80.0];
        spec.resize(2 + quotas.len(), -1.0);
        let widths = col_widths(&spec, (w - 14.0).max(210.0 + 110.0 * quotas.len() as f32));
        let names: Vec<String> = quotas.iter().map(|q| format!("^{}", q.label())).collect();
        let mut head = vec![t!("Jour"), t!("^Chansons")];
        head.extend(names.iter().map(|n| n.as_str()));
        header_row(ui, &head, &widths, None);
        for (d, t) in r.days.iter().rev() {
            let mut cells = vec![Cell::new(day_name(*d)).fg(TEXT()), Cell::num(t.songs.to_string()).center()];
            cells.extend(quotas.iter().zip(&t.hits).map(|(q, n)| {
                if q.blank() {
                    return Cell::num("—").fg(MUTED()).center();
                }
                let v = q.value(*n, t.songs, 1);
                Cell::num(format!("{} {}", if v.1 { "✔" } else { "✖" }, q.shown(v))).fg(state(v.1).0).center()
            }));
            let resp = grid_row(ui, &cells, &widths, false, ui.id().with(("quota_day", *d)));
            cut_tip(ui, &resp, &cells, &widths);
        }
    });
    hint(ui, t!("Seules les chansons comptent : ni publicités, ni jingles, ni flux externes, ni fichiers hors de la base insérés comme « Fichier ». Une chanson lancée puis coupée compte aussi."));
    said
}

/// Les réglages d'un quota.
fn edit(ui: &mut Ui, w: f32, q: &mut Quota, styles: &[String], languages: &[String], base: &[Song]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        form(ui, t!("Nom"), |ui| field(ui, &mut q.name, 220.0, t!("Ex : Chansons en français"), false));
        form(ui, t!("Objectif"), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                segmented(ui, &[(false, t!("Au moins")), (true, t!("Au plus"))], &mut q.most, 160.0, 2);
                let top = if q.per_day { 2000.0 } else { 100.0 };
                ui.add_sized(vec2(56.0, 30.0), egui::DragValue::new(&mut q.goal).range(0.0..=top).speed(0.5).max_decimals(1));
                segmented(ui, &[(false, "%"), (true, t!("par jour"))], &mut q.per_day, 140.0, 2);
            });
        });
    });
    let half = (w - 12.0) / 2.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        for (label, all, chosen) in [(t!("Langues"), languages, &mut q.languages), (t!("Styles"), styles, &mut q.styles)] {
            ui.vertical(|ui| {
                ui.set_width(half);
                crate::random_rule::picks(ui, half, label, all, chosen);
            });
        }
    });
    form(ui, t!("Interprètes, séparés par des virgules"), |ui| field(ui, &mut q.artists, w, t!("Ex : Angèle, Stromae, Puggy"), false));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        form(ui, t!("Commentaire contient"), |ui| field(ui, &mut q.comment, 220.0, t!("Ex : belge"), false));
        form(ui, t!("Époque"), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                small_label(ui, t!("De l'année"));
                year_edit(ui, &mut q.year_from, 64.0);
                small_label(ui, t!("plage|à"));
                year_edit(ui, &mut q.year_to, 64.0);
            });
        });
    });
    form(ui, t!("Si plusieurs critères sont remplis"), |ui| {
        segmented(ui, &[(false, t!("La chanson doit les remplir tous")), (true, t!("Un seul suffit"))], &mut q.any, 460.0, 2);
    });
    // Compte des chansons de la base, refait quand le quota change et toutes les 3 secondes.
    let id = egui::Id::new("quota_count");
    let now = ui.input(|i| i.time);
    let n = match ui.data(|d| d.get_temp::<(Quota, usize, f64)>(id)) {
        Some((old, n, at)) if old == *q && (0.0..3.0).contains(&(now - at)) => n,
        _ => {
            let fits = |s: &&Song| {
                q.accepts(&Facts { artist: s.artist.clone(), styles: [s.genre.clone(), s.style.clone(), s.genre3.clone()], language: s.language.clone(), year: s.year, comment: s.comment.clone(), ..Default::default() })
            };
            let n = base.iter().filter(fits).count();
            ui.data_mut(|d| d.insert_temp(id, (q.clone(), n, now)));
            n
        }
    };
    let (text, c) = if q.blank() { (t!("Choisissez au moins un critère.").into(), CAUTION()) } else { (tf!("{n} chanson(s) de la base y répondent."), if n == 0 { CAUTION() } else { SOFT() }) };
    ui.label(RichText::new(text).font(bold(12.0)).color(c));
}

impl App {
    /// Configuration > Quotas.
    pub fn quota_page(&mut self, ui: &mut Ui, w: f32) {
        let mut st = std::mem::take(&mut self.w.quota);
        let mut quotas = std::mem::take(&mut self.db.settings.quotas);
        heading(ui, t!("Quotas de diffusion"));
        hint(ui, t!("Part des chansons diffusées qui répondent à vos quotas, d'après le relevé d'antenne de chaque jour."));
        segmented(ui, &[(false, t!("Suivi")), (true, t!("Quotas à respecter"))], &mut st.define, 360.0, 2);
        ui.add_space(2.0);
        if st.define {
            self.quota_list(ui, w, &mut st.edit, &mut quotas);
        } else {
            st.refresh(&quotas, &self.db.songs);
            if let Some(s) = track(ui, w, &mut st, &quotas, self.db.settings.air_log) {
                self.status = s;
            }
        }
        self.db.settings.quotas = quotas;
        self.w.quota = st;
    }

    fn quota_list(&self, ui: &mut Ui, w: f32, open: &mut Option<usize>, quotas: &mut Vec<Quota>) {
        if quotas.is_empty() {
            note(ui, t!("Aucun quota défini."));
        }
        let (mut remove, mut toggle) = (None, None);
        let lists = open.is_some().then(|| (all_styles(&self.db), all_languages(&self.db)));
        for (i, q) in quotas.iter_mut().enumerate() {
            egui::Frame::none().fill(CARD()).rounding(8.0).inner_margin(12.0).show(ui, |ui| {
                ui.set_width(w - 24.0);
                ui.push_id(("quota", i), |ui| {
                    ui.horizontal(|ui| {
                        right(ui, |ui| {
                            if btn(ui, Look::Ghost, G_TRASH, vec2(30.0, 30.0), true).on_hover_text(t!("Supprimer ce quota")).clicked() {
                                remove = Some(i);
                            }
                            if btn(ui, Look::Neutral, if *open == Some(i) { t!("Fermer") } else { t!("Modifier") }, vec2(84.0, 30.0), true).clicked() {
                                toggle = Some(i);
                            }
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.add(egui::Label::new(RichText::new(format!("{}  ·  {}", q.label(), q.goal_text())).font(bold(13.0)).color(TEXT())).truncate());
                                let text = q.criteria();
                                ui.add(egui::Label::new(RichText::new(&text).font(reg(11.0)).color(MUTED())).truncate());
                            });
                        });
                    });
                    if let Some((styles, languages)) = lists.as_ref().filter(|_| *open == Some(i)) {
                        ui.separator();
                        edit(ui, w - 24.0, q, styles, languages, &self.db.songs);
                    }
                });
            });
        }
        if let Some(i) = remove {
            quotas.remove(i);
            *open = None;
        } else if let Some(i) = toggle {
            *open = (*open != Some(i)).then_some(i);
        }
        if action(ui, Look::Primary, G_PLUS, t!("Ajouter un quota"), true) {
            quotas.push(Quota::default());
            *open = Some(quotas.len() - 1);
        }
    }

    /// Quotas et diffusions factices pour les captures.
    pub(crate) fn sample_quotas(&mut self, define: bool) {
        self.db.settings.quotas = vec![
            Quota { name: "Chansons en français".into(), goal: 40.0, languages: vec!["Français".into()], ..Default::default() },
            Quota { name: "Artistes belges".into(), goal: 5.0, any: true, artists: "Angèle, Stromae".into(), comment: "belge".into(), ..Default::default() },
            Quota { name: "Rock".into(), most: true, goal: 10.0, styles: vec!["Rock".into()], ..Default::default() },
        ];
        let langs = ["Français", "English", "English", "Français", ""];
        let songs = (0..40).map(|i| Facts { artist: if i % 9 == 0 { "Angèle".into() } else { format!("Artiste {i}") }, title: format!("Titre {i}"), language: langs[i % 5].into(), styles: [if i % 7 == 0 { "Rock" } else { "Pop" }.into(), String::new(), String::new()], ..Default::default() }).collect();
        let today = crate::ntp::now().date_naive();
        let plays = (0..6i64).flat_map(|d| (0..200 + d as usize * 7).map(move |i| (today - Duration::days(d), format!("{:02}:{:02}:00", i / 12, i % 12 * 5), (i * i + d as usize * 3) % 40))).collect();
        self.w.quota = Win { define, edit: define.then_some(1), data: Data { songs, plays, failed: 0 }, sample: true, hours: true, ..Default::default() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(s: &str) -> NaiveDate {
        valid(s).unwrap()
    }

    #[test]
    fn criteres() {
        let f = |artist: &str, language: &str, style: &str, comment: &str, year| Facts { artist: artist.into(), language: language.into(), styles: ["Pop".into(), style.into(), String::new()], comment: comment.into(), year, ..Default::default() };
        let belge = Quota { any: true, languages: vec!["French (Belgian)".into()], artists: "Angèle, Hooverphonic;".into(), comment: "Belge".into(), ..Default::default() };
        assert!(belge.accepts(&f("X", "french (belgian)", "", "", 0)));
        assert!(belge.accepts(&f("Damso feat. ANGÈLE", "French", "", "", 0)));
        assert!(belge.accepts(&f("X", "English", "", "groupe belge", 0)));
        assert!(!belge.accepts(&f("Angèles", "English", "", "", 0)));
        let both = Quota { any: false, languages: vec!["French".into()], styles: vec!["rock".into()], year_from: 1980, ..Default::default() };
        assert!(both.accepts(&f("X", "French", "Rock", "", 1985)));
        assert!(!both.accepts(&f("X", "French", "", "", 1985)) && !both.accepts(&f("X", "French", "Rock", "", 1975)) && !both.accepts(&f("X", "French", "Rock", "", 0)));
        // Sans critère, rien ne compte ; une année inconnue n'est pas « avant 1990 ».
        assert!(Quota::default().blank() && !Quota::default().accepts(&f("X", "French", "", "", 0)));
        assert!(!Quota { year_to: 1990, ..Default::default() }.accepts(&f("X", "", "", "", 0)));
    }

    #[test]
    fn objectifs_et_arrondi() {
        let q = Quota { goal: 30.0, ..Default::default() };
        assert!(q.value(3, 10, 1).1);
        let near = q.value(2999, 10000, 1);
        assert_eq!((near.1, q.shown(near)), (false, format!("{} %", fmt_dec1(29.9))));
        let m = Quota { most: true, ..q.clone() };
        let over = m.value(3001, 10000, 1);
        assert_eq!((over.1, m.shown(over)), (false, format!("{} %", fmt_dec1(30.1))));
        let d = Quota { per_day: true, goal: 5.0, ..q };
        assert_eq!((d.value(10, 100, 2), d.value(9, 100, 2)), ((5.0, true), (4.5, false)));
    }

    /// Du fichier écrit par le relevé d'antenne jusqu'aux exports.
    #[test]
    fn des_releves_aux_exports() {
        let dir = std::env::temp_dir().join(format!("rtone_quotas_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let head = "\u{feff}Date;Heure;Tranche horaire;Interprète;Titre;Album;Durée;Catégorie;Style 1;Style 2;Style 3;Langue;Année;BPM;Appréciation;Rotation Hits;Diffusions;Commentaire;Fichier\r\n";
        let line = |h: &str, a: &str, lang: &str, n: u32, p: &str| format!("25/12/2026;{h};08h-09h;{a};\"T;1\";;03:00;Récurrent;Pop;;;{lang};1999;;1;Non;{n};;{p}\r\n");
        let w = |name: &str, text: String| std::fs::write(dir.join(name), text).unwrap();
        w("chansons-2026-12-25.csv", format!("{head}{}{}{}", line("08:00:00", "A", "French", 1, r"D:\a.mp3"), line("08:05:00", "B", "", 1, r"D:\b.mp3"), line("08:10:00", "A", "French", 2, r"D:\a.mp3")));
        w("chansons-2026-12-25 (suite).csv", format!("{head}{}", line("08:15:00", "C", "English", 1, r"D:\c.mp3")));
        w("chansons-2026-12-26.csv", format!("{head}{}", line("08:00:00", "C", "English", 2, r"D:\c.mp3")));
        w("chansons-2026-12-27.csv", format!("{head}{}", line("08:00:00", "C", "English", 3, r"D:\c.mp3")));
        w("chansons-notes.csv", "x".into());
        let d = load(&dir, Some(day("2026-12-25")), Some(day("2026-12-26")));
        assert_eq!((d.plays.len(), d.songs.len(), d.failed), (5, 3, 0), "le compteur de diffusions ne fait pas deux chansons");
        assert_eq!(load(&dir, None, None).plays.len(), 6);
        let quotas = [Quota { name: "FR".into(), languages: vec!["french".into()], goal: 50.0, ..Default::default() }];
        let r = report(&d, &quotas, &[], None);
        assert_eq!((r.all.clone(), r.no_language), (Tally { songs: 5, hits: vec![2] }, 1));
        assert_eq!(r.days[&day("2026-12-25")], Tally { songs: 4, hits: vec![2] });
        // La langue ajoutée depuis dans la fiche compte pour les passages déjà faits.
        let base = [Song { path: "d:/B.mp3".into(), language: "French".into(), ..Default::default() }];
        let r = report(&d, &quotas, &base, None);
        assert_eq!((r.all.hits[0], r.no_language), (3, 0));
        let csv = days_csv(&r, &quotas);
        let rows = parse_csv_rows(csv.as_bytes()).1;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], ["25/12/2026", t!("Toute la journée"), "4", "3", "75,00", t!("Respecté")]);
        assert_eq!(rows[1], ["26/12/2026", t!("Toute la journée"), "1", "0", "0,00", t!("Non respecté")]);
        assert_eq!(rows[2][2..], ["5", "3", "60,00", t!("Respecté")]);
        let rows = parse_csv_rows(plays_csv(&d, &r, &quotas).as_bytes()).1;
        assert_eq!(rows.len(), 5);
        assert_eq!((rows[0][3].as_str(), rows[0].last().unwrap().as_str(), rows[4].last().unwrap().as_str()), ("T;1", t!("Oui"), t!("Non")));
        // Entre deux heures : le calcul et les deux exports ne gardent que ces passages, fin non comprise.
        let r = report(&d, &quotas, &base, Some((8 * 3600 + 300, 8 * 3600 + 900)));
        assert_eq!((r.all.clone(), r.days.len()), (Tally { songs: 2, hits: vec![2] }, 1));
        let rows = parse_csv_rows(days_csv(&r, &quotas).as_bytes()).1;
        assert_eq!(rows[0][..3], ["25/12/2026", "08:05-08:15", "2"]);
        assert_eq!(parse_csv_rows(plays_csv(&d, &r, &quotas).as_bytes()).1.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tranche_horaire() {
        let h = |a: u32, b: u32| Some((a * 3600, b * 3600));
        assert!(in_slot(h(8, 20), "08:00:00") && in_slot(h(8, 20), "19:59:59"));
        assert!(!in_slot(h(8, 20), "07:59:59") && !in_slot(h(8, 20), "20:00:00"));
        // Jusqu'à minuit, puis au-delà.
        assert!(in_slot(h(20, 0), "23:59:59") && !in_slot(h(20, 0), "00:00:00"));
        assert!(in_slot(h(22, 2), "01:00:00") && in_slot(h(22, 2), "22:30:00") && !in_slot(h(22, 2), "02:00:00"));
        assert!(in_slot(h(8, 8), "03:00:00") && in_slot(None, "?") && !in_slot(h(8, 20), "?"));
    }
}
