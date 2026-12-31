//! Audience du streaming : nombre d'auditeurs relevé toutes les 20 s sur chaque encodeur en marche, rangé avec
//! les chansons diffusées dans un fichier par jour (`audience/AAAA-MM-JJ.txt`), et fenêtre de statistiques.
//!
//! Lignes d'un fichier, champs séparés par une tabulation, heures en secondes Unix :
//! - `E <heure> <encodeur>...` : les encodeurs suivis à partir de là ;
//! - `L <heure> <auditeurs>...` : un nombre par encodeur, vide si son serveur n'a pas répondu ;
//! - `S <heure> <durée> <numéro> <interprète> <titre>` : une chanson part à l'antenne.

use crate::guard::Whole;
use crate::app::App;
use crate::csv_io::csv_escape;
use crate::dialog::dialog;
use crate::editors::{action, right};
use crate::model::*;
use crate::streaming::{EncoderCfg, ServerKind};
use crate::theme::*;
use crate::widgets::{col_widths, grid_row, header_row, list_row, Cell, ROW_H};
use crate::windows::date_edit;
use chrono::{DateTime, Datelike, Duration as Days, Local, NaiveDate, Timelike};
use egui::{pos2, vec2, Align2, Color32, Pos2, Rect, RichText, Sense, Stroke, Ui};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(20);
/// Sans réponse du serveur, son dernier nombre vaut encore pendant ce temps.
const KEEP: Duration = Duration::from_secs(120);
/// Au-delà, deux relevés ne se suivent plus : la courbe s'interrompt.
const HOLE: i64 = 150;
/// L'auditeur entend le son avec ce retard : ses réactions à une chanson aussi.
const DELAY: i64 = 20;

/// Un encodeur au moins est suivi : les chansons s'inscrivent à côté des auditeurs.
static RECORDING: AtomicBool = AtomicBool::new(false);

fn dir() -> PathBuf {
    data_dir().join("audience")
}

fn local(when: i64) -> DateTime<Local> {
    DateTime::from_timestamp(when, 0).map(|d| d.with_timezone(&Local)).unwrap_or_else(Local::now)
}

fn append(dir: &Path, when: i64, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let f = dir.join(format!("{}.txt", local(when).format("%Y-%m-%d")));
    std::fs::OpenOptions::new().create(true).append(true).open(f)?.write_all(text.as_bytes())
}

/// Une chanson part à l'antenne.
pub fn song(db: &Database, item: &PlaylistItem, when: i64) {
    // Les tests ne doivent rien écrire dans les relevés de la station.
    if !cfg!(test) && RECORDING.load(Ordering::Relaxed) {
        if let Err(e) = append(&dir(), when, &song_line(db, item, when)) {
            crate::logger::log("ERROR", &format!("Audience : chanson non notée ({e})"));
        }
    }
}

fn song_line(db: &Database, item: &PlaylistItem, when: i64) -> String {
    let (artist, title) = match item.song_id.and_then(|id| db.song(id)) {
        Some(s) => (s.artist.as_str(), s.title.as_str()),
        None => ("", item.title.as_str()),
    };
    let clean = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("S\t{when}\t{:.0}\t{}\t{}\t{}\n", item.length(), item.song_id.unwrap_or(0), clean(artist), clean(title))
}

// ---------------------------------------------------------------- relevé

/// Où lire les auditeurs d'un encodeur en marche.
#[derive(Clone)]
struct Probe {
    index: usize,
    cfg: EncoderCfg,
    /// Serveur interne : le compteur est ici.
    own: Option<Arc<AtomicUsize>>,
    since: Instant,
}

impl Probe {
    fn same(&self, o: &Probe) -> bool {
        self.index == o.index
            && self.since == o.since
            && self.cfg.stats_url == o.cfg.stats_url
            && self.cfg.server() == o.cfg.server()
            && self.cfg.admin_user == o.cfg.admin_user
            && self.cfg.admin_password == o.cfg.admin_password
    }
}

#[derive(Clone, Default)]
struct State {
    count: Option<usize>,
    at: Option<Instant>,
    error: Option<String>,
}

#[derive(Default)]
struct Shared {
    probes: Vec<Probe>,
    states: HashMap<usize, State>,
}

#[derive(Default)]
pub struct Audience {
    shared: Option<Arc<Mutex<Shared>>>,
    looked: Option<Instant>,
    pub win: Win,
}

/// Lit un nombre d'auditeurs dans une page de statistiques, quel que soit le serveur.
fn read_count(body: &str, mount: &str) -> Option<usize> {
    let body = body.trim_start_matches('\u{feff}').trim();
    if body.starts_with('{') {
        let v: serde_json::Value = serde_json::from_str(body).ok()?;
        let n = |v: &serde_json::Value| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()).map(|n| n as usize);
        if let Some(src) = v.pointer("/icestats/source") {
            let all: Vec<&serde_json::Value> = src.as_array().map_or(vec![src], |a| a.iter().collect());
            let path = |s: &serde_json::Value| {
                let url = s["listenurl"].as_str().unwrap_or("");
                url.split_once("://").and_then(|(_, r)| r.find('/').map(|i| r[i..].to_string())).unwrap_or_default()
            };
            let mine = all.iter().find(|s| path(s) == mount || s["mount"].as_str() == Some(mount));
            return n(&mine?["listeners"]);
        }
        return ["currentlisteners", "listeners"].iter().find_map(|k| n(&v[*k]));
    }
    let tag = |s: &str, name: &str| {
        let low = s.to_ascii_lowercase();
        let from = low.find(&format!("<{name}>"))? + name.len() + 2;
        let to = from + low[from..].find('<')?;
        s[from..to].trim().parse::<usize>().ok()
    };
    if let Some(n) = tag(body, "currentlisteners") {
        return Some(n);
    }
    if body.contains("<icestats") {
        let from = [format!("mount=\"{mount}\""), format!("mount='{mount}'")].iter().find_map(|m| body.find(m.as_str()))?;
        let end = body[from..].find("</source>").map_or(body.len(), |i| from + i);
        return tag(&body[from..end], "listeners");
    }
    // Shoutcast, page 7.html : « auditeurs,état,record,maximum,uniques,débit,titre ».
    let low = body.to_ascii_lowercase();
    let from = low.find("<body>").map_or(0, |i| i + 6);
    let line = low[from..].split('<').next()?;
    let cells: Vec<&str> = line.split(',').collect();
    (cells.len() >= 6).then(|| cells[0].trim().parse().ok())?
}

