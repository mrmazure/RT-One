//! Points de mix calculés d'après le son : Début, Next et durée du fondu.
//!
//! Une chanson marquée `Points::Todo` est mesurée en arrière-plan, puis sa fiche et ses passages prévus
//! reçoivent les points trouvés. Règle calée sur 850 chansons dont les points avaient été réglés à la main
//! dans MB Studio : Next là où la chanson passe pour la dernière fois 14 dB sous son volume.

use crate::guard::Whole;
use crate::app::App;
use crate::csv_io::same_marks;
use crate::loudness::{measure, Measure, STEP};
use crate::model::{Database, EventAction, ItemKind, Marks, MixMode, PlaylistItem, Song};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// D'où viennent les points de mix d'une chanson.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Points {
    /// Fiche d'avant le calcul automatique.
    #[default]
    Unknown,
    /// À calculer.
    Todo,
    /// Calculés, importés ou réglés à la main : le logiciel n'y touche plus de lui-même.
    Done,
}

impl Points {
    /// Écriture dans les fichiers CSV de la base.
    pub fn code(self) -> &'static str {
        match self {
            Points::Unknown => "",
            Points::Todo => "todo",
            Points::Done => "done",
        }
    }
    pub fn from_code(s: &str) -> Points {
        match s.trim() {
            "todo" => Points::Todo,
            "done" => Points::Done,
            _ => Points::Unknown,
        }
    }
}

/// Aucun point n'a été posé : la chanson passe du début à la fin du fichier.
pub fn unset(m: &Marks, duration: f64) -> bool {
    m.start < 0.001 && m.intro <= 0.0 && m.outro <= 0.0 && (m.end <= 0.0 || m.end >= duration - 0.05)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub next: f64,
    /// Son qui reste après Next, en secondes.
    pub tail: f64,
    /// Ce reste passe tel quel, sans fondu : une publicité ou une parole n'est jamais écourtée.
    pub rest: bool,
}

/// Ce que contient un fichier : la fin d'une chanson ne se cherche pas comme celle d'une publicité.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    Song,
    Jingle,
    Spot,
    Voice,
    File,
}

impl Class {
    /// `None` : pas de points à calculer. Un fond sonore tourne en boucle sur tout son fichier.
    pub fn of(k: ItemKind) -> Option<Class> {
        Some(match k {
            ItemKind::Song => Class::Song,
            ItemKind::Jingle => Class::Jingle,
            ItemKind::Spot => Class::Spot,
            ItemKind::File | ItemKind::Overlay => Class::File,
            k if k.is_voice() => Class::Voice,
            _ => return None,
        })
    }
}

impl Cue {
    /// Le fondu dure ce que dure la fin du son, sans dépasser le fondu par défaut : une fin nette reste nette.
    pub fn fade(&self, longest: f64) -> f64 {
        if self.rest {
            return 0.0;
        }
        (self.tail.max(0.1).min(longest.max(0.0)) * 100.0).round() / 100.0
    }
}

/// Volume moyen sur 0,4 s autour de chaque tranche.
fn smooth(level: &[f32]) -> Vec<f32> {
    let p: Vec<f64> = level.iter().map(|v| 10f64.powf(*v as f64 / 10.0)).collect();
    (0..p.len()).map(|i| (10.0 * (p[i.saturating_sub(4)..(i + 4).min(p.len())].iter().sum::<f64>() / 8.0).max(1e-12).log10()) as f32).collect()
}

pub fn cue(m: &Measure, class: Class) -> Option<Cue> {
    let vol = m.lufs;
    let song = class == Class::Song;
    if vol <= -60.0 || m.duration < if song { 3.0 } else { 0.3 } {
        return None;
    }
    let raw = &m.level;
    // Début : premier son audible suivi d'autres, un clic isolé ne compte pas ; puis l'attaque qui le précède.
    let first = (0..raw.len()).find(|&i| raw[i] > vol - 30.0 && raw[i + 1..].iter().take(10).filter(|v| **v > vol - 30.0).count() >= 3)?;
    let mut at = first;
    // Une chanson peut commencer tout doucement : son entrée compte dès qu'elle dépasse le souffle, sans trou.
    while song && at > 0 && raw[at - 1] > (vol - 40.0).max(-58.0) {
        at -= 1;
    }
    let first = at;
    while at > 0 && first - at < 4 && raw[at - 1] > vol - 45.0 {
        at -= 1;
    }
    let start = at as f64 * STEP;

    let mut lv = smooth(raw);
    // Piste cachée : après 10 s de silence, la chanson est finie. Plus court, c'est une pause ou une fausse fin.
    let hush = (vol - 45.0).max(-65.0);
    let mut run = 0;
    for i in ((60.0 / STEP) as usize)..if song { lv.len() } else { 0 } {
        run = if lv[i] < hush { run + 1 } else { 0 };
        if run as f64 * STEP >= 10.0 {
            lv.truncate(i + 1 - run);
            break;
        }
    }
    // Volume de référence : celui de la chanson, corrigé par celui de ses 40 dernières secondes.
    let last = lv.iter().rposition(|v| *v > vol - 35.0)?;
    let mut end: Vec<f32> = lv[last.saturating_sub((40.0 / STEP) as usize)..=last].to_vec();
    end.sort_by(f32::total_cmp);
    let level = (vol + end[end.len() * 3 / 4]) / 2.0;
    let after = |min: f32| lv.iter().rposition(|v| *v > min).map(|i| (i + 1) as f64 * STEP);
    // Dernier son qui compte encore dans une parole ou une publicité.
    let full = after(vol - 25.0)?;
    let (next, rest) = match class {
        Class::Song => (after(level - 14.0)? - 0.13, false),
        Class::Jingle => (after(vol - 10.0)? - 0.13, false),
        Class::Spot | Class::Voice => (full, true),
        // Contenu inconnu : fondu seulement si le son s'éteint peu à peu, comme une chanson.
        Class::File => match after(level - 14.0)? {
            n if full - n >= 2.0 => (n - 0.13, false),
            _ => (full, true),
        },
    };
    let next = next.min(m.duration);
    if next < start + if song { 1.0 } else { 0.2 } {
        return None;
    }
    let sound = raw[..lv.len()].iter().rposition(|v| *v > vol - 35.0).map_or(next, |i| ((i + 1) as f64 * STEP).min(m.duration));
    let r = |v: f64| (v * 100.0).round() / 100.0;
    Some(Cue { start: r(start), next: r(next), tail: (sound - next).max(0.0), rest })
}