fn get(url: &str, admin: Option<(&str, &str)>, any_cert: bool) -> Result<String, String> {
    use base64::Engine;
    let agent = crate::icy::agent(url.starts_with("https:"), any_cert, Duration::from_secs(8))?;
    let mut r = agent.get(url);
    if let Some((u, p)) = admin {
        r = r.set("Authorization", &format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"))));
    }
    let mut body = vec![];
    r.call().map_err(crate::icy::why)?.into_reader().take(1 << 20).read_to_end(&mut body).map_err(|e| e.kind().to_string())?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Demande le nombre d'auditeurs au serveur d'un encodeur. Les erreurs ne citent jamais de mot de passe.
fn count(c: &EncoderCfg) -> Result<usize, String> {
    let mount = format!("/{}", c.mount.trim().trim_start_matches('/'));
    let unknown = || t!("la page de statistiques ne donne pas les auditeurs de ce flux").to_string();
    let own = c.stats_url.trim();
    if !own.is_empty() {
        let url = if own.contains("://") { own.to_string() } else { format!("http://{own}") };
        // Une page sur un autre serveur que l'encodeur n'a pas droit à son certificat.
        let any = c.any_cert() && crate::source::clean_host(&url).eq_ignore_ascii_case(crate::source::clean_host(&c.host));
        return read_count(&get(&url, None, any)?, &mount).ok_or_else(unknown);
    }
    let base = |port: u16| format!("{}://{}:{port}", if c.https { "https" } else { "http" }, crate::source::clean_host(&c.host));
    // Un Shoutcast reçoit souvent le son sur la porte qui suit celle de ses pages.
    let (ports, pages) = match c.kind {
        ServerKind::Shoutcast => (vec![c.port, c.port.saturating_sub(1)], vec!["/7.html".to_string()]),
        ServerKind::Shoutcast2 => (vec![c.port, c.port.saturating_sub(1)], vec![format!("/stats?sid={}&json=1", c.stream_id), format!("/7.html?sid={}", c.stream_id)]),
        _ => (vec![c.port], vec!["/status-json.xsl".to_string()]),
    };
    let mut err = None;
    for port in ports {
        for page in &pages {
            match get(&format!("{}{page}", base(port)), None, c.any_cert()).and_then(|b| read_count(&b, &mount).ok_or_else(unknown)) {
                Ok(n) => return Ok(n),
                Err(e) => err = err.or(Some(e)),
            }
        }
    }
    // Page publique fermée : celle de l'administrateur, si son mot de passe est rempli.
    if c.kind == ServerKind::Icecast && !c.admin_password.is_empty() {
        let url = format!("{}/admin/stats?mount={}", base(c.port), crate::cuert::url_encode(&mount));
        return get(&url, Some((c.admin_username(), &c.admin_password)), c.any_cert()).and_then(|b| read_count(&b, &mount).ok_or_else(unknown));
    }
    Err(err.unwrap_or_else(unknown))
}

fn run(shared: Arc<Mutex<Shared>>, dir: PathBuf) {
    let mut head = String::new();
    let mut next = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let probes = shared.whole().probes.clone();
        RECORDING.store(!probes.is_empty(), Ordering::Relaxed);
        if probes.is_empty() {
            head.clear();
            continue;
        }
        if Instant::now() < next {
            continue;
        }
        next = Instant::now() + EVERY;
        // Tous en même temps : un serveur lent ne retarde pas les autres.
        let got: Vec<Result<usize, String>> = std::thread::scope(|s| {
            let jobs: Vec<_> = probes.iter().map(|p| s.spawn(|| p.own.as_ref().map_or_else(|| count(&p.cfg), |n| Ok(n.load(Ordering::Relaxed))))).collect();
            jobs.into_iter().map(|j| j.join().unwrap_or_else(|_| Err("?".into()))).collect()
        });
        let now = crate::ntp::now().timestamp();
        let (mut names, mut cells) = (vec![], vec![]);
        {
            let mut sh = shared.whole();
            let live: Vec<usize> = probes.iter().map(|p| p.index).collect();
            sh.states.retain(|i, _| live.contains(i));
            for (p, r) in probes.iter().zip(got) {
                let st = sh.states.entry(p.index).or_default();
                match r {
                    Ok(n) => *st = State { count: Some(n), at: Some(Instant::now()), error: None },
                    Err(e) => {
                        if st.error.is_none() {
                            crate::logger::log("WARN", &format!("Audience, encodeur {} : {e}", p.index + 1));
                        }
                        st.error = Some(e);
                    }
                }
                // Un serveur qui n'a jamais répondu n'est pas suivi : il ne doit pas trouer la courbe des autres.
                if let Some(at) = st.at {
                    names.push(p.cfg.server());
                    cells.push(st.count.filter(|_| at.elapsed() < KEEP).map(|n| n.to_string()).unwrap_or_default());
                }
            }
        }
        if cells.is_empty() {
            continue;
        }
        let day = local(now).format("%Y-%m-%d").to_string();
        let new = format!("{day}\t{}", names.join("\t"));
        let mut text = String::new();
        if new != head {
            text = format!("E\t{now}\t{}\n", names.join("\t"));
        }
        text += &format!("L\t{now}\t{}\n", cells.join("\t"));
        match append(&dir, now, &text) {
            Ok(()) => head = new,
            Err(e) => crate::logger::log("ERROR", &format!("Audience : relevé non enregistré ({e})")),
        }
    }
}

// ---------------------------------------------------------------- calculs

#[derive(Clone, Copy, Debug, PartialEq)]
struct Point {
    t: i64,
    n: u32,
}

#[derive(Clone, Debug, Default)]
struct Play {
    t: i64,
    /// Fin prévue, ou départ de la chanson suivante si elle vient avant.
    end: i64,
    id: u64,
    artist: String,
    title: String,
    /// Auditeurs : en moyenne, au début, à la fin.
    mean: Option<f64>,
    ends: Option<(f64, f64)>,
    /// Auditeurs gagnés, moins l'évolution normale à cette heure-là.
    effect: Option<f64>,
}

#[derive(Clone, Debug, Default)]
struct Day {
    points: Vec<Point>,
    plays: Vec<Play>,
    mean: f64,
    peak: Point0,
    /// Heures d'écoute cumulées : un auditeur pendant une heure compte pour 1.
    hours: f64,
}

/// Record du jour et son heure.
type Point0 = (u32, i64);

#[derive(Clone, Debug, Default)]
struct SongRow {
    artist: String,
    title: String,
    plays: usize,
    mean: f64,
    /// Effet moyen, en auditeurs et en pour cent de l'audience au début.
    effect: Option<(f64, f64)>,
}

#[derive(Default)]
struct Report {
    days: BTreeMap<NaiveDate, Day>,
    /// Audience moyenne par jour de la semaine (lundi en premier) et par heure.
    hours: Vec<[Option<f64>; 24]>,
    songs: Vec<SongRow>,
}

fn parse(text: &str) -> Day {
    let mut d = Day::default();
    for l in text.lines() {
        let c: Vec<&str> = l.split('\t').collect();
        let Some(t) = c.get(1).and_then(|t| t.parse::<i64>().ok()) else { continue };
        match c[0] {
            // Un encodeur sans réponse : le total serait faux, ce relevé ne compte pas.
            "L" => {
                if let Some(n) = c[2..].iter().map(|n| n.parse::<u32>().ok()).sum::<Option<u32>>().filter(|_| c.len() > 2) {
                    d.points.push(Point { t, n });
                }
            }
            "S" if c.len() >= 6 => d.plays.push(Play { t, end: t + c[2].parse::<i64>().unwrap_or(0), id: c[3].parse().unwrap_or(0), artist: c[4].into(), title: c[5].into(), ..Default::default() }),
            _ => {}
        }
    }
    // L'heure du PC a pu reculer.
    d.points.sort_by_key(|p| p.t);
    d.plays.sort_by_key(|p| p.t);
    d
}

/// Moyenne des relevés entre deux instants, bornes comprises.
fn mean_in(p: &[Point], from: i64, to: i64) -> Option<f64> {
    let a = p.partition_point(|x| x.t < from);
    let b = p.partition_point(|x| x.t <= to);
    (b > a).then(|| p[a..b].iter().map(|x| x.n as f64).sum::<f64>() / (b - a) as f64)
}

/// Auditeurs à un instant : le relevé le plus proche, à 45 s près.
fn at(p: &[Point], t: i64) -> Option<f64> {
    let i = p.partition_point(|x| x.t < t);
    let near = [i.checked_sub(1), Some(i)].into_iter().flatten().filter_map(|i| p.get(i)).min_by_key(|x| (x.t - t).abs())?;
    ((near.t - t).abs() <= 45).then_some(near.n as f64)
}

fn study(d: &mut Day) {
    let p = &d.points;
    let mut time = 0.0;
    for (i, x) in p.iter().enumerate() {
        let gap = p.get(i + 1).map_or(EVERY.as_secs() as i64, |y| y.t - x.t);
        let dt = if gap > HOLE { EVERY.as_secs() as f64 } else { gap as f64 };
        time += dt;
        d.hours += x.n as f64 * dt / 3600.0;
        if d.peak.1 == 0 || x.n > d.peak.0 {
            d.peak = (x.n, x.t);
        }
    }
    d.mean = if time > 0.0 { d.hours * 3600.0 / time } else { 0.0 };
    for i in 0..d.plays.len() {
        if let Some(next) = d.plays.get(i + 1).map(|n| n.t) {
            d.plays[i].end = d.plays[i].end.min(next);
        }
        let s = &mut d.plays[i];
        let (from, to) = (s.t + DELAY, s.end + DELAY);
        // Trop court pour en tirer quelque chose : passée tout de suite, ou coupée.
        if to - from < 60 {
            continue;
        }
        s.mean = mean_in(p, from, to);
        s.ends = at(p, from).zip(at(p, to));
        // Évolution normale : du quart d'heure d'avant à celui d'après, ramenée à la durée de la chanson.
        let around = mean_in(p, from - 1050, from - 750).zip(mean_in(p, to + 750, to + 1050));
        let len = (to - from) as f64;
        s.effect = s.ends.zip(around).map(|((a, b), (before, after))| b - a - (after - before) * len / (len + 1800.0));
    }
}

fn report(mut days: BTreeMap<NaiveDate, Day>) -> Report {
    let mut grid = vec![[(0.0f64, 0u32); 24]; 7];
    struct Sum {
        row: SongRow,
        measured: usize,
        effects: usize,
        effect: f64,
        start: f64,
    }
    let mut songs: HashMap<String, Sum> = HashMap::new();
    for d in days.values_mut() {
        study(d);
        for p in &d.points {
            let t = local(p.t);
            let c = &mut grid[t.weekday().num_days_from_monday() as usize][t.hour() as usize];
            *c = (c.0 + p.n as f64, c.1 + 1);
        }
        for s in &d.plays {
            let Some(m) = s.mean else { continue };
            let key = if s.id > 0 { s.id.to_string() } else { format!("{}\t{}", s.artist, s.title).to_lowercase() };
            let e = songs.entry(key).or_insert_with(|| Sum { row: SongRow::default(), measured: 0, effects: 0, effect: 0.0, start: 0.0 });
            // Fiche corrigée depuis : le dernier nom vaut.
            (e.row.artist, e.row.title) = (s.artist.clone(), s.title.clone());
            e.row.mean += m;
            e.measured += 1;
            if let (Some(x), Some((a, _))) = (s.effect, s.ends) {
                (e.effect, e.start, e.effects) = (e.effect + x, e.start + a, e.effects + 1);
            }
        }
    }
    let songs = songs
        .into_values()
        .map(|s| SongRow {
            plays: s.measured,
            mean: s.row.mean / s.measured as f64,
            effect: (s.start > 0.0).then(|| (s.effect / s.effects as f64, s.effect / s.start * 100.0)),
            ..s.row
        })
        .collect();
    let hours = grid.iter().map(|r| r.map(|(s, n)| (n > 0).then(|| s / n as f64))).collect();
    Report { days, hours, songs }
}

fn load(dir: &Path, from: Option<NaiveDate>, to: Option<NaiveDate>) -> Report {
    let mut days = BTreeMap::new();
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().to_string();
        let Some(date) = name.strip_suffix(".txt").and_then(|n| NaiveDate::parse_from_str(n, "%Y-%m-%d").ok()) else { continue };
        if from.is_some_and(|x| date < x) || to.is_some_and(|x| date > x) {
            continue;
        }
        if let Ok(b) = std::fs::read(f.path()) {
            let d = parse(&String::from_utf8_lossy(&b));
            if !d.points.is_empty() {
                days.insert(date, d);
            }
        }
    }
    report(days)
}

// ---------------------------------------------------------------- fenêtre

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Days,
    Hours,
    Songs,
}

pub struct Win {
    open: bool,
    from: String,
    to: String,
    tab: Tab,
    day: Option<NaiveDate>,
    search: String,
    min: usize,
    sort: (usize, bool),
    data: Report,
    /// Période affichée et moment du calcul.
    key: Option<(String, String)>,
    read: Option<Instant>,
    rx: Option<Receiver<Report>>,
    /// Données inventées pour une capture.
    sample: bool,
}

impl Default for Win {
    fn default() -> Self {
        Win { open: false, from: String::new(), to: String::new(), tab: Tab::Days, day: None, search: String::new(), min: 3, sort: (5, false), data: Report::default(), key: None, read: None, rx: None, sample: false }
    }
}

fn valid(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()
}

impl Win {
    fn open(&mut self) {
        if self.from.is_empty() && self.to.is_empty() {
            self.from = (crate::ntp::now().date_naive() - Days::days(6)).format("%Y-%m-%d").to_string();
        }
        (self.open, self.read) = (true, None);
    }

    /// Relit les fichiers en arrière-plan : à l'ouverture, quand la période change et chaque minute.
    fn refresh(&mut self) {
        if self.sample {
            return;
        }
        if let Some(r) = crate::reply::take(&mut self.rx) {
            self.data = r;
        }
        let key = (self.from.clone(), self.to.clone());
        let old = self.key.as_ref() != Some(&key) || self.read.is_none_or(|t| t.elapsed() > Duration::from_secs(60));
        if self.rx.is_some() || !old {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (from, to) = (valid(&key.0), valid(&key.1));
        std::thread::spawn(move || {
            let _ = tx.send(load(&dir(), from, to));
        });
        (self.key, self.read, self.rx) = (Some(key), Some(Instant::now()), Some(rx));
    }
}

fn num(v: f64) -> String {
    if v < 10.0 { fmt_dec1(v) } else { format!("{v:.0}") }
}

/// Avec son signe ; ce qui s'arrondit à zéro n'en a pas.
fn signed(v: f64, unit: &str) -> String {
    let t = fmt_dec1(v.abs());
    if t == "0" {
        return format!("0{unit}");
    }
    format!("{}{t}{unit}", if v > 0.0 { "+" } else { "−" })
}

fn tint(v: f64) -> Color32 {
    if fmt_dec1(v.abs()) == "0" { MUTED() } else if v > 0.0 { OK() } else { BAD() }
}

fn hm(t: i64) -> String {
    local(t).format("%H:%M").to_string()
}

fn week_day(d: NaiveDate) -> &'static str {
    [t!("lun."), t!("mar."), t!("mer."), t!("jeu."), t!("ven."), t!("sam."), t!("dim.")][d.weekday().num_days_from_monday() as usize]
}

/// Haut de l'échelle et pas des lignes : 1, 2 ou 5 fois une puissance de dix.
fn scale(max: f64) -> (f64, f64) {
    let raw = (max / 4.0).max(1.0);
    let p = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * p).find(|s| *s >= raw).unwrap_or(raw);
    ((max / step).ceil().max(1.0) * step, step)
}

/// Lignes et nombres de l'échelle ; rend la zone du tracé et le haut de l'échelle.
fn axes(ui: &Ui, r: Rect, max: f64) -> (Rect, f64) {
    let (top, step) = scale(max);
    let plot = Rect::from_min_max(r.min + vec2(44.0, 8.0), r.max - vec2(8.0, 22.0));
    let p = ui.painter();
    let mut v = 0.0;
    while v <= top + 0.001 {
        let y = plot.bottom() - (v / top) as f32 * plot.height();
        p.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0_f32, LINE()));
        p.text(pos2(plot.left() - 8.0, y), Align2::RIGHT_CENTER, format!("{v:.0}"), mono(10.0), MUTED());
        v += step;
    }
    (plot, top)
}