/// Pour qui le calcul est fait.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Who {
    Song(u64),
    /// Fenêtre Propriétés : le résultat y va, la fiche attend « Sauver ».
    Sheet(u64),
    /// Tout ce qui joue ce fichier (chemin en minuscules) et n'a pas de points.
    File(String),
}

struct Job {
    who: Who,
    path: String,
    class: Class,
}

struct Found {
    who: Who,
    class: Class,
    got: Option<(Cue, Measure)>,
    /// Durée annoncée par le fichier, celle que reçoit un objet à son ajout.
    told: f64,
}

/// Points d'un fichier qui n'est pas une chanson de la base.
#[derive(Clone, Copy, Debug)]
struct Known {
    cue: Cue,
    duration: f64,
    told: f64,
}

/// Fichier et façon de le lire. Une valeur vide dans `AutoMix::known` : introuvable ou illisible.
type Key = (String, Class);

type Jobs = Arc<(Mutex<VecDeque<Job>>, Condvar)>;

pub struct AutoMix {
    jobs: Jobs,
    rx: Receiver<Found>,
    /// Demandées et pas encore revenues.
    asked: HashSet<u64>,
    /// Fichier introuvable ou illisible : pas redemandé avant le prochain lancement.
    failed: HashSet<u64>,
    waiting: HashSet<Key>,
    known: HashMap<Key, Option<Known>>,
    looked: Option<Instant>,
    saved: Instant,
    unsaved: bool,
    done: usize,
    missed: usize,
    pub sheet_busy: bool,
}

impl AutoMix {
    pub fn new() -> Self {
        let jobs = Jobs::default();
        let (tx, rx) = channel();
        // Deux à la fois : assez pour un gros import, sans gêner l'antenne.
        for _ in 0..2 {
            let (jobs, tx) = (jobs.clone(), tx.clone());
            std::thread::spawn(move || loop {
                crate::priority::low();
                let job = {
                    let mut q = jobs.0.whole();
                    loop {
                        match q.pop_front() {
                            Some(j) => break j,
                            None => q = jobs.1.wait(q).unwrap(),
                        }
                    }
                };
                let got = std::panic::catch_unwind(|| analyze(&job.path, job.class)).ok().flatten();
                let told = if got.is_some() { crate::audio::quick_duration(&job.path).unwrap_or(0.0) } else { 0.0 };
                if tx.send(Found { who: job.who, class: job.class, got, told }).is_err() {
                    return;
                }
            });
        }
        AutoMix { jobs, rx, asked: HashSet::new(), failed: HashSet::new(), waiting: HashSet::new(), known: HashMap::new(), looked: None, saved: Instant::now(), unsaved: false, done: 0, missed: 0, sheet_busy: false }
    }

    fn push(&self, job: Job, first: bool) {
        let mut q = self.jobs.0.whole();
        if first { q.push_front(job) } else { q.push_back(job) }
        self.jobs.1.notify_one();
    }

    fn learn(&mut self, key: Key, got: Option<(Cue, Measure)>, told: f64) {
        let k = got.map(|(cue, m)| Known { cue, duration: m.duration, told });
        if k.is_some() { self.done += 1 } else { self.missed += 1 }
        self.waiting.remove(&key);
        self.known.insert(key, k);
        self.looked = None;
    }

    /// Demande explicite : les fichiers introuvables sont essayés de nouveau.
    pub fn retry(&mut self) {
        self.failed.clear();
        self.known.retain(|_, k| k.is_some());
        self.looked = None;
    }

    /// Calcul demandé depuis les Propriétés.
    pub fn ask_sheet(&mut self, s: &Song, class: Class) {
        self.sheet_busy = true;
        self.push(Job { who: Who::Sheet(s.id), path: s.path.clone(), class }, true);
    }

    /// Fait passer devant un calcul qui attend encore.
    fn hurry(&self, who: &Who) {
        let mut q = self.jobs.0.whole();
        if let Some(j) = q.iter().position(|j| j.who == *who).and_then(|i| q.remove(i)) {
            q.push_front(j);
        }
    }

    /// Points d'un fichier. S'ils ne sont pas connus, le calcul est lancé, en tête si l'antenne approche.
    fn file(&mut self, path: &str, class: Class, soon: bool) -> Option<Known> {
        let low = path.trim().to_lowercase();
        let key = (low.clone(), class);
        if let Some(k) = self.known.get(&key) {
            return *k;
        }
        if self.waiting.insert(key) {
            self.push(Job { who: Who::File(low), path: path.trim().into(), class }, soon);
        } else if soon {
            self.hurry(&Who::File(low));
        }
        None
    }

    fn dead(&self, path: &str, class: Class) -> bool {
        matches!(self.known.get(&(path.trim().to_lowercase(), class)), Some(None))
    }