/// Courbe d'une journée, avec la chanson survolée.
fn curve(ui: &mut Ui, d: &Day, h: f32) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let (Some(a), Some(b)) = (d.points.first(), d.points.last()) else { return };
    let (plot, top) = axes(ui, r, d.peak.0 as f64);
    let (t0, t1) = (a.t, b.t.max(a.t + 600));
    let x = |t: i64| plot.left() + (t - t0) as f32 / (t1 - t0) as f32 * plot.width();
    let y = |n: f64| plot.bottom() - (n / top) as f32 * plot.height();
    let p = ui.painter().clone();
    // Heures rondes, assez espacées pour se lire.
    let span = (t1 - t0) as f32 / 3600.0;
    let every = [1, 2, 3, 4, 6].into_iter().find(|e| plot.width() / (span / *e as f32) > 52.0).unwrap_or(6);
    let first = local(t0);
    let mut t = t0 - (first.minute() * 60 + first.second()) as i64 + 3600;
    while t <= t1 {
        if local(t).hour() % every == 0 {
            p.line_segment([pos2(x(t), plot.bottom()), pos2(x(t), plot.bottom() + 4.0)], Stroke::new(1.0_f32, FAINT()));
            p.text(pos2(x(t), plot.bottom() + 7.0), Align2::CENTER_TOP, hm(t), mono(10.0), MUTED());
        }
        t += 3600;
    }
    // Un point par pixel ; un trou dans les relevés reste un trou.
    let (mut line, mut col, mut last): (Vec<Pos2>, (i32, f64, u32), i64) = (vec![], (i32::MIN, 0.0, 0), t0);
    let put = |line: &mut Vec<Pos2>, c: (i32, f64, u32)| {
        if c.2 > 0 {
            line.push(pos2(c.0 as f32, y(c.1 / c.2 as f64)));
        }
    };
    let draw = |line: &mut Vec<Pos2>| {
        let l = std::mem::take(line);
        match l.len() {
            0 => {}
            1 => drop(p.circle_filled(l[0], 1.5, ACCENT_TEXT())),
            _ => drop(p.add(egui::Shape::line(l, Stroke::new(2.0_f32, ACCENT_TEXT())))),
        }
    };
    for q in &d.points {
        if q.t - last > HOLE {
            put(&mut line, col);
            draw(&mut line);
            col = (i32::MIN, 0.0, 0);
        }
        let px = x(q.t) as i32;
        if px != col.0 {
            put(&mut line, col);
            col = (px, 0.0, 0);
        }
        (col.1, col.2, last) = (col.1 + q.n as f64, col.2 + 1, q.t);
    }
    put(&mut line, col);
    draw(&mut line);

    let Some(m) = resp.hover_pos().filter(|m| plot.x_range().contains(m.x)) else { return };
    let t = t0 + ((m.x - plot.left()) / plot.width() * (t1 - t0) as f32) as i64;
    let song = d.plays.iter().rev().find(|s| s.t + DELAY <= t && t < s.end + DELAY);
    if let Some(s) = song {
        let zone = Rect::from_x_y_ranges(x(s.t + DELAY).max(plot.left())..=x(s.end + DELAY).min(plot.right()), plot.y_range());
        p.rect_filled(zone, 0.0, HOVER());
    }
    p.line_segment([pos2(m.x, plot.top()), pos2(m.x, plot.bottom())], Stroke::new(1.0_f32, MUTED()));
    let n = at(&d.points, t);
    if let Some(n) = n {
        p.circle(pos2(m.x, y(n)), 4.0, ACCENT_TEXT(), Stroke::new(2.0_f32, PANEL()));
    }
    resp.on_hover_ui_at_pointer(|ui| {
        let n = n.map_or(t!("aucun relevé").to_string(), |n| tf!("{n:.0} auditeur(s)"));
        ui.label(RichText::new(format!("{}  ·  {n}", hm(t))).font(bold(12.5)).color(TEXT()));
        if let Some(s) = song {
            ui.label(RichText::new(if s.artist.is_empty() { s.title.clone() } else { format!("{} - {}", s.artist, s.title) }).font(reg(12.0)).color(SOFT()));
        }
    });
}

/// Barres d'une seule couleur : (nom sous la barre, valeur, texte au survol). Rend la barre cliquée.
fn bars(ui: &mut Ui, h: f32, list: &[(String, Option<f64>, String)]) -> Option<usize> {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let max = list.iter().filter_map(|b| b.1).fold(0.0, f64::max);
    let (plot, top) = axes(ui, r, max);
    let w = plot.width() / list.len().max(1) as f32;
    let skip = (46.0 / w).ceil().max(1.0) as usize;
    let mut clicked = None;
    for (i, (name, v, tip)) in list.iter().enumerate() {
        let col = Rect::from_x_y_ranges((plot.left() + i as f32 * w)..=(plot.left() + (i + 1) as f32 * w), plot.top()..=r.bottom());
        let resp = ui.interact(col, ui.id().with(("aud_bar", i)), Sense::click());
        if let Some(v) = v {
            let y = plot.bottom() - (v / top) as f32 * plot.height();
            let half = ((w - 2.0) / 2.0).clamp(0.5, 14.0);
            let b = Rect::from_x_y_ranges((col.center().x - half)..=(col.center().x + half), y..=plot.bottom());
            let round = egui::Rounding { nw: 4.0f32.min(half), ne: 4.0f32.min(half), sw: 0.0, se: 0.0 };
            ui.painter().rect_filled(b, round, if resp.hovered() { ACCENT_TEXT() } else { ACCENT_HOVER() });
        }
        if i % skip == 0 {
            ui.painter().text(pos2(col.center().x, plot.bottom() + 7.0), Align2::CENTER_TOP, name, mono(10.0), MUTED());
        }
        if resp.on_hover_text(tip).clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

fn heat(ui: &mut Ui, hours: &[[Option<f64>; 24]]) {
    let max = hours.iter().flatten().flatten().fold(0.0f64, |a, b| a.max(*b)).max(0.001);
    let left = 48.0;
    let cw = ((ui.available_width() - left) / 24.0).min(44.0);
    let ch = 26.0;
    let (r, _) = ui.allocate_exact_size(vec2(left + 24.0 * cw, 20.0 + 7.0 * ch), Sense::hover());
    let p = ui.painter().clone();
    for h in 0..24 {
        p.text(pos2(r.left() + left + (h as f32 + 0.5) * cw, r.top() + 8.0), Align2::CENTER_CENTER, format!("{h:02}"), mono(10.0), MUTED());
    }
    let monday = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
    for (d, row) in hours.iter().enumerate() {
        let y = r.top() + 20.0 + d as f32 * ch;
        let name = week_day(monday + Days::days(d as i64));
        p.text(pos2(r.left(), y + ch / 2.0), Align2::LEFT_CENTER, name, reg(11.5), SOFT());
        for (h, v) in row.iter().enumerate() {
            let c = Rect::from_min_size(pos2(r.left() + left + h as f32 * cw, y), vec2(cw, ch)).shrink(1.0);
            let Some(v) = v else {
                p.rect_stroke(c, 3.0, Stroke::new(1.0_f32, CARD()));
                continue;
            };
            let part = (v / max) as f32;
            p.rect_filled(c, 3.0, CARD().lerp_to_gamma(ACCENT_TEXT(), part));
            if cw >= 30.0 {
                p.text(c.center(), Align2::CENTER_CENTER, format!("{v:.0}"), mono(10.0), if part > 0.45 { INK() } else { SOFT() });
            }
            ui.interact(c, ui.id().with(("aud_heat", d, h)), Sense::hover()).on_hover_text(tf!("{name} {h:02} h : {} auditeur(s) en moyenne", num(*v)));
        }
    }
}

fn tiles(ui: &mut Ui, list: &[(&str, String, String)]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let w = (ui.available_width() - 10.0 * (list.len() - 1) as f32) / list.len() as f32;
        for (label, value, sub) in list {
            let (r, _) = ui.allocate_exact_size(vec2(w, 58.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(r, 8.0, PANEL());
            p.text(r.min + vec2(12.0, 14.0), Align2::LEFT_CENTER, label, reg(11.0), MUTED());
            let v = p.text(r.min + vec2(12.0, 38.0), Align2::LEFT_CENTER, value, bold(20.0), TEXT());
            left(p, Rect::from_min_max(pos2(v.right() + 8.0, r.top() + 28.0), r.max - vec2(6.0, 8.0)), sub, reg(11.0), MUTED());
        }
    });
}

pub(crate) fn day_name(d: NaiveDate) -> String {
    format!("{} {}", week_day(d), d.format("%d/%m/%Y"))
}

fn days_csv(r: &Report) -> String {
    let mut out = format!("\u{feff}{}\r\n", t!("Date;Moyenne;Record;Heure du record;Heures d'écoute;Chansons"));
    for (d, x) in &r.days {
        out += &format!("{};{};{};{};{};{}\r\n", d.format("%d/%m/%Y"), dec(x.mean), x.peak.0, hm(x.peak.1), dec(x.hours), x.plays.len());
    }
    out
}

fn dec(v: f64) -> String {
    format!("{v:.1}").replace('.', ",")
}

fn plays_csv(d: &Day) -> String {
    let mut out = format!("\u{feff}{}\r\n", t!("Heure;Interprète;Titre;Moyenne;Début;Fin;Évolution"));
    for s in &d.plays {
        let o = |v: Option<f64>| v.map(dec).unwrap_or_default();
        let e = s.ends;
        out += &format!("{};{};{};{};{};{};{}\r\n", local(s.t).format("%H:%M:%S"), csv_escape(&s.artist), csv_escape(&s.title), o(s.mean), o(e.map(|e| e.0)), o(e.map(|e| e.1)), o(e.map(|e| e.1 - e.0)));
    }
    out
}

fn hours_csv(r: &Report) -> String {
    let mut out = String::from("\u{feff}");
    out += t!("Jour");
    (0..24).for_each(|h| out += &format!(";{h:02} h"));
    let monday = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
    for (d, row) in r.hours.iter().enumerate() {
        out += &format!("\r\n{}", week_day(monday + Days::days(d as i64)));
        row.iter().for_each(|v| out += &format!(";{}", v.map(dec).unwrap_or_default()));
    }
    out + "\r\n"
}

fn songs_csv(rows: &[&SongRow]) -> String {
    let mut out = format!("\u{feff}{}\r\n", t!("Interprète;Titre;Passages;Moyenne;Effet (auditeurs);Effet (%)"));
    for s in rows {
        let e = |f: fn((f64, f64)) -> f64| s.effect.map(|x| dec(f(x))).unwrap_or_default();
        out += &format!("{};{};{};{};{};{}\r\n", csv_escape(&s.artist), csv_escape(&s.title), s.plays, dec(s.mean), e(|x| x.0), e(|x| x.1));
    }
    out
}

/// Enregistre un export là où l'utilisateur le demande.
fn export(name: &str, text: String) {
    crate::pick::new("export").add_filter("CSV", &["csv"]).set_file_name(format!("{name}.csv")).write(move |p| match std::fs::write(p, text) {
        Ok(()) => tf!("Audience exportée : {}", p.display()),
        Err(e) => tf!("Audience non exportée : {e}"),
    });
}

fn days_tab(ui: &mut Ui, st: &mut Win) {
    let area = ui.available_rect_before_wrap();
    let list_w = 226.0;
    if st.day.is_some_and(|d| !st.data.days.contains_key(&d)) {
        st.day = None;
    }
    let mut pick = None;
    ui.allocate_new_ui(egui::UiBuilder::new().id_salt("aud_days").max_rect(area.with_max_x(area.left() + list_w)), |ui| {
        egui::ScrollArea::vertical().id_salt("aud_days_s").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if list_row(ui, ui.id().with("aud_all"), st.day.is_none(), None, ("", t!("Toute la période")), &tf!("{} jour(s)", st.data.days.len()), "").clicked() {
                pick = Some(None);
            }
            for (d, x) in st.data.days.iter().rev() {
                let sub = tf!("moyenne {}  ·  record {}", num(x.mean), x.peak.0);
                if list_row(ui, ui.id().with(("aud_day", *d)), st.day == Some(*d), None, ("", &day_name(*d)), &sub, "").clicked() {
                    pick = Some(Some(*d));
                }
            }
        });
    });
    let panel = area.with_min_x(area.left() + list_w + 12.0);
    ui.painter().rect_filled(panel, 10.0, PANEL());
    ui.allocate_new_ui(egui::UiBuilder::new().id_salt("aud_main").max_rect(panel.shrink(12.0)), |ui| {
        let h = (ui.available_height() * 0.45).clamp(150.0, 300.0);
        let Some((date, d)) = st.day.and_then(|d| Some((d, st.data.days.get(&d)?))) else {
            heading(ui, t!("Auditeurs en moyenne, par jour"));
            let list: Vec<_> = st.data.days.iter().map(|(d, x)| (d.format("%d/%m").to_string(), Some(x.mean), tf!("{} : {} auditeur(s) en moyenne, record {} à {}", day_name(*d), num(x.mean), x.peak.0, hm(x.peak.1)))).collect();
            if let Some(i) = bars(ui, h, &list) {
                pick = Some(st.data.days.keys().nth(i).copied());
            }
            let widths = col_widths(&[-1.4, -1.0, -1.0, -1.0, -1.0, -1.0], ui.available_width() - 14.0);
            header_row(ui, &[t!("Date"), t!("^Moyenne"), t!("^Record"), t!("^À"), t!("^Heures d'écoute"), t!("^Chansons")], &widths, None);
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().id_salt("aud_table").auto_shrink([false, false]).show_rows(ui, ROW_H, st.data.days.len(), |ui, range| {
                for (d, x) in st.data.days.iter().rev().skip(range.start).take(range.len()) {
                    let cells = [
                        Cell::new(day_name(*d)).bold(),
                        Cell::num(num(x.mean)).fg(TEXT()).center(),
                        Cell::num(x.peak.0.to_string()).center(),
                        Cell::num(hm(x.peak.1)).fg(MUTED()).center(),
                        Cell::num(format!("{:.0}", x.hours)).center(),
                        Cell::num(x.plays.len().to_string()).fg(MUTED()).center(),
                    ];
                    if grid_row(ui, &cells, &widths, false, ui.id().with(("aud_dr", *d))).clicked() {
                        pick = Some(Some(*d));
                    }
                }
            });
            return;
        };
        ui.horizontal(|ui| {
            heading(ui, &tf!("Auditeurs, {}", day_name(date)));
            small_label(ui, &tf!("moyenne {}  ·  record {} à {}  ·  {:.0} heures d'écoute", num(d.mean), d.peak.0, hm(d.peak.1), d.hours));
        });
        curve(ui, d, h);
        let widths = col_widths(&[64.0, -1.0, -1.3, 80.0, 66.0, 66.0, 84.0], ui.available_width() - 14.0);
        header_row(ui, &[t!("Heure"), t!("Interprète"), t!("Titre"), t!("^Moyenne"), t!("^Début"), t!("^Fin"), t!("^Évolution")], &widths, None);
        if d.plays.is_empty() {
            note(ui, t!("Aucune chanson notée ce jour-là."));
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().id_salt(("aud_songs", date)).auto_shrink([false, false]).show_rows(ui, ROW_H, d.plays.len(), |ui, range| {
            for i in range {
                let s = &d.plays[i];
                let n = |v: Option<f64>| v.map_or("—".into(), num);
                let gain = s.ends.map(|e| e.1 - e.0);
                let cells = [
                    Cell::num(hm(s.t)).fg(TEXT()),
                    Cell::new(s.artist.clone()).bold(),
                    Cell::new(s.title.clone()),
                    Cell::num(n(s.mean)).fg(TEXT()).center(),
                    Cell::num(n(s.ends.map(|e| e.0))).fg(MUTED()).center(),
                    Cell::num(n(s.ends.map(|e| e.1))).fg(MUTED()).center(),
                    Cell::num(gain.map_or("—".into(), |g| signed(g, ""))).fg(gain.map_or(MUTED(), tint)).center(),
                ];
                grid_row(ui, &cells, &widths, false, ui.id().with(("aud_sr", i)));
            }
        });
    });
    if let Some(d) = pick {
        st.day = d;
    }
}

fn hours_tab(ui: &mut Ui, r: &Report) {
    card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        heading(ui, t!("Auditeurs en moyenne, par heure de la journée"));
        let list: Vec<_> = (0..24)
            .map(|h| {
                let v: Vec<f64> = r.hours.iter().filter_map(|d| d.get(h).copied().flatten()).collect();
                let m = (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64);
                (format!("{h:02} h"), m, m.map_or(t!("aucun relevé").to_string(), |m| tf!("{h:02} h : {} auditeur(s) en moyenne", num(m))))
            })
            .collect();
        bars(ui, 190.0, &list);
        ui.add_space(8.0);
        heading(ui, t!("Par jour de la semaine et par heure"));
        heat(ui, &r.hours);
        hint(ui, t!("Plus la case est claire, plus il y a d'auditeurs. Une case vide n'a aucun relevé dans la période."));
    });
}