    /// Donne leurs points aux jingles, publicités, cartouches et objets de playlist qui n'en ont pas : ceux de
    /// leur fiche, sinon ceux de leur fichier. Rend vrai si quelque chose a changé.
    pub fn fill(&mut self, db: &mut Database, on_air: &mut [PlaylistItem]) -> bool {
        let longest = db.settings.default_fade;
        let mut changed = false;

        // Fiches des jingles et des publicités.
        let todo = |j: &crate::model::Jingle| j.points != Points::Done && !j.path.trim().is_empty() && unset(&j.marks, j.duration);
        let ready: Vec<(usize, Known)> = db.jingles.iter().enumerate().filter(|(_, j)| todo(j)).filter_map(|(i, j)| Some((i, self.file(&j.path, Class::Jingle, false)?))).collect();
        for (i, k) in ready {
            // Ce fichier est déjà réglé ailleurs : les mêmes points.
            let known = db.file_points(ItemKind::File, &db.jingles[i].path, k.duration).filter(|p| p.marks.end > 0.0);
            let j = &mut db.jingles[i];
            (j.marks, j.fade_out) = known.map_or_else(|| (place(&j.marks, &k.cue), k.cue.fade(longest)), |p| (p.marks, p.fade));
            (j.duration, j.points, changed) = (k.duration, Points::Done, true);
        }
        let ready: Vec<(usize, Known)> =
            db.spots.iter().enumerate().filter(|(_, s)| s.points != Points::Done && !s.path.trim().is_empty()).filter_map(|(i, s)| Some((i, self.file(&s.path, Class::Spot, false)?))).collect();
        for (i, k) in ready {
            let path = db.spots[i].path.clone();
            let again = db.recalc.iter().position(|p| *p == path).map(|n| db.recalc.remove(n)).is_some();
            let known = if again { None } else { db.file_points(ItemKind::File, &path, k.duration).filter(|p| p.marks.end > 0.0) };
            let s = &mut db.spots[i];
            if let Some(p) = known.filter(|_| s.duration >= k.duration.min(k.told.max(1.0)) - 0.5) {
                (s.marks, s.fade_out, s.duration, s.points, changed) = (p.marks, p.fade, k.duration, Points::Done, true);
                continue;
            }
            s.marks = place(&s.marks, &k.cue);
            s.fade_out = k.cue.fade(longest);
            // Durée raccourcie à la main avant l'arrivée des points : c'est elle qui coupe.
            if s.duration > s.marks.start + 0.5 && s.duration < k.duration.min(k.told.max(1.0)) - 0.5 {
                s.marks.end = s.duration;
            } else {
                s.duration = k.duration;
            }
            (s.points, changed) = (Points::Done, true);
            if again {
                let from = PlaylistItem { kind: ItemKind::Spot, path, marks: s.marks.clone(), fade_out: s.fade_out, ..Default::default() };
                for old in db.share_points(&from, crate::model::May::ALL) {
                    db.spread_points(&from.path, &old, &from.marks, from.fade_out);
                }
            }
        }
        // Cartouches : elles partent sur le son. Leur Fin ne sert que si on l'active ; une boucle garde ses bords.
        let mut banks = std::mem::take(&mut db.cart_banks);
        for c in banks.iter_mut().flat_map(|b| &mut b.carts).filter(|c| !c.looped && c.start < 0.001 && c.end <= 0.0 && !c.path.trim().is_empty()) {
            let Some(class) = Class::of(c.kind) else { continue };
            // Les points enregistrés pour ce fichier d'abord.
            if let Some(p) = db.file_points(ItemKind::File, &c.path, c.duration).filter(|p| p.marks.end > 0.0) {
                (c.start, c.end, c.fade_out, changed) = (p.marks.start, p.marks.end, p.fade, true);
                continue;
            }
            let Some(k) = self.file(&c.path, class, false) else { continue };
            (c.start, c.end, c.fade_out, c.duration, changed) = (k.cue.start, k.cue.next, k.cue.fade(longest), k.duration, true);
        }
        db.cart_banks = banks;
        // Fichiers des événements : prêts avant leur heure.
        for e in db.events.iter().filter(|e| e.enabled) {
            if let EventAction::PlayFile(p) = &e.action {
                if !p.trim().is_empty() {
                    self.file(p, Class::File, false);
                }
            }
        }

        // De même pour les fichiers déjà choisis par une action.
        for p in db.queue.iter().take(NEAR).flat_map(crate::random_file::picks) {
            self.file(p, Class::File, false);
        }

        // Objets sans points, et les fiches qui pourraient leur en donner.
        let bare = |i: &PlaylistItem| {
            let m = &i.marks;
            i.points != Points::Done && Class::of(i.kind).is_some() && !i.path.trim().is_empty() && m.start < 0.001 && m.intro <= 0.0 && m.outro <= 0.0 && m.refrain_out <= 0.0 && i.speech_end <= 0.0
        };
        let (mut ids, mut paths): (HashMap<u64, Option<Sheet>>, HashMap<String, Option<Sheet>>) = Default::default();
        for i in lists(db).filter(|i| bare(i)).chain(on_air.iter().filter(|i| bare(i))) {
            match i.song_id {
                Some(id) => drop(ids.insert(id, None)),
                None if !self.dead(&i.path, Class::of(i.kind).unwrap_or(Class::File)) => drop(paths.insert(i.path.trim().to_lowercase(), None)),
                None => {}
            }
        }
        if ids.is_empty() && paths.is_empty() {
            return changed;
        }
        let sheet = |marks: &Marks, fade: f64, duration: f64, points: Points, kind: ItemKind| Some(Sheet { marks: marks.clone(), fade, duration, kind, ready: !unset(marks, duration), done: points == Points::Done });
        for s in &db.songs {
            if let Some(e) = ids.get_mut(&s.id) {
                *e = sheet(&s.marks, s.fade_out, s.duration, s.points, ItemKind::Song);
            } else if !paths.is_empty() {
                if let Some(e) = paths.get_mut(&s.path.trim().to_lowercase()) {
                    *e = sheet(&s.marks, s.fade_out, s.duration, s.points, ItemKind::Song);
                }
            }
        }
        for j in &db.jingles {
            if let Some(e) = paths.get_mut(&j.path.trim().to_lowercase()) {
                *e = sheet(&j.marks, j.fade_out, j.duration, j.points, ItemKind::Jingle);
            }
        }
        for s in &db.spots {
            if let Some(e) = paths.get_mut(&s.path.trim().to_lowercase()) {
                *e = sheet(&s.marks, s.fade_out, s.duration, s.points, ItemKind::Spot);
            }
        }

        let mut set = |i: &mut PlaylistItem, soon: bool| {
            let Some(class) = Class::of(i.kind).filter(|_| bare(i)) else { return };
            let found = match i.song_id {
                Some(id) => ids.get(&id),
                None => paths.get(&i.path.trim().to_lowercase()),
            };
            // La fiche d'un jingle ne vaut pas pour une publicité ; un simple fichier prend celle qui existe.
            let found = found.and_then(Option::as_ref).filter(|s| s.kind == i.kind || (i.kind == ItemKind::File && s.kind == ItemKind::Song));
            // `whole` : la fin de l'objet est-elle encore celle du fichier ?
            let (marks, fade, voice) = match found {
                Some(s) if s.ready => {
                    if i.marks.end > 0.0 && i.marks.end < s.duration - 0.15 {
                        i.points = Points::Done;
                        return;
                    }
                    (s.marks.clone(), s.fade, 0.0)
                }
                // Sa fiche est en cours de calcul, ou laissée exprès sans points.
                Some(s) if s.done || i.song_id.is_some() => return,
                _ if i.song_id.is_some() => return,
                _ => {
                    let Some(k) = self.file(&i.path, class, soon) else { return };
                    let whole = i.marks.end <= 0.0 || i.marks.end >= k.duration - 0.15 || (i.marks.end - k.told).abs() < 0.06;
                    if !whole {
                        i.points = Points::Done;
                        return;
                    }
                    let mut m = place(&i.marks, &k.cue);
                    if i.mix == MixMode::NoMix {
                        m.end = k.cue.next + k.cue.tail;
                    }
                    (m, k.cue.fade(longest), if class == Class::Voice { k.cue.next } else { 0.0 })
                }
            };
            // Un fondu déjà choisi sur un simple fichier reste.
            if matches!(class, Class::Song | Class::Jingle) || i.fade_out <= 0.05 {
                i.fade_out = fade;
            }
            (i.marks, i.speech_end, i.points, changed) = (marks, voice, Points::Done, true);
        };
        on_air.iter_mut().for_each(|i| set(i, true));
        db.queue.iter_mut().enumerate().for_each(|(n, i)| set(i, n < NEAR));
        let dress = crate::news::pack_items(&mut db.ad_packaging, &mut db.ad_packagings, &mut db.bulletins);
        let more = db.playlists.iter_mut().flat_map(|p| p.items.iter_mut().chain(p.template_items.iter_mut()));
        more.chain(dress).for_each(|i| set(i, false));
        changed
    }
}