/// Chansons choisies, dans l'ordre voulu.
fn sorted<'a>(songs: &'a [SongRow], search: &str, min: usize, (col, asc): (usize, bool)) -> Vec<&'a SongRow> {
    let q = crate::width::fold(search.trim());
    let mut v: Vec<&SongRow> = songs.iter().filter(|s| s.plays >= min && (q.is_empty() || crate::width::fold(&format!("{} {}", s.artist, s.title)).contains(&q))).collect();
    let name = |s: &SongRow| (s.artist.to_lowercase(), s.title.to_lowercase());
    v.sort_by_cached_key(|s| name(s));
    match col {
        1 => v.sort_by_cached_key(|s| s.title.to_lowercase()),
        2 => v.sort_by_key(|s| s.plays),
        3 => v.sort_by(|a, b| a.mean.total_cmp(&b.mean)),
        4 => v.sort_by(|a, b| a.effect.map(|e| e.0).partial_cmp(&b.effect.map(|e| e.0)).unwrap_or(std::cmp::Ordering::Equal)),
        5 => v.sort_by(|a, b| a.effect.map(|e| e.1).partial_cmp(&b.effect.map(|e| e.1)).unwrap_or(std::cmp::Ordering::Equal)),
        _ => {}
    }
    if !asc {
        v.reverse();
    }
    if col >= 4 {
        // Sans effet mesuré : toujours en dernier.
        v.sort_by_key(|s| s.effect.is_none());
    }
    v
}