/// Objets de l'antenne dont les points sont préparés en priorité.
const NEAR: usize = 12;

/// Points d'une fiche, à donner aux objets qui n'en ont pas.
struct Sheet {
    marks: Marks,
    fade: f64,
    duration: f64,
    kind: ItemKind,
    ready: bool,
    done: bool,
}

fn lists(db: &Database) -> impl Iterator<Item = &PlaylistItem> {
    db.queue.iter().chain(db.playlists.iter().flat_map(|p| p.items.iter().chain(&p.template_items))).chain(db.all_packs().flat_map(|p| p.before.iter().chain(&p.between).chain(&p.after)))
}

fn analyze(path: &str, class: Class) -> Option<(Cue, Measure)> {
    let moved;
    let path = if std::path::Path::new(path).is_file() {
        path
    } else {
        moved = crate::audio::find_moved(path)?;
        &moved
    };
    let m = measure(crate::audio::decoder(path, false)?)?;
    let mut c = cue(&m, class)?;
    if class == Class::Voice {
        // Comme pour une voix enregistrée ici : une respiration ou un clic de souris ne compte pas.
        let a = crate::audio::analyze_file(path)?;
        c.next = crate::audio::speech_end(&a.peaks, a.duration).clamp(c.start + 0.1, m.duration.max(c.start + 0.1));
    }
    Some((c, m))
}

/// Pose les points trouvés dans des repères existants : l'intro, le refrain et l'outro restent s'ils y tiennent.
pub fn place(m: &Marks, c: &Cue) -> Marks {
    let mut n = Marks { start: c.start, end: c.next, ..m.clone() };
    if n.intro <= n.start || n.intro >= n.end {
        n.intro = 0.0;
    }
    if n.refrain_in < n.start || n.refrain_out > n.end {
        (n.refrain_in, n.refrain_out) = (0.0, 0.0);
    }
    if n.outro <= n.start || n.outro >= n.end {
        n.outro = 0.0;
    }
    n
}

/// Met les points dans la fiche. Les passages prévus suivent s'ils avaient encore les anciens points.
/// Rend les anciens points et les nouveaux.
pub fn apply(db: &mut Database, id: u64, c: &Cue, m: &Measure) -> Option<(Marks, Marks, f64)> {
    let longest = db.settings.default_fade;
    let s = db.songs.iter_mut().find(|s| s.id == id && s.points == Points::Todo)?;
    let (old, old_fade) = (s.marks.clone(), s.fade_out);
    let (new, fade) = (place(&old, c), c.fade(longest));
    s.marks = new.clone();
    s.fade_out = fade;
    s.duration = m.duration;
    (s.lufs, s.peak) = (Some(m.lufs), Some(m.peak));
    s.points = Points::Done;
    relay(db, id, (&old, old_fade), (&new, fade));
    Some((old, new, fade))
}

/// Donne aux passages prévus d'une chanson ses nouveaux points, s'ils avaient encore les anciens.
pub fn relay(db: &mut Database, id: u64, (old, old_fade): (&Marks, f64), (new, fade): (&Marks, f64)) {
    let lists = db.playlists.iter_mut().flat_map(|p| p.items.iter_mut().chain(p.template_items.iter_mut()));
    let ads = crate::news::pack_items(&mut db.ad_packaging, &mut db.ad_packagings, &mut db.bulletins);
    for it in db.queue.iter_mut().chain(lists).chain(ads).filter(|i| i.song_id == Some(id) && same_marks(&i.marks, old)) {
        it.marks = new.clone();
        if (it.fade_out - old_fade).abs() < 0.005 {
            it.fade_out = fade;
        }
    }
}

impl App {
    /// Envoie au calcul ce qui l'attend, et range les points trouvés.
    pub fn poll_automix(&mut self) {
        if self.screenshot.is_some() {
            return;
        }
        while let Ok(f) = self.automix.rx.try_recv() {
            let id = match f.who {
                Who::Song(id) | Who::Sheet(id) => id,
                Who::File(low) => {
                    self.automix.learn((low, f.class), f.got, f.told);
                    continue;
                }
            };
            if matches!(f.who, Who::Sheet(_)) {
                self.automix.sheet_busy = false;
                let longest = self.db.settings.default_fade;
                if let Some(ps) = self.w.props.as_mut().filter(|p| p.song.id == id) {
                    match &f.got {
                        Some((c, m)) => {
                            ps.song.marks = place(&ps.song.marks, c);
                            ps.song.fade_out = c.fade(longest);
                            ps.song.duration = m.duration;
                            self.status = t!("Points de mix calculés").into();
                        }
                        None => self.status = t!("Points de mix : fichier introuvable, illisible, trop court ou presque muet").into(),
                    }
                }
                continue;
            }
            self.automix.asked.remove(&id);
            self.automix.unsaved = true;
            let Some((c, m)) = &f.got else {
                self.automix.missed += 1;
                self.automix.failed.insert(id);
                if let Some(s) = self.db.song_mut(id).filter(|s| s.points == Points::Todo) {
                    s.points = Points::Unknown;
                }
                continue;
            };
            // Points réglés à la main entre-temps : ils restent.
            let Some((old, new, fade)) = apply(&mut self.db, id, c, m) else { continue };
            self.automix.done += 1;
            self.engine.set_points(|i| i.song_id == Some(id), &old, &new, fade);
            if let Some(ps) = self.w.props.as_mut().filter(|p| !p.is_jingle && p.song.id == id && same_marks(&p.song.marks, &old)) {
                (ps.song.marks, ps.song.fade_out, ps.song.duration) = (new, fade, m.duration);
            }
        }
        let a = &mut self.automix;
        if a.looked.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            a.looked = Some(Instant::now());
            // L'objet en cours et les prochains, quel que soit leur type.
            let mut air: Vec<PlaylistItem> = self.engine.current().map(|d| d.item.clone()).into_iter().collect();
            let was = air.clone();
            // Un fichier déjà réglé à la main retrouve ses points avant tout calcul.
            a.unsaved |= self.db.recall_points();
            if self.w.item_props.is_none() {
                a.unsaved |= std::mem::take(&mut self.db.points_dirty);
            }
            if self.w.ple.edit.items.iter().any(|i| i.external() && i.points != Points::Done && i.no_points()) {
                let mut items = self.w.ple.edit.items.clone();
                if items.iter_mut().fold(false, |any, it| self.db.apply_bed_preset(it) || any) {
                    // Ce n'est pas une modification à enregistrer.
                    self.w.ple.edit_quietly(|l| *l = items);
                }
            }
            a.unsaved |= a.fill(&mut self.db, &mut air);
            for p in self.engine.picker.ahead() {
                a.file(p, Class::File, false);
            }
            for (old, new) in was.iter().zip(&air).filter(|(o, n)| o.marks != n.marks) {
                self.engine.set_points(|i| i.uid == old.uid, &old.marks, &new.marks, new.fade_out);
            }
            self.engine.event_points = self
                .db
                .events
                .iter()
                .filter_map(|e| if let EventAction::PlayFile(p) = &e.action { Some(p.as_str()) } else { None })
                .chain(self.db.queue.iter().take(NEAR).flat_map(crate::random_file::picks))
                .chain(self.engine.picker.ahead())
                .filter_map(|p| Some((p.to_string(), a.known.get(&(p.trim().to_lowercase(), Class::File)).copied()??)))
                .map(|(p, k)| (p, (place(&Marks::default(), &k.cue), k.cue.fade(self.db.settings.default_fade))))
                .collect();
            // Les prochaines chansons de l'antenne d'abord, même anciennes, si personne n'a posé leurs points.
            let near: Vec<u64> = self.engine.current().into_iter().map(|d| &d.item).chain(self.db.queue.iter().take(NEAR)).filter_map(|i| i.song_id).collect();
            for (rank, id) in near.into_iter().enumerate().rev() {
                if a.failed.contains(&id) {
                    continue;
                }
                if a.asked.contains(&id) {
                    a.hurry(&Who::Song(id));
                    continue;
                }
                let Some(s) = self.db.songs.iter_mut().find(|s| s.id == id) else { continue };
                if s.points == Points::Unknown && unset(&s.marks, s.duration) {
                    s.points = Points::Todo;
                }
                if s.points == Points::Todo {
                    a.asked.insert(id);
                    a.push(Job { who: Who::Song(id), path: s.path.clone(), class: Class::Song }, rank <= NEAR);
                }
            }
            for s in self.db.songs.iter().filter(|s| s.points == Points::Todo) {
                if a.asked.insert(s.id) {
                    a.push(Job { who: Who::Song(s.id), path: s.path.clone(), class: Class::Song }, false);
                }
            }
        }
        let left = a.asked.len() + a.waiting.len();
        let (done, missed) = (a.done, a.missed);
        // La base entière est réécrite à chaque sauvegarde : pas à chaque chanson.
        if a.unsaved && (left == 0 || a.saved.elapsed() > Duration::from_secs(60)) {
            (a.unsaved, a.saved) = (false, Instant::now());
            if left == 0 {
                (a.done, a.missed) = (0, 0);
            }
            self.save();
            if done + missed > 0 {
                self.status = match (left, missed) {
                    (0, 0) => tf!("Points de mix calculés : {done} fichier(s)"),
                    (0, _) => tf!("Points de mix calculés : {done} fichier(s), {missed} fichier(s) introuvable(s) ou illisible(s)"),
                    _ => tf!("Calcul des points de mix : encore {left} fichier(s)"),
                };
            }
        } else if left > 3 {
            self.status = tf!("Calcul des points de mix : encore {left} fichier(s)");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PlaylistItem;

    /// Courbe de volume faite de morceaux `(secondes, dB au début, dB à la fin)`.
    fn song(parts: &[(f64, f32, f32)]) -> Measure {
        let mut level = vec![];
        for (secs, a, b) in parts {
            let n = (secs / STEP).round() as usize;
            level.extend((0..n).map(|i| a + (b - a) * i as f32 / n as f32));
        }
        Measure { lufs: -10.0, peak: 1.0, duration: level.len() as f64 * STEP, level }
    }

    #[test]
    fn fin_nette_fondue_ou_piste_cachee() {
        // Blanc en tête, fin nette, puis blanc : Next à la fin du son, sans fondu qui mange la chanson.
        let c = cue(&song(&[(1.0, -120.0, -120.0), (180.0, -10.0, -10.0), (3.0, -120.0, -120.0)]), Class::Song).unwrap();
        assert!((c.start - 1.0).abs() < 0.06 && (c.next - 181.0).abs() < 0.15, "{c:?}");
        assert!(c.fade(4.0) <= 0.2);
        // Fondu de studio de 10 s : Next pendant la descente, fondu limité à celui des réglages.
        let c = cue(&song(&[(180.0, -10.0, -10.0), (10.0, -10.0, -60.0)]), Class::Song).unwrap();
        assert!(c.start == 0.0 && (182.0..184.0).contains(&c.next), "{c:?}");
        assert!(c.fade(4.0) == 4.0 && c.fade(2.0) == 2.0 && c.fade(0.0) == 0.0);
        // Accord final qui résonne : le fondu dure ce que dure la résonance.
        let c = cue(&song(&[(180.0, -10.0, -10.0), (2.0, -20.0, -60.0)]), Class::Song).unwrap();
        assert!((180.0..180.6).contains(&c.next) && (0.6..1.6).contains(&c.fade(4.0)), "{c:?}");
        // Piste cachée après un long silence.
        let c = cue(&song(&[(180.0, -10.0, -10.0), (30.0, -120.0, -120.0), (60.0, -10.0, -10.0)]), Class::Song).unwrap();
        assert!((c.next - 180.0).abs() < 0.15, "{c:?}");
        // Clic isolé avant la musique, puis fichier muet.
        let c = cue(&song(&[(0.5, -120.0, -120.0), (0.05, -5.0, -5.0), (2.0, -120.0, -120.0), (100.0, -10.0, -10.0)]), Class::Song).unwrap();
        assert!((c.start - 2.55).abs() < 0.06, "{c:?}");
        assert!(cue(&Measure { lufs: -70.0, ..song(&[(100.0, -120.0, -120.0)]) }, Class::Song).is_none());
    }

    #[test]
    fn chaque_type_a_sa_fin() {
        let c = |parts: &[(f64, f32, f32)], class| cue(&song(parts), class).unwrap();
        // Publicité : la dernière phrase, dite plus bas, passe en entier et sans fondu ; le blanc saute.
        let ad = [(0.5, -120.0, -120.0), (12.0, -10.0, -10.0), (2.0, -30.0, -30.0), (3.0, -120.0, -120.0)];
        let a = c(&ad, Class::Spot);
        assert!((a.start - 0.5).abs() < 0.06 && (14.4..14.8).contains(&a.next) && a.fade(4.0) == 0.0, "{a:?}");
        // Jingle : la suite part quand l'effet final retombe, et le recouvre.
        let j = c(&[(5.0, -10.0, -10.0), (3.0, -15.0, -55.0)], Class::Jingle);
        assert!((5.0..5.6).contains(&j.next) && (1.0..2.5).contains(&j.fade(4.0)), "{j:?}");
        // Un son très court a aussi ses points.
        assert!(c(&[(0.3, -120.0, -120.0), (1.0, -10.0, -10.0), (1.0, -120.0, -120.0)], Class::Jingle).next < 1.5);
        // Fichier quelconque : fondu si le son s'éteint, sinon il passe en entier, même avec un long blanc au milieu.
        let f = c(&[(180.0, -10.0, -10.0), (10.0, -10.0, -60.0)], Class::File);
        assert!((182.0..184.0).contains(&f.next) && f.fade(4.0) == 4.0, "{f:?}");
        let f = c(&[(120.0, -10.0, -10.0), (6.0, -120.0, -120.0), (60.0, -10.0, -10.0), (2.0, -120.0, -120.0)], Class::File);
        assert!((186.0..186.3).contains(&f.next) && f.fade(4.0) == 0.0, "{f:?}");
        assert!(Class::of(ItemKind::Bed).is_none() && Class::of(ItemKind::VoiceOutro) == Some(Class::Voice));
    }

    /// Jingles, publicités, cartouches et objets reçoivent leurs points ; ceux déjà réglés restent.
    #[test]
    fn tout_fichier_recoit_ses_points() {
        use crate::model::{Cart, CartBank, Jingle, SavedPlaylist, Spot};
        let mut a = AutoMix::new();
        let got = |start, next, rest| Some(Known { cue: Cue { start, next, tail: 1.0, rest }, duration: 10.0, told: 10.0 });
        for (p, class, k) in [
            ("j.mp3", Class::Jingle, got(0.2, 8.0, false)),
            ("p.mp3", Class::Spot, got(0.1, 9.5, true)),
            ("f.mp3", Class::File, got(0.3, 9.0, true)),
            ("v.mp3", Class::Voice, got(0.4, 7.0, true)),
            ("mort.mp3", Class::File, None),
        ] {
            a.known.insert((p.into(), class), k);
        }
        let mut db = Database::default();
        db.settings.default_fade = 4.0;
        let jingle = |id, end, points| Jingle { id, path: "J.mp3".into(), duration: 10.0, marks: Marks { end, ..Default::default() }, points, ..Default::default() };
        db.jingles = vec![jingle(1, 10.0, Points::Todo), Jingle { path: "k.mp3".into(), ..jingle(2, 6.0, Points::Unknown) }, Jingle { path: "l.mp3".into(), ..jingle(3, 10.0, Points::Done) }];
        db.spots = vec![Spot { id: 4, path: "P.mp3".into(), duration: 10.0, ..Default::default() }, Spot { id: 5, path: "p.mp3".into(), duration: 6.0, ..Default::default() }];
        db.cart_banks = vec![CartBank { carts: vec![Cart { path: "f.mp3".into(), ..Default::default() }, Cart { path: "f.mp3".into(), looped: true, ..Default::default() }], ..Default::default() }];
        let it = |kind, path: &str, end| PlaylistItem { kind, path: path.into(), marks: Marks { end, ..Default::default() }, ..Default::default() };
        db.queue = vec![
            it(ItemKind::Jingle, "j.mp3", 10.0),
            it(ItemKind::File, "f.mp3", 10.0),
            it(ItemKind::File, "f.mp3", 5.0),
            PlaylistItem { points: Points::Done, ..it(ItemKind::File, "f.mp3", 10.0) },
            it(ItemKind::VoiceTrack, "v.mp3", 10.0),
            it(ItemKind::File, "mort.mp3", 10.0),
            it(ItemKind::Bed, "f.mp3", 10.0),
            PlaylistItem { mix: MixMode::NoMix, ..it(ItemKind::File, "f.mp3", 10.0) },
        ];
        db.playlists = vec![SavedPlaylist { items: vec![it(ItemKind::Spot, "p.mp3", 10.0), it(ItemKind::Song, "libre.mp3", 200.0)], ..Default::default() }];
        let mut air = [it(ItemKind::File, "f.mp3", 10.0)];
        assert!(a.fill(&mut db, &mut air));
        let j: Vec<(f64, f64, f64)> = db.jingles.iter().map(|j| (j.marks.start, j.marks.end, j.fade_out)).collect();
        assert_eq!(j, [(0.2, 8.0, 1.0), (0.0, 6.0, 0.0), (0.0, 10.0, 0.0)]);
        // Publicité raccourcie à la main : elle garde sa coupe.
        assert_eq!(db.spots.iter().map(|s| (s.marks.start, s.marks.end, s.fade_out)).collect::<Vec<_>>(), [(0.1, 9.5, 0.0), (0.1, 6.0, 0.0)]);
        let c = &db.cart_banks[0].carts;
        assert!((c[0].start, c[0].end, c[0].whole, c[1].start) == (0.3, 9.0, true, 0.0));
        let q: Vec<(f64, f64)> = db.queue.iter().map(|i| (i.marks.start, i.marks.end)).collect();
        assert_eq!(q, [(0.2, 8.0), (0.3, 9.0), (0.0, 5.0), (0.0, 10.0), (0.4, 7.0), (0.0, 10.0), (0.0, 10.0), (0.3, 10.0)]);
        assert!(db.queue[4].speech_end == 7.0 && air[0].marks.end == 9.0);
        assert_eq!(db.playlists[0].items[0].marks.start, 0.1);
        // Le titre hors base est parti au calcul, une seule fois ; rien d'autre ne bouge ensuite.
        assert!(a.waiting.contains(&("libre.mp3".into(), Class::Song)) && a.waiting.len() == 1);
        assert!(!a.fill(&mut db, &mut air));
    }

    /// L'état « à calculer » survit au passage par les fichiers CSV, relus à chaque lancement.
    #[test]
    fn etat_garde_au_lancement() {
        use crate::model::{read_jingles_csv, read_songs_csv, write_jingles_csv, write_songs_csv, Jingle};
        let f = std::env::temp_dir().join("rtone_points.csv");
        for p in [Points::Unknown, Points::Todo, Points::Done] {
            write_songs_csv(&f, &[Song { title: "A".into(), points: p, ..Default::default() }]).unwrap();
            assert_eq!(read_songs_csv(&f).unwrap()[0].points, p);
            write_jingles_csv(&f, &[Jingle { title: "A".into(), points: p, ..Default::default() }]).unwrap();
            assert_eq!(read_jingles_csv(&f).unwrap()[0].points, p);
        }
        let _ = std::fs::remove_file(f);
    }

    #[test]
    fn fiche_et_passages_prevus() {
        let mut db = Database::default();
        db.settings.default_fade = 4.0;
        let s = Song { id: 7, duration: 200.0, fade_out: 4.0, marks: Marks { end: 200.0, ..Default::default() }, points: Points::Todo, ..Default::default() };
        assert!(unset(&s.marks, s.duration));
        db.queue.push(PlaylistItem::from_song(&s, 1));
        let mut own = PlaylistItem::from_song(&s, 2);
        own.marks.end = 150.0;
        db.queue.push(own);
        db.songs.push(s);
        let m = song(&[(180.0, -10.0, -10.0), (20.0, -120.0, -120.0)]);
        let c = cue(&m, Class::Song).unwrap();
        assert!(apply(&mut db, 7, &c, &m).is_some());
        let s = &db.songs[0];
        assert!(s.marks.end == c.next && s.fade_out == c.fade(4.0) && s.points == Points::Done && s.lufs == Some(-10.0));
        assert!(db.queue[0].marks.end == c.next && db.queue[0].fade_out == s.fade_out);
        // Un passage réglé à part garde son mix, et une fiche faite n'est plus touchée.
        assert_eq!((db.queue[1].marks.end, db.queue[1].fade_out), (150.0, 4.0));
        assert!(apply(&mut db, 7, &c, &m).is_none());
    }

    /// Un vrai fichier passe par l'arrière-plan ; un fichier absent est signalé.
    #[test]
    fn calcul_en_arriere_plan() {
        let f = std::env::temp_dir().join("rtone_automix.wav");
        let mut w = hound::WavWriter::create(&f, hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
        for i in 0..8000 * 12 {
            let on = (8000..8000 * 10).contains(&i);
            w.write_sample(if on { ((i as f64 * 0.7).sin() * 12000.0) as i16 } else { 0 }).unwrap();
        }
        w.finalize().unwrap();
        let mut a = AutoMix::new();
        a.ask_sheet(&Song { id: 1, path: f.to_string_lossy().into(), ..Default::default() }, Class::Song);
        let r = a.rx.recv_timeout(Duration::from_secs(20)).unwrap();
        let c = r.got.unwrap().0;
        assert!(r.who == Who::Sheet(1) && (c.start - 1.0).abs() < 0.06 && (c.next - 10.0).abs() < 0.15, "{c:?}");
        a.ask_sheet(&Song { id: 2, path: "Z:/absent_rtone.mp3".into(), ..Default::default() }, Class::Song);
        assert!(a.rx.recv_timeout(Duration::from_secs(20)).unwrap().got.is_none());
        let _ = std::fs::remove_file(f);
    }

    /// Le moteur garde-t-il les points calculés ? `RT_LIST` : un fichier audio par ligne.
    #[test]
    #[ignore]
    fn moteur_garde_les_points() {
        let list = std::fs::read_to_string(std::env::var("RT_LIST").unwrap()).unwrap();
        let files: Vec<&str> = list.lines().take(120).collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let moved = Mutex::new(vec![]);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| while let Some(f) = files.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let (Some((c, _)), Some(a)) = (analyze(f, Class::Song), crate::audio::analyze_file(f)) else { continue };
                    let snd = crate::preload::sound(&a.peaks, a.duration).unwrap();
                    let it = |end: f64, fade: f64| crate::model::PlaylistItem { kind: crate::model::ItemKind::Song, fade_out: fade, marks: Marks { end, ..Default::default() }, ..Default::default() };
                    let shift = |end: f64, fade: f64| end.min(snd.end) - crate::engine::fit(&it(end, fade), snd).0;
                    moved.whole().push((c.next - crate::engine::fit(&it(c.next, c.fade(4.0)), snd).0, shift(a.duration, 4.0)));
                });
            }
        });
        let v = moved.into_inner().unwrap();
        let big = |k: fn(&(f64, f64)) -> f64| (v.iter().filter(|x| k(x) > 0.3).count(), v.iter().map(k).fold(0.0, f64::max));
        println!("{} titres ; Next avancé de plus de 0,3 s, pire cas : calculés {:?}, sans points {:?}", v.len(), big(|x| x.0), big(|x| x.1));
    }

    /// Relève les courbes de volume de vraies chansons : `RT_LIST` = un fichier audio par ligne, `RT_OUT` = résultat.
    #[test]
    #[ignore]
    fn releve() {
        use std::io::Write;
        let list = std::fs::read_to_string(std::env::var("RT_LIST").unwrap()).unwrap();
        let files: Vec<&str> = list.lines().collect();
        let out = Mutex::new(std::fs::File::create(std::env::var("RT_OUT").unwrap()).unwrap());
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| while let Some(f) = files.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let Some(m) = crate::audio::decoder(f, false).and_then(measure) else { continue };
                    let lv: Vec<String> = m.level.iter().map(|v| format!("{v:.1}")).collect();
                    writeln!(out.whole(), "{f}\t{}\t{}\t{}", m.duration, m.lufs, lv.join(",")).unwrap();
                });
            }
        });
    }

    /// Points trouvés pour de vrais jingles et publicités. `RT_LIST` : un fichier par ligne, `RT_CLASS=spot` au besoin.
    #[test]
    #[ignore]
    fn habillage() {
        let class = if std::env::var("RT_CLASS").is_ok_and(|v| v == "spot") { Class::Spot } else { Class::Jingle };
        for f in std::fs::read_to_string(std::env::var("RT_LIST").unwrap()).unwrap().lines() {
            let c = analyze(f, class).map(|(c, _)| (c.start, c.next, c.fade(4.0)));
            println!("HAB\t{f}\t{c:?}");
        }
    }

    /// Remplissage d'une vraie base, en mémoire seulement. `RT_DB` : un station.json.
    #[test]
    #[ignore]
    fn vraie_base() {
        let mut db: Database = serde_json::from_str(&std::fs::read_to_string(std::env::var("RT_DB").unwrap()).unwrap()).unwrap();
        let before: Vec<(Marks, f64)> = lists(&db).map(|i| (i.marks.clone(), i.fade_out)).collect();
        let jingles: Vec<Marks> = db.jingles.iter().map(|j| j.marks.clone()).collect();
        let mut a = AutoMix::new();
        let (t0, mut worst) = (Instant::now(), Duration::ZERO);
        loop {
            let t = Instant::now();
            a.fill(&mut db, &mut []);
            worst = worst.max(t.elapsed());
            if a.waiting.is_empty() || t0.elapsed().as_secs() > 50 {
                break;
            }
            let f = a.rx.recv_timeout(Duration::from_secs(30)).unwrap();
            let Who::File(low) = f.who else { panic!() };
            a.learn((low, f.class), f.got, f.told);
        }
        println!("{:?}, passage le plus long {worst:?}, trouvés {}, manqués {}, en attente {}", t0.elapsed(), a.done, a.missed, a.waiting.len());
        for (i, (m, f)) in lists(&db).zip(&before).filter(|(i, b)| i.marks != b.0) {
            println!("{:?} {} : {:.2}-{:.2} f{f:.1} -> {:.2}-{:.2} f{:.1}", i.kind, i.title, m.start, m.end, i.marks.start, i.marks.end, i.fade_out);
        }
        for s in &db.spots {
            println!("PUB {} : {:.2}-{:.2} f{:.1} durée {:.2}", s.title, s.marks.start, s.marks.end, s.fade_out, s.duration);
        }
        assert!(db.jingles.iter().zip(&jingles).all(|(j, m)| j.marks == *m), "jingles réglés intacts");
    }

    /// Compare le calcul aux points réglés à la main. `RT_REF` : durée, volume, courbe, Début et Next voulus.
    #[test]
    #[ignore]
    fn ecarts() {
        let (mut next, mut start, mut fades, mut none) = (vec![], vec![], vec![], 0);
        for l in std::fs::read_to_string(std::env::var("RT_REF").unwrap()).unwrap().lines() {
            let c: Vec<&str> = l.split('\t').collect();
            let n = |i: usize| c[i].parse::<f64>().unwrap();
            let m = Measure { duration: n(0), lufs: n(1) as f32, peak: 1.0, level: c[2].split(',').map(|v| v.parse().unwrap()).collect() };
            let Some(q) = cue(&m, Class::Song) else { none += 1; continue };
            next.push((q.next - n(4)).abs());
            start.push((q.start - n(3)).abs());
            fades.push(q.fade(4.0));
        }
        let say = |name: &str, v: &mut Vec<f64>, near: [f64; 3]| {
            v.sort_by(f64::total_cmp);
            let part = |x: f64| 100 * v.iter().filter(|e| **e < x).count() / v.len();
            println!("{name} : {} titres, médiane {:.2} s, {:?} % sous {near:?} s", v.len(), v[v.len() / 2], near.map(part));
        };
        say("Next", &mut next, [1.0, 2.0, 4.0]);
        say("Début", &mut start, [0.1, 0.3, 1.0]);
        say("Fondu", &mut fades, [0.5, 2.0, 4.0]);
        println!("sans résultat : {none}");
    }
}