fn songs_tab(ui: &mut Ui, st: &mut Win) {
    ui.horizontal(|ui| {
        field(ui, &mut st.search, 240.0, t!("Chercher un interprète ou un titre"), false);
        ui.label(t!("Au moins"));
        ui.add(egui::DragValue::new(&mut st.min).range(1..=99));
        ui.label(t!("passage(s)"));
    });
    hint(ui, t!("Effet : auditeurs gagnés ou perdus pendant la chanson, une fois retirée l'évolution normale à cette heure-là. Il ne devient parlant qu'après plusieurs passages, surtout avec peu d'auditeurs."));
    let rows = sorted(&st.data.songs, &st.search, st.min, st.sort);
    let widths = col_widths(&[-1.0, -1.3, 90.0, 100.0, 130.0, 100.0], ui.available_width() - 14.0);
    let titles = [t!("Interprète"), t!("Titre"), t!("^Passages"), t!("^Moyenne"), t!("^Effet (auditeurs)"), t!("^Effet (%)")];
    let clicked = header_row(ui, &titles, &widths, Some(st.sort));
    if rows.is_empty() {
        ui.add_space(8.0);
        note(ui, t!("Aucune chanson ne correspond. Baissez le nombre de passages ou élargissez la période."));
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical().id_salt("aud_rank").auto_shrink([false, false]).show_rows(ui, ROW_H, rows.len(), |ui, range| {
        for i in range {
            let s = rows[i];
            let e = |v: Option<f64>, unit| Cell::num(v.map_or("—".into(), |v| signed(v, unit))).fg(v.map_or(MUTED(), tint)).center();
            let cells = [
                Cell::new(s.artist.clone()).bold(),
                Cell::new(s.title.clone()),
                Cell::num(s.plays.to_string()).center(),
                Cell::num(num(s.mean)).fg(TEXT()).center(),
                e(s.effect.map(|e| e.0), ""),
                e(s.effect.map(|e| e.1), " %"),
            ];
            grid_row(ui, &cells, &widths, false, ui.id().with(("aud_rk", i)));
        }
    });
    if let Some(c) = clicked {
        st.sort = if st.sort.0 == c { (c, !st.sort.1) } else { (c, c < 2) };
    }
}

impl App {
    /// Tient à jour la liste des encodeurs suivis. Les demandes partent d'un fil à part.
    pub fn audience_tick(&mut self) {
        let a = &mut self.audience;
        if self.screenshot.is_some() || a.looked.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        a.looked = Some(Instant::now());
        let on = self.db.settings.audience;
        let probes: Vec<Probe> = self
            .encoders
            .iter()
            .zip(&self.db.webcast.encoders)
            .enumerate()
            .filter(|_| on)
            .filter_map(|(index, (e, c))| {
                let e = e.as_ref()?;
                Some(Probe { index, cfg: c.clone(), own: (c.kind == ServerKind::Internal).then(|| e.listeners.clone()), since: e.started })
            })
            .collect();
        if probes.is_empty() && a.shared.is_none() {
            return;
        }
        let shared = a.shared.get_or_insert_with(|| {
            let s = Arc::new(Mutex::new(Shared::default()));
            let mine = s.clone();
            std::thread::spawn(move || run(mine, dir()));
            s
        });
        let mut sh = shared.whole();
        if sh.probes.len() != probes.len() || sh.probes.iter().zip(&probes).any(|(a, b)| !a.same(b)) {
            // Encodeur relancé ou adresse changée : son ancien nombre ne vaut plus.
            let kept: Vec<usize> = probes.iter().filter(|p| sh.probes.iter().any(|o| o.same(p))).map(|p| p.index).collect();
            sh.states.retain(|i, _| kept.contains(i));
            sh.probes = probes;
        }
        // Le nombre relevé s'affiche partout où l'encodeur montre ses auditeurs.
        for p in sh.probes.iter().filter(|p| p.own.is_none()) {
            if let Some(Some(e)) = self.encoders.get(p.index) {
                e.listeners.store(sh.states.get(&p.index).and_then(|s| s.count).unwrap_or(0), Ordering::Relaxed);
            }
        }
    }

    /// Configuration > Audience.
    pub fn audience_page(&mut self, ui: &mut Ui, w: f32) {
        heading(ui, t!("Audience du streaming"));
        hint(ui, t!("RT One demande le nombre d'auditeurs à chaque serveur, toutes les 20 secondes, tant que l'encodeur tourne. Il le compare aux chansons diffusées."));
        check(ui, &mut self.db.settings.audience, t!("Relever l'audience"));
        if action(ui, Look::Primary, G_USERS, t!("Ouvrir les statistiques"), true) {
            self.audience.win.open();
        }
        ui.separator();
        heading(ui, t!("Encodeurs"));
        if self.db.webcast.encoders.is_empty() {
            note(ui, t!("Aucun encodeur. Ajoutez-en un dans la page Encodeurs."));
        }
        let states = self.audience.shared.as_ref().map(|s| s.whole().states.clone()).unwrap_or_default();
        for i in 0..self.db.webcast.encoders.len() {
            let running = self.encoders.get(i).is_some_and(|e| e.is_some());
            let on = self.db.settings.audience;
            let e = &mut self.db.webcast.encoders[i];
            egui::Frame::none().fill(CARD()).rounding(8.0).inner_margin(12.0).show(ui, |ui| {
                ui.set_width(w - 24.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tf!("Encodeur {}", i + 1)).font(bold(13.0)).color(TEXT()));
                    small_label(ui, &format!("{}  ·  {}", e.kind.label(), e.server()));
                    right(ui, |ui| {
                        let (text, c) = match states.get(&i) {
                            _ if !on => (t!("Relevé arrêté").to_string(), MUTED()),
                            _ if !running => (t!("Encodeur arrêté").to_string(), MUTED()),
                            Some(State { error: Some(x), .. }) => (tf!("Pas de réponse : {x}"), BAD()),
                            Some(State { count: Some(n), .. }) => (tf!("{n} auditeur(s)"), OK()),
                            _ => (t!("Premier relevé en cours...").to_string(), SOFT()),
                        };
                        ui.add(egui::Label::new(RichText::new(text).font(bold(12.5)).color(c)).truncate());
                    });
                });
                if e.kind != ServerKind::Internal {
                    form(ui, t!("Adresse des statistiques (facultatif)"), |ui| field(ui, &mut e.stats_url, (w - 60.0).min(460.0), "http://serveur:8000/status-json.xsl", false));
                }
            });
        }
        hint(ui, t!("L'adresse n'est à remplir que si votre hébergeur affiche les auditeurs ailleurs que sur le serveur de l'encodeur. Avec Icecast, si la page publique est fermée, RT One utilise l'accès administrateur de l'encodeur."));
    }

    pub fn audience_window(&mut self, ctx: &egui::Context) {
        if !self.audience.win.open {
            return;
        }
        let mut st = std::mem::take(&mut self.audience.win);
        let mut open = true;
        let status = None;
        st.refresh();
        dialog(t!("Audience"), vec2(1080.0, 720.0)).id(egui::Id::new("audience_win")).resizable(vec2(860.0, 560.0)).standalone().open(&mut open).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                small_label(ui, t!("Du"));
                date_edit(ui, "aud_from", &mut st.from, 130.0, t!("début"));
                small_label(ui, t!("au"));
                date_edit(ui, "aud_to", &mut st.to, 130.0, t!("aujourd'hui"));
                let today = crate::ntp::now().date_naive();
                for (label, from) in [
                    (t!("Aujourd'hui"), Some(today)),
                    (t!("7 jours"), Some(today - Days::days(6))),
                    (t!("30 jours"), Some(today - Days::days(29))),
                    (t!("12 mois"), Some(today - Days::days(364))),
                    (t!("Tout"), None),
                ] {
                    if btn(ui, Look::Ghost, label, vec2(0.0, 28.0), true).clicked() {
                        st.from = from.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default();
                        st.to.clear();
                        st.day = from.filter(|d| *d == today);
                    }
                }
                right(ui, |ui| {
                    if action(ui, Look::Neutral, G_CSV, t!("Exporter (CSV)"), !st.data.days.is_empty()) {
                        let day = st.day.and_then(|d| Some((d, st.data.days.get(&d)?)));
                        match (st.tab, day) {
                            (Tab::Days, Some((d, x))) => export(&format!("audience_{}", d.format("%Y-%m-%d")), plays_csv(x)),
                            (Tab::Days, None) => export("audience_jours", days_csv(&st.data)),
                            (Tab::Hours, _) => export("audience_heures", hours_csv(&st.data)),
                            (Tab::Songs, _) => export("audience_chansons", songs_csv(&sorted(&st.data.songs, &st.search, st.min, st.sort))),
                        };
                    }
                });
            });
            if st.data.days.is_empty() {
                ui.add_space(20.0);
                note(ui, if st.rx.is_some() { t!("Lecture des relevés...") } else { t!("Aucun relevé dans cette période. Les auditeurs sont comptés dès qu'un encodeur tourne.") });
                return;
            }
            let days = &st.data.days;
            let hours: f64 = days.values().map(|d| d.hours).sum();
            // Pondérée par le temps réellement suivi chaque jour.
            let time: f64 = days.values().filter(|d| d.mean > 0.0).map(|d| d.hours / d.mean).sum();
            let quiet: f64 = days.values().filter(|d| d.mean <= 0.0).map(|d| d.points.len() as f64 * EVERY.as_secs_f64() / 3600.0).sum();
            let peak = days.values().map(|d| d.peak).max_by_key(|p| p.0).unwrap_or_default();
            let last = days.values().next_back().and_then(|d| d.points.last()).filter(|p| crate::ntp::now().timestamp() - p.t < HOLE);
            tiles(ui, &[
                (t!("En ce moment"), last.map_or("—".into(), |p| p.n.to_string()), last.map_or(String::new(), |_| t!("auditeur(s)").into())),
                (t!("Moyenne"), num(hours / (time + quiet).max(0.001)), t!("auditeur(s)").into()),
                (t!("Record"), peak.0.to_string(), local(peak.1).format("%d/%m/%Y %H:%M").to_string()),
                (t!("Heures d'écoute"), format!("{hours:.0}"), tf!("sur {} jour(s)", days.len())),
            ]);
            segmented(ui, &[(Tab::Days, t!("Par jour")), (Tab::Hours, t!("Par heure")), (Tab::Songs, t!("Par chanson"))], &mut st.tab, 420.0, 3);
            ui.add_space(4.0);
            match st.tab {
                Tab::Days => days_tab(ui, &mut st),
                Tab::Hours => hours_tab(ui, &st.data),
                Tab::Songs => songs_tab(ui, &mut st),
            }
        });
        st.open = open;
        self.audience.win = st;
        if let Some(s) = status {
            self.status = s;
        }
    }

    /// Relevés factices pour les captures.
    pub(crate) fn sample_audience(&mut self, name: &str) {
        let now = crate::ntp::now().timestamp();
        let songs: Vec<Song> = self.db.songs.iter().take(60).cloned().collect();
        let mut days = BTreeMap::new();
        for back in 0..14i64 {
            let date = (crate::ntp::now() - Days::days(back)).date_naive();
            let start = crate::engine::local_at(date, 6 * 3600);
            let mut d = Day::default();
            for i in 0..(18 * 180) {
                let t = start + i * 20;
                if t > now || (back == 1 && (900..1000).contains(&i)) {
                    continue;
                }
                let h = i as f64 / 180.0;
                let wave = 60.0 + 45.0 * (-(h - 2.5).powi(2) / 3.0).exp() + 35.0 * (-(h - 11.5).powi(2) / 4.0).exp() - h * 1.5;
                d.points.push(Point { t, n: (wave + 6.0 * (i as f64 / 9.0).sin() + back as f64).max(0.0) as u32 });
            }
            for (k, s) in songs.iter().cycle().skip(back as usize * 7).take(290).enumerate() {
                let t = start + k as i64 * 223;
                if t < now {
                    d.plays.push(Play { t, end: t + 215, id: s.id, artist: s.artist.clone(), title: s.title.clone(), ..Default::default() });
                }
            }
            if !d.points.is_empty() {
                days.insert(date, d);
            }
        }
        let w = &mut self.audience.win;
        w.day = (name == "audienceday").then(|| days.keys().rev().nth(1).copied()).flatten();
        w.tab = match name {
            "audiencehours" => Tab::Hours,
            "audiencesongs" => Tab::Songs,
            _ => Tab::Days,
        };
        (w.data, w.sample) = (report(days), true);
        w.open();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn auditeurs_de_chaque_serveur() {
        let ice = r#"{"icestats":{"admin":"a","source":[{"listenurl":"http://h:8000/autre","listeners":3},{"listenurl":"http://h:8000/live","listeners":12,"title":"x"}]}}"#;
        assert_eq!(read_count(ice, "/live"), Some(12));
        assert_eq!(read_count(ice, "/absent"), None);
        assert_eq!(read_count(r#"{"icestats":{"source":{"listenurl":"http://h:8000/live","listeners":0}}}"#, "/live"), Some(0));
        assert_eq!(read_count(r#"{"icestats":{}}"#, "/live"), None);
        assert_eq!(read_count(r#"{"currentlisteners":7,"peaklisteners":9}"#, "/"), Some(7));
        let xml = r#"<?xml version="1.0"?><icestats><listeners>99</listeners><source mount="/a"><listeners>4</listeners></source><source mount="/live"><listeners>5</listeners></source></icestats>"#;
        assert_eq!(read_count(xml, "/live"), Some(5));
        assert_eq!(read_count("<SHOUTCASTSERVER><CURRENTLISTENERS>8</CURRENTLISTENERS></SHOUTCASTSERVER>", "/"), Some(8));
        assert_eq!(read_count("<HTML><meta http-equiv=\"Pragma\"></head><body>21,1,40,100,18,128,A - B, C</body></html>", "/"), Some(21));
        assert_eq!(read_count("<html><body>Page introuvable</body></html>", "/"), None);
    }

    /// Serveur dont la page publique est fermée : seule celle de l'administrateur répond.
    #[test]
    fn page_de_l_administrateur() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut b = [0u8; 2048];
                let n = s.read(&mut b).unwrap_or(0);
                let ask = String::from_utf8_lossy(&b[..n]).to_string();
                // « admin:clé » ou « chef:clé »
                let ok = ask.starts_with("GET /admin/stats?mount=%2Flive ")
                    && (ask.contains("Basic YWRtaW46Y2zDqQ==") || ask.contains("Basic Y2hlZjpjbMOp"));
                let body = if ok { "<icestats><source mount=\"/live\"><listeners>6</listeners></source></icestats>" } else { "" };
                let _ = write!(s, "HTTP/1.0 {}\r\nContent-Length: {}\r\n\r\n{body}", if ok { "200 OK" } else { "403 Forbidden" }, body.len());
            }
        });
        let mut c = EncoderCfg { host: "127.0.0.1".into(), port, mount: "live".into(), admin_password: "clé".into(), ..Default::default() };
        assert_eq!(count(&c), Ok(6));
        c.admin_user = "chef".into();
        assert_eq!(count(&c), Ok(6));
        c.admin_password = "mauvais".into();
        assert!(!count(&c).unwrap_err().contains("mauvais"));
    }

    #[test]
    fn effet_d_une_chanson() {
        let t0 = crate::engine::local_at(NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(), 10 * 3600);
        // L'audience monte d'un auditeur par minute ; pendant la chanson B, dix partent d'un coup.
        let mut text = format!("E\t{t0}\th:8000/live\tinterne\n");
        for i in 0..360 {
            let t = t0 + i * 20;
            let lost = if t >= t0 + 3700 { 10 } else { 0 };
            text += &format!("L\t{t}\t{}\t5\n", 95 + i / 3 - lost);
        }
        // Un encodeur muet : relevé écarté, pas une chute.
        text += &format!("L\t{}\t\t5\nligne abîmée\n", t0 + 7200);
        for (k, name) in [(0, "A"), (1, "B"), (2, "A")] {
            text += &format!("S\t{}\t240\t{}\tArt\t{name}\n", t0 + 3300 + k * 240, if name == "A" { 1 } else { 2 });
        }
        let day = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let r = report(BTreeMap::from([(day, parse(&text))]));
        let d = &r.days[&day];
        assert_eq!((d.points.len(), d.peak.0, d.points[0].n), (360, 95 + 119 - 10 + 5, 100));
        let song = |n: &str| r.songs.iter().find(|s| s.title == n).unwrap();
        assert_eq!((song("A").plays, song("B").plays), (2, 1));
        // La hausse normale ne profite pas à A, et B porte presque toute la perte.
        let (a, b) = (song("A").effect.unwrap(), song("B").effect.unwrap());
        assert!(a.0.abs() < 2.0 && b.0 < -7.0 && b.1 < -4.0, "{a:?} {b:?}");
        assert_eq!(sorted(&r.songs, "", 1, (5, false))[0].title, "A");
        assert!(sorted(&r.songs, "", 3, (5, false)).is_empty());
        // Lundi 10 h et 11 h, rien ailleurs.
        assert!(r.hours[0][10].is_some() && r.hours[0][11].is_some() && r.hours[1][10].is_none());
        assert_eq!(songs_csv(&sorted(&r.songs, "", 1, (0, true))).lines().count(), 3);
    }

    /// Le vrai relevé : deux encodeurs, dont un dont le serveur ne répond pas.
    #[test]
    fn releve_dans_le_fichier() {
        let d = std::env::temp_dir().join(format!("rtone-audience-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let _ = s.read(&mut [0u8; 2048]);
                let body = r#"{"icestats":{"source":{"listenurl":"http://x/live","listeners":9}}}"#;
                let _ = write!(s, "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            }
        });
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let probe = |index, port| Probe { index, cfg: EncoderCfg { host: "127.0.0.1".into(), port, ..Default::default() }, own: None, since: Instant::now() };
        let own = Probe { own: Some(Arc::new(AtomicUsize::new(4))), ..probe(2, 1) };
        let shared = Arc::new(Mutex::new(Shared { probes: vec![probe(0, port), probe(1, closed), own], ..Default::default() }));
        let (mine, folder) = (shared.clone(), d.clone());
        std::thread::spawn(move || run(mine, folder));
        let r = (0..200).find_map(|_| {
            std::thread::sleep(Duration::from_millis(100));
            Some(load(&d, None, None)).filter(|r| !r.days.is_empty())
        });
        assert_eq!(r.expect("aucun relevé").days.values().next().unwrap().points[0].n, 13);
        let sh = shared.whole();
        assert!(sh.states[&1].error.is_some() && sh.states[&1].count.is_none() && sh.states[&0].error.is_none());
        drop(sh);
        shared.whole().probes.clear();
        std::thread::sleep(Duration::from_millis(700));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fichier_du_jour() {
        let d = std::env::temp_dir().join(format!("rtone-audience-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let now = crate::ntp::now().timestamp();
        let mut db = Database::default();
        db.songs = vec![Song { id: 4, artist: "A\tB".into(), title: "T\n1".into(), ..Default::default() }];
        let it = PlaylistItem { kind: ItemKind::Song, song_id: Some(4), marks: Marks { end: 200.0, ..Default::default() }, ..Default::default() };
        append(&d, now, &song_line(&db, &it, now)).unwrap();
        append(&d, now, &format!("L\t{now}\t3\n")).unwrap();
        let today = crate::ntp::now().date_naive();
        let r = load(&d, Some(today - Days::days(1)), None);
        let p = &r.days.values().next().unwrap().plays[0];
        assert_eq!((p.artist.as_str(), p.title.as_str(), p.id, p.end - p.t), ("A B", "T 1", 4, 200));
        assert!(load(&d, None, Some(today - Days::days(2))).days.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
