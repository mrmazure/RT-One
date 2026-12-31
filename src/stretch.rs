//! Time stretch : change légèrement la durée des chansons, sans toucher à leur hauteur, pour qu'une fin de
//! chanson tombe à une heure donnée.
//!
//! La vitesse d'une chanson est fixée à son départ et ne bouge plus : celle qui passe n'est jamais retouchée.
//! Le calcul du son est fait par Signalsmith Stretch (vendor/stretch, licence MIT).

use crate::app::App;
use crate::audio::Samples;
use crate::engine::{date_in, Engine};
use crate::model::*;
use crate::theme::*;
use chrono::{Datelike, Local, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use egui::Ui;
use rodio::Source;
use std::os::raw::c_int;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- Son

#[repr(C)]
struct Raw {
    _p: [u8; 0],
}

extern "C" {
    fn rt_stretch_new(channels: c_int, rate: f32) -> *mut Raw;
    fn rt_stretch_free(h: *mut Raw);
    fn rt_stretch_input_latency(h: *mut Raw) -> c_int;
    fn rt_stretch_output_latency(h: *mut Raw) -> c_int;
    fn rt_stretch_seek(h: *mut Raw, input: *mut f32, frames: c_int, speed: f64);
    fn rt_stretch_process(h: *mut Raw, input: *mut f32, in_frames: c_int, out: *mut f32, out_frames: c_int);
}

struct Lib(*mut Raw);

// Utilisé par un seul fil à la fois.
unsafe impl Send for Lib {}

impl Drop for Lib {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { rt_stretch_free(self.0) }
        }
    }
}

/// Trames calculées à la fois.
const BLOCK: usize = 512;

/// Un son joué `speed` fois plus vite, à la même hauteur.
pub struct Stretched {
    src: Samples,
    lib: Lib,
    speed: f64,
    channels: usize,
    rate: u32,
    input: Vec<f32>,
    out: Vec<f32>,
    /// Prochain échantillon à rendre dans `out`.
    at: usize,
    /// Trames lues et calculées depuis le départ, amorce non comprise.
    read: u64,
    made: u64,
    /// Trames rendues, et leur total une fois le fichier fini.
    given: u64,
    total: Option<u64>,
    /// Trames de l'amorce, avant le premier calcul.
    lead: u64,
}

impl Stretched {
    pub fn new(src: Samples, speed: f64) -> Self {
        let (channels, rate) = (src.channels().max(1) as usize, src.sample_rate().max(1));
        let lib = Lib(unsafe { rt_stretch_new(channels as c_int, rate as f32) });
        let speed = if speed.is_finite() { speed.clamp(0.25, 4.0) } else { 1.0 };
        // Sans moteur (mémoire refusée, format impossible), le son passe à sa vitesse d'origine.
        let speed = if lib.0.is_null() { 1.0 } else { speed };
        let mut s = Stretched { src, lib, speed, channels, rate, input: vec![], out: vec![], at: 0, read: 0, made: 0, given: 0, total: None, lead: 0 };
        s.prime();
        s
    }

    /// Lit `frames` trames dans `input`, complétées par du silence une fois le fichier fini.
    fn pull(&mut self, frames: usize) {
        self.input.clear();
        let want = frames * self.channels;
        if self.total.is_none() {
            self.input.extend(self.src.by_ref().take(want).map(|v| v as f32 / 32768.0));
            if self.input.len() < want {
                let all = self.lead + self.read + (self.input.len() / self.channels) as u64;
                self.total = Some((all as f64 / self.speed).round() as u64);
            }
        }
        self.input.resize(want, 0.0);
    }

    /// Calcule les `frames` trames suivantes dans `out`.
    fn make(&mut self, frames: usize) {
        let upto = ((self.made + frames as u64) as f64 * self.speed).round() as u64;
        let n = upto.saturating_sub(self.read) as usize;
        self.pull(n);
        self.read = upto;
        self.made += frames as u64;
        self.out.resize(frames * self.channels, 0.0);
        unsafe { rt_stretch_process(self.lib.0, self.input.as_mut_ptr(), n as c_int, self.out.as_mut_ptr(), frames as c_int) }
    }

    /// Le premier son rendu est exactement celui où se trouve la source : pas de retard au départ.
    fn prime(&mut self) {
        if self.lib.0.is_null() {
            return;
        }
        (self.read, self.made, self.given, self.total, self.lead) = (0, 0, 0, None, 0);
        let (li, lo) = unsafe { (rt_stretch_input_latency(self.lib.0).max(0) as usize, rt_stretch_output_latency(self.lib.0).max(0) as usize) };
        self.pull(li);
        self.lead = li as u64;
        unsafe { rt_stretch_seek(self.lib.0, self.input.as_mut_ptr(), li as c_int, self.speed) }
        self.make(2 * lo);
        // Le début, calculé avant l'heure, est replié sur la suite.
        let c = self.channels;
        for i in 0..lo {
            for k in 0..c {
                self.out[(lo + i) * c + k] -= self.out[(lo - 1 - i) * c + k];
            }
        }
        self.at = lo * c;
    }
}

impl Iterator for Stretched {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        if self.lib.0.is_null() {
            return self.src.next();
        }
        if self.at >= self.out.len() {
            self.make(BLOCK);
            self.at = 0;
        }
        if self.at % self.channels == 0 {
            if self.total.is_some_and(|t| self.given >= t) {
                return None;
            }
            self.given += 1;
        }
        self.at += 1;
        Some((self.out[self.at - 1] * 32768.0).clamp(-32768.0, 32767.0) as i16)
    }
}

impl Source for Stretched {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        self.channels as u16
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.src.try_seek(pos)?;
        self.prime();
        Ok(())
    }
}

// ---------------------------------------------------------------- Calcul

/// On vise juste après l'heure : ce qui doit démarrer à l'heure pile est alors déjà en tête de la playlist.
const AFTER: f64 = 0.3;
/// Avance acceptée sur l'heure quand une chanson suit : au-delà, elle partirait avant et finirait bien après.
const EARLY: f64 = 10.0;
/// Plus rien à ajuster si près de l'heure.
const OVER: f64 = 2.0;

/// Empreinte légère de la file d'antenne : change dès qu'un élément est ajouté, retiré, déplacé ou modifié.
fn queue_sig(queue: &[PlaylistItem]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    queue.len().hash(&mut h);
    for it in queue {
        it.uid.hash(&mut h);
        it.marks.start.to_bits().hash(&mut h);
        it.marks.end.to_bits().hash(&mut h);
        it.marks.intro.to_bits().hash(&mut h);
        it.marks.outro.to_bits().hash(&mut h);
        it.marks.refrain_in.to_bits().hash(&mut h);
        it.marks.refrain_out.to_bits().hash(&mut h);
        (it.kind as u8).hash(&mut h);
        (it.mix as u8).hash(&mut h);
    }
    h.finish()
}

/// Heure à atteindre, et où on en est.
pub struct Goal {
    /// Heure visée (secondes depuis 1970).
    pub until: f64,
    pub plan: Option<Plan>,
    checked: Instant,
    queue_sig: u64,
    /// Chansons écartées par « Remplacer aléatoire » : proposées de nouveau en dernier.
    refused: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// Vitesse des chansons à venir, et leur nombre.
    pub speed: f64,
    pub songs: usize,
    /// Avance (négative) ou retard sur l'heure visée, en secondes.
    pub miss: f64,
    /// Nombre d'objets de la playlist qui passent avant l'heure.
    upto: usize,
}

/// « +1,8 % » plus vite, « -1,8 % » moins vite.
pub fn percent(speed: f64) -> String {
    format!("{:+.1} %", (speed - 1.0) * 100.0).replace('.', t!("décimale|,"))
}

/// Seules les chansons de la base sont ajustées.
fn adjustable(it: &PlaylistItem) -> bool {
    it.kind == ItemKind::Song && it.song_id.is_some() && it.mix != MixMode::Superpose
}

/// Choisit la fin d'objet la plus proche de `target`, et la vitesse qui y mène. `lead` : secondes avant le départ
/// du premier objet de `list`. `whole` : rien ne suit la liste. `due` : quelque chose démarre à l'heure visée.
/// Arriver en avance lancerait encore une chanson avant l'heure, donc un vrai retard : c'est alors la fin de
/// celle-là qu'on vise.
fn solve(list: &mut [PlaylistItem], lead: f64, target: f64, (slow, fast): (f64, f64), whole: bool, due: bool) -> Option<Plan> {
    let n = list.len();
    let songs: Vec<bool> = list.iter().map(adjustable).collect();
    let mut ends = |speed: f64| -> Vec<f64> {
        for (it, song) in list.iter_mut().zip(&songs) {
            it.speed = if *song { speed } else { 1.0 };
        }
        let mut t = lead;
        std::iter::once(t).chain((0..n).map(|i| { t += crate::app::advance(&list[i], &list[i + 1..]); t })).collect()
    };
    let (early, late) = (ends(fast), ends(slow));
    let mut best: Option<((f64, f64), Plan)> = None;
    for k in 0..=n {
        let (speed, miss) = if target < early[k] {
            (fast, early[k] - target)
        } else if target > late[k] {
            (slow, late[k] - target)
        } else {
            let (mut lo, mut hi) = (slow, fast);
            for _ in 0..30 {
                let mid = (lo + hi) / 2.0;
                if ends(mid)[k] > target { lo = mid } else { hi = mid }
            }
            ((lo + hi) / 2.0, 0.0)
        };
        // La playlist s'arrête avant l'heure : il y sera sans doute encore ajouté des titres.
        let most = match (k == n, whole) {
            (true, true) => 60.0,
            _ if due => 0.05,
            // Un direct ou un contenu de durée inconnue suit : rien d'autre à viser.
            (true, false) => f64::INFINITY,
            _ => EARLY,
        };
        if miss < -most {
            continue;
        }
        let count = songs[..k].iter().filter(|s| **s).count();
        let (speed, miss) = if count == 0 || (speed - 1.0).abs() < 0.0002 {
            (1.0, ends(1.0)[k] - target)
        } else {
            (speed, miss)
        };
        let score = ((miss.abs() - 0.05).max(0.0), (speed - 1.0).abs());
        if best.as_ref().is_none_or(|(s, _)| score < *s) {
            best = Some((score, Plan { speed, songs: count, miss, upto: k }));
        }
    }
    best.map(|(_, p)| p)
}

/// Prochaine heure visée après `now`.
fn next_goal(now: NaiveDateTime, hourly: bool, at: u32) -> NaiveDateTime {
    let limit = now + chrono::Duration::seconds(OVER as i64);
    if hourly {
        let hour = now - chrono::Duration::seconds(now.num_seconds_from_midnight() as i64 % 3600) - chrono::Duration::nanoseconds(now.nanosecond() as i64);
        let t = hour + chrono::Duration::seconds(at as i64 % 3600);
        if t > limit { t } else { t + chrono::Duration::hours(1) }
    } else {
        let t = now.date().and_time(NaiveTime::MIN) + chrono::Duration::seconds(at as i64);
        if t > limit { t } else { t + chrono::Duration::days(1) }
    }
}

/// Une publicité, une playlist ou un événement démarre-t-il à cette heure-là ?
fn due_at(db: &Database, when: NaiveDateTime) -> bool {
    let sod = when.num_seconds_from_midnight() as i64;
    let today = when.format("%Y-%m-%d").to_string();
    let wd = when.weekday().num_days_from_monday() as usize;
    // D'un côté ou de l'autre de minuit aussi.
    let near = |t: i64| (t - sod + 43_200).rem_euclid(86_400) - 43_200 <= 5 && (t - sod + 43_200).rem_euclid(86_400) - 43_200 >= -5;
    let on = |days: &[bool]| days.get(wd).copied().unwrap_or(true);
    let st = &db.settings;
    (st.events_enabled && db.events.iter().any(|e| e.enabled && e.on_day(&today, wd) && near(e.slot(&today, sod).0) && !matches!(event_on(&db.events, e, when.date()).action, EventAction::TimeStretch { .. } | EventAction::FitLast | EventAction::Nothing)))
        || (st.sequences_enabled && db.sequences.iter().any(|s| s.enabled && on(&s.days) && date_in(&today, &s.start_date, &s.end_date) && near(s.time as i64)))
        || (st.playlists_enabled
            && db.playlists.iter().any(|p| {
                p.airs_on(&today, wd) && near((p.start_minute * 60 + p.start_second) as i64)
            }))
}

fn epoch() -> f64 {
    crate::ntp::now().timestamp_micros() as f64 / 1e6
}

fn clock(secs: f64) -> String {
    Local.timestamp_opt(secs.round() as i64, 0).single().map(|t| t.format("%H:%M:%S").to_string()).unwrap_or_default()
}

/// Vitesses permises : la plus lente et la plus rapide.
fn limits(st: &Settings) -> (f64, f64) {
    (1.0 - st.stretch_slow.clamp(0.0, MAX) / 100.0, 1.0 + st.stretch_fast.clamp(0.0, MAX) / 100.0)
}

fn due(db: &Database, until: f64) -> bool {
    Local.timestamp_opt(until as i64, 0).single().is_some_and(|w| due_at(db, w.naive_local()))
}

/// Time stretch en cours, tel qu'il s'affiche ici et dans RT Link.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Info {
    /// Heure visée, et fin prévue : vide si la playlist est trop courte pour le calcul.
    pub until: String,
    pub end: String,
    pub speed: f64,
    /// Chansons encore à ajuster.
    pub songs: usize,
    pub on_time: bool,
}

impl Engine {
    pub fn stretch_info(&self) -> Option<Info> {
        let g = self.stretch.as_ref()?;
        let mut i = Info { until: clock(g.until), speed: 1.0, ..Default::default() };
        if let Some(p) = &g.plan {
            // Plus rien à ajuster : c'est la vitesse de la dernière chanson, déjà partie.
            i.speed = if p.songs > 0 { p.speed } else { self.current().map_or(1.0, |d| d.item.speed) };
            (i.end, i.songs, i.on_time) = (clock(g.until + p.miss), p.songs, p.miss.abs() < 1.0);
        }
        Some(i)
    }

    /// `it` tel qu'il passera : sans fichier, il sera sauté ; refrain seul ou sans intro selon le mode en cours.
    fn as_aired(&self, it: &PlaylistItem) -> PlaylistItem {
        let mut it = it.clone();
        it.speed = 1.0;
        if crate::engine::needs_file(it.kind) && it.path.trim().is_empty() {
            it.marks = Marks { start: 0.0, end: 0.0, ..Default::default() };
        }
        if it.chorus(self.refrain) {
            it.marks = it.chorus_marks();
        }
        let m = &mut it.marks;
        if self.skip_intro && m.intro > m.start && it.kind != ItemKind::Bed {
            m.start = m.intro;
        }
        it
    }

    /// Ce qui passe avant l'heure visée, avec de la marge, jusqu'au premier objet de durée inconnue.
    fn upcoming(&self, db: &Database, lead: f64, target: f64) -> Vec<PlaylistItem> {
        let mut t = lead;
        let mut list = vec![];
        let budget = target.max(0.0) * 1.15 + 900.0;
        for (idx, it) in db.queue.iter().enumerate() {
            if t > budget || it.open_ended() || (it.kind == ItemKind::Template && it.length() <= 0.0) {
                break;
            }
            let it = self.as_aired(it);
            t += crate::app::advance(&it, &db.queue[idx + 1..]);
            list.push(it);
        }
        list
    }

    /// Retient une chanson écartée à la main, pour que chaque nouvel essai en propose une autre.
    pub fn refuse(&mut self, song: Option<u64>) {
        if let (Some(g), Some(id)) = (&mut self.stretch, song) {
            if !g.refused.contains(&id) {
                g.refused.push(id);
            }
        }
    }

    /// Pendant un time stretch : coût d'une chanson mise à la ligne `at` de la file. D'abord l'écart avec l'heure
    /// visée (par demi-seconde), puis la correction de vitesse (par 0,1 %). `None` : rien à viser pour cette ligne.
    pub fn aim(&self, db: &Database, at: usize) -> Option<impl Fn(&Song) -> u64 + '_> {
        const UNKNOWN: u64 = 1 << 40;
        const REFUSED: u64 = 1 << 41;
        let goal = self.stretch.as_ref()?;
        if self.current().is_some_and(|d| d.item.open_ended()) {
            return None;
        }
        let target = goal.until - epoch() + AFTER;
        let lead = self.time_to(&db.queue);
        let list = self.upcoming(db, lead, target);
        if target < OVER || at >= list.len() {
            return None;
        }
        let (limits, whole, due) = (limits(&db.settings), list.len() == db.queue.len(), due(db, goal.until));
        let raw = db.queue[..list.len()].to_vec();
        // Deux chansons de même durée donnent le même résultat : un seul calcul, même avec une grande base.
        let known = std::cell::RefCell::new(std::collections::HashMap::<i64, u64>::new());
        // Ce qui suit cette ligne ne dépend pas d'elle : compté une seule fois. La liste sert à tous les essais.
        let after = (at + 1..list.len()).map(|i| crate::app::advance(&list[i], &list[i + 1..])).sum::<f64>();
        let work = std::cell::RefCell::new((list, raw));
        Some(move |s: &Song| {
            let mut new = PlaylistItem::from_song(s, 0);
            let (list, raw) = &mut *work.borrow_mut();
            new.keep_actions(&raw[at]);
            let refused = if goal.refused.contains(&s.id) { REFUSED } else { 0 };
            if new.length() <= 0.0 {
                return refused + UNKNOWN;
            }
            list[at] = self.as_aired(&new);
            // En tête de file, l'intro de la chanson peut avancer son propre départ sous une voix.
            let lead = if at == 0 {
                let was = std::mem::replace(&mut raw[0], new);
                let lead = self.time_to(raw);
                raw[0] = was;
                lead
            } else {
                lead
            };
            let total = lead + after + (0..=at).map(|i| crate::app::advance(&list[i], &list[i + 1..])).sum::<f64>();
            refused
                + *known.borrow_mut().entry((total * 10.0).round() as i64).or_insert_with(|| match solve(&mut list.clone(), lead, target, limits, whole, due) {
                    Some(p) => (p.miss.abs() * 2.0).round() as u64 * 1000 + ((p.speed - 1.0).abs() * 1000.0).round() as u64,
                    None => UNKNOWN,
                })
        })
    }

    /// Remplace la dernière chanson avant l'heure visée par celle, parmi les chansons permises à sa place, qui fait
    /// finir au plus près. Dit ce qui a été fait, ou pourquoi rien n'a changé.
    pub fn fit_last_song(&mut self, db: &mut Database) {
        let text = match self.fit_last(db) {
            Ok(t) | Err(t) => tf!("Dernière chanson avant l'heure : {}", t),
        };
        crate::logger::log("STRETCH", &text);
        self.requests.push(crate::engine::Request::Message(text));
    }

    fn fit_last(&mut self, db: &mut Database) -> Result<String, String> {
        let goal = self.stretch.as_ref().ok_or(t!("aucun time stretch en cours"))?;
        let plan = goal.plan.clone().ok_or(t!("playlist trop courte pour le calcul"))?;
        if plan.miss.abs() < 1.0 {
            return Err(t!("la playlist tombe déjà juste").into());
        }
        // Celle qui passe à l'heure visée, ou celle d'avant : une seule change, celle qui permet de finir au plus près.
        let last: Vec<usize> = (0..plan.upto.min(db.queue.len())).rev().filter(|i| adjustable(&db.queue[*i])).take(2).collect();
        let first = *last.first().ok_or(t!("plus aucune chanson à changer"))?;
        let (queued, times) = crate::engine::planned_plays(db, &db.queue, crate::ntp::now().timestamp() + self.time_to_next() as i64);
        let mut played = crate::engine::plays_on_air(db, times[first]);
        played.extend(queued);
        let mut best: Option<(u64, usize, PlaylistItem)> = None;
        let others: Vec<u64> = db.queue.iter().filter_map(|i| i.song_id).collect();
        for at in last {
            let old = db.queue[at].clone();
            let Some(cost) = self.aim(db, at) else { continue };
            let now = old.song_id.and_then(|id| db.song(id)).map(&cost).unwrap_or(u64::MAX);
            let Some(new) = crate::engine::pick_replacement_song(db, &mut Rng::seeded(), &old, &played, times[at], Some(&cost), &others, false) else { continue };
            let c = new.song_id.and_then(|id| db.song(id)).map_or(u64::MAX, &cost);
            if c < now && best.as_ref().is_none_or(|b| c < b.0) {
                best = Some((c, at, new));
            }
        }
        let Some((_, at, new)) = best else { return Err(tf!("« {} » reste, aucune chanson permise ne tombe plus près", db.queue[first].title)) };
        let old = std::mem::replace(&mut db.queue[at], new);
        let title = db.queue[at].title.clone();
        self.plan_stretch(db, false);
        let end = self.stretch_info().map(|i| i.end).unwrap_or_default();
        Ok(tf!("« {} » remplacée par « {} », fin prévue à {end}", old.title, title))
    }

    pub fn start_stretch(&mut self, db: &mut Database, hourly: bool, at: u32) {
        let t = next_goal(crate::ntp::now().naive_local(), hourly, at);
        // Heure sautée au passage à l'heure d'été : une heure plus tard.
        let until = crate::engine::local_at(t.date(), t.num_seconds_from_midnight());
        self.stretch = Some(Goal {
            until: until as f64,
            plan: None,
            checked: Instant::now() - Duration::from_secs(1),
            queue_sig: 0,
            refused: vec![],
        });
        crate::logger::log("STRETCH", &format!("Démarré : finir à {}", clock(until as f64)));
        self.plan_stretch(db, false);
        if let Some(p) = self.stretch.as_ref().and_then(|g| g.plan.as_ref()) {
            crate::logger::log(
                "STRETCH",
                &format!("Plan initial : {} sur {} chanson(s), fin prévue à {} ({:+.1} s)", percent(p.speed), p.songs, clock(until as f64 + p.miss), p.miss),
            );
        }
    }

    /// Règle la vitesse des chansons à venir. `leaving` : l'objet en cours laisse sa place maintenant.
    pub fn plan_stretch(&mut self, db: &mut Database, leaving: bool) {
        if self.stretch.as_ref().is_some_and(|g| g.until - epoch() < OVER) {
            crate::logger::log("STRETCH", "Terminé");
            self.stretch = None;
        }
        let Some(goal) = &self.stretch else {
            // Un objet remis en file ou collé n'emporte pas son ancienne vitesse.
            db.queue.iter_mut().for_each(|i| i.speed = 1.0);
            return;
        };
        let sig = queue_sig(&db.queue);
        if !leaving && sig == goal.queue_sig && goal.checked.elapsed().as_millis() < 250 {
            return;
        }
        let until = goal.until;
        let target = until - epoch() + AFTER;
        // Fin inconnue : impossible de prévoir l'heure des suivantes.
        let known = leaving || self.current().is_none_or(|d| !d.item.open_ended());
        let plan = known.then(|| {
            let lead = if leaving { 0.0 } else { self.time_to(&db.queue) };
            let mut list = self.upcoming(db, lead, target);
            let whole = list.len() == db.queue.len();
            solve(&mut list, lead, target, limits(&db.settings), whole, due(db, until))
        });
        let plan = plan.flatten();
        for (i, it) in db.queue.iter_mut().enumerate() {
            it.speed = plan.as_ref().filter(|p| i < p.upto && adjustable(it)).map_or(1.0, |p| p.speed);
        }
        if let (true, Some(p)) = (leaving, &plan) {
            crate::logger::log("STRETCH", &format!("{} sur {} chanson(s), fin prévue à {} ({:+.1} s)", percent(p.speed), p.songs, clock(until + p.miss), p.miss));
        }
        if let Some(g) = &mut self.stretch {
            (g.plan, g.checked, g.queue_sig) = (plan, Instant::now(), sig);
        }
    }
}

// ---------------------------------------------------------------- Écran

/// Intensité la plus forte qu'on puisse régler (%).
const MAX: f64 = 10.0;

/// Page « Time stretch » de la configuration.
pub fn config(ui: &mut Ui, st: &mut Settings) {
    heading(ui, t!("Time stretch"));
    hint(ui, t!("Le time stretch change légèrement la durée des chansons, sans changer leur hauteur, pour qu'une chanson se termine à l'heure voulue. Il se lance avec un événement."));
    ui.spacing_mut().slider_width = 220.0;
    for (label, v) in [(t!("Accélérer au plus de"), &mut st.stretch_fast), (t!("Ralentir au plus de"), &mut st.stretch_slow)] {
        form(ui, label, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Slider::new(v, 0.0..=MAX).step_by(0.1).fixed_decimals(1).suffix(" %"));
                small_label(ui, &tf!("soit {} s sur une chanson de 3 min 30", fmt_dec1(210.0 * *v / 100.0)));
            });
        });
    }
    hint(ui, t!("RT One utilise toujours la plus petite correction possible. Jusqu'à 2 ou 3 %, elle s'entend rarement ; au-delà, les titres rapides peuvent sembler pressés."));
    if hints() {
        ui.separator();
        heading(ui, t!("Comment ça marche"));
    }
    hint(ui, t!("Seules les chansons de la base sont ajustées : jamais les publicités, les jingles ni les voix. Celle qui passe déjà garde sa vitesse du début à la fin."));
    hint(ui, t!("Si le maximum ne suffit pas, il est appliqué pour finir au plus près de l'heure, et la dernière chanson va jusqu'au bout."));
    hint(ui, t!("Pendant ce temps, « Remplacer aléatoire » choisit, parmi les chansons permises, celle qui fait tomber la playlist au plus près de l'heure."));
    hint(ui, t!("Pour le lancer : Événements > Nouvel événement > Action « Time stretch : finir à l'heure »."));
}

impl App {
    /// Ligne affichée au-dessus de la playlist pendant un time stretch.
    pub fn stretch_line(&mut self, ui: &mut Ui) {
        let Some(i) = self.engine.stretch_info() else { return };
        let (at, s) = (&i.until, percent(i.speed));
        let (text, color) = if i.end.is_empty() {
            (tf!("Time stretch  ·  fin visée {at}  ·  playlist trop courte pour le calcul"), MUTED())
        } else if i.on_time {
            (tf!("Time stretch {s} ({} ch.)  ·  fin à {at}", i.songs), OK())
        } else {
            (tf!("Time stretch {s} ({} ch.)  ·  fin visée {at}, prévue {}", i.songs, i.end), CAUTION())
        };
        let mut stop = false;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(text).font(bold(12.0)).color(color));
            stop = mini(ui, G_X, t!("Arrêter le time stretch"));
        });
        if stop {
            self.w.confirm_disable = Some(crate::windows::CriticalToggle::TimeStretch);
        }
    }

    /// Exemple pour les captures d'écran.
    pub fn sample_stretch(&mut self, event: bool) {
        let id = self.db.new_id();
        let action = EventAction::TimeStretch { hourly: true, at: 0 };
        self.db.events.push(Event { id, name: "Time stretch".into(), time: 300, hourly: true, action, ..Default::default() });
        if event {
            self.show(crate::app::View::Events);
            self.w.ev.sel = Some(id);
        } else {
            for i in 0..12 {
                let s = Song { id: 9000 + i, artist: format!("Artiste {i}"), title: "Titre".into(), path: "titre.mp3".into(), marks: Marks { end: 200.0, ..Default::default() }, ..Default::default() };
                self.db.queue.push(PlaylistItem::from_song(&s, 9000 + i));
            }
            let at = (crate::ntp::now().num_seconds_from_midnight() + 1230) % 86400;
            self.engine.start_stretch(&mut self.db, false, at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;

    const RATE: u32 = 44100;

    fn render(v: &[i16], speed: f64) -> Vec<i16> {
        Stretched::new(Box::new(SamplesBuffer::new(1, RATE, v.to_vec())), speed).collect()
    }

    /// Fréquence, d'après les passages par zéro.
    fn pitch(v: &[i16]) -> f64 {
        let up: Vec<usize> = v.windows(2).enumerate().filter(|(_, w)| w[0] < 0 && w[1] >= 0).map(|(i, _)| i).collect();
        (up.len() - 1) as f64 * RATE as f64 / (up[up.len() - 1] - up[0]) as f64
    }

    /// La durée change, pas la hauteur ni le niveau.
    #[test]
    fn duree_sans_changer_la_hauteur() {
        let v: Vec<i16> = (0..RATE * 10).map(|i| ((i as f64 * 440.0 * std::f64::consts::TAU / RATE as f64).sin() * 12000.0) as i16).collect();
        let level = |v: &[i16]| (v.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
        for speed in [0.95, 0.98, 1.02, 1.05] {
            let out = render(&v, speed);
            assert!((out.len() as f64 / RATE as f64 - 10.0 / speed).abs() < 0.001, "{speed}");
            let mid = &out[RATE as usize..RATE as usize * 8];
            assert!((pitch(mid) - 440.0).abs() < 0.3, "{speed} : {}", pitch(mid));
            assert!((level(mid) / level(&v) - 1.0).abs() < 0.03, "{speed} : {}", level(mid) / level(&v));
        }
    }

    /// Un son arrive à l'instant prévu, du début à la fin : les points de mix restent justes.
    #[test]
    fn chaque_instant_a_sa_place() {
        let mut v = vec![0i16; RATE as usize * 60];
        let marks = [0.0, 0.5, 10.0, 30.0, 59.0];
        for m in marks {
            let a = (m * RATE as f64) as usize;
            for i in 0..RATE as usize / 10 {
                v[a + i] = ((i as f64 * 0.09).sin() * 15000.0 * (1.0 - i as f64 / 4410.0)) as i16;
            }
        }
        for speed in [0.97, 1.03] {
            let out = render(&v, speed);
            for m in marks {
                let want = (m / speed * RATE as f64) as usize;
                let from = want.saturating_sub(4000);
                let got = from + out[from..].iter().position(|s| s.unsigned_abs() > 5000).unwrap();
                assert!((got as f64 - want as f64).abs() < RATE as f64 * 0.015, "{speed}, {m} s : décalage {} ms", (got as f64 - want as f64) / 44.1);
            }
        }
    }

    fn song(id: u64, len: f64) -> PlaylistItem {
        PlaylistItem { uid: id, song_id: Some(id), title: format!("S{id}"), marks: Marks { end: len, ..Default::default() }, ..Default::default() }
    }

    #[test]
    fn calcul_de_la_vitesse() {
        let jingle = PlaylistItem { kind: ItemKind::Jingle, song_id: None, ..song(9, 10.0) };
        let mut l = vec![song(1, 200.0), jingle, song(2, 200.0), song(3, 200.0), song(4, 200.0)];
        let lim = (0.98, 1.02);
        // Fins à 230, 240, 440, 640 et 840 s : 645 s se rattrape en ralentissant trois chansons, jingle intact.
        let p = solve(&mut l, 30.0, 645.0, lim, true, true).unwrap();
        assert!(p.songs == 3 && p.miss == 0.0 && (30.0 + 10.0 + 600.0 / p.speed - 645.0).abs() < 0.01, "{p:?}");
        // En accélérant, vers la fin la plus proche.
        let p = solve(&mut l, 30.0, 635.0, lim, true, true).unwrap();
        assert!(p.speed > 1.0 && p.songs == 3 && p.miss == 0.0, "{p:?}");
        // Hors d'atteinte : le maximum, au plus près.
        let p = solve(&mut l, 30.0, 600.0, lim, true, true).unwrap();
        assert!(p.speed == 1.02 && p.songs == 3 && (p.miss - (40.0 + 600.0 / 1.02 - 600.0)).abs() < 0.01, "{p:?}");
        // Arriver 40 s trop tôt relancerait une chanson : on vise la fin de celle-là, même si rien n'est prévu à l'heure.
        for due in [true, false] {
            let p = solve(&mut l, 30.0, 700.0, lim, true, due).unwrap();
            assert!(p.speed == 1.02 && p.songs == 4 && p.miss > 100.0, "{p:?}");
        }
        // Quelques secondes d'avance passent, sauf si quelque chose démarre à l'heure.
        let near = |l: &mut Vec<PlaylistItem>, due| solve(l, 30.0, 660.0, lim, true, due).unwrap();
        assert!(near(&mut l, false).songs == 3 && near(&mut l, true).songs == 4);
        // La playlist s'arrête là, ou un direct suit : rien d'autre à viser.
        assert!(solve(&mut l, 30.0, 900.0, lim, true, false).unwrap().miss < -40.0);
        assert!(solve(&mut l, 30.0, 1000.0, lim, false, false).unwrap().miss < -100.0);
        // Déjà juste : rien à changer. Playlist trop courte : pas de calcul.
        assert_eq!(solve(&mut l, 30.0, 640.0, lim, true, true).unwrap().speed, 1.0);
        assert_eq!(solve(&mut l, 30.0, 3000.0, lim, true, true), None);
        // Intensité à zéro : jamais de changement.
        assert_eq!(solve(&mut l, 30.0, 645.0, (1.0, 1.0), true, true).unwrap().speed, 1.0);
    }

    #[test]
    fn heures_visees_et_evenement_horaire() {
        let at = |s: &str| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap();
        let now = at("2026-12-25 14:05:00");
        assert_eq!(next_goal(now, true, 0), at("2026-12-25 15:00:00"));
        assert_eq!(next_goal(now, true, 3590), at("2026-12-25 14:59:50"));
        assert_eq!(next_goal(now, false, 18 * 3600), at("2026-12-25 18:00:00"));
        assert_eq!(next_goal(at("2026-12-25 23:05:00"), true, 0), at("2026-12-26 00:00:00"));
        assert_eq!(next_goal(at("2026-12-25 23:05:00"), false, 0), at("2026-12-26 00:00:00"));
        let mut e = Event { time: 300, hourly: true, ..Default::default() };
        assert_eq!(e.slot("2026-12-25", 14 * 3600 + 310), (14 * 3600 + 300, "2026-12-25 14:05:00".into()));
        assert_eq!((e.wait(14 * 3600), fmt_at(true, 300).as_str()), (299, "xx:05:00"));
        e.action = EventAction::TimeStretch { hourly: true, at: 0 };
        let back: Event = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert!(back.action == e.action && back.hourly);
        // Un événement d'avant cette version reste quotidien ; un objet relu a sa vitesse normale.
        let old: Event = serde_json::from_str(r#"{"id":1,"time":300}"#).unwrap();
        assert!(!old.hourly);
        let it: PlaylistItem = serde_json::from_str(&serde_json::to_string(&PlaylistItem { speed: 1.02, ..song(1, 5.0) }).unwrap()).unwrap();
        assert_eq!(it.speed, 1.0);
    }

    /// Cas réel (Mac, 25/12/2026) : à 3 %, une dernière chanson partait à 18:59:09 et débordait. C'est sa fin qu'il faut
    /// viser, et l'événement sans fichier ne compte pas.
    #[test]
    fn vise_la_fin_de_la_derniere_chanson() {
        let mut db = Database::default();
        (db.settings.stretch_fast, db.settings.stretch_slow, db.settings.events_enabled) = (3.0, 3.0, false);
        let it = |id, kind, end| PlaylistItem { kind, path: "a.mp3".into(), song_id: (kind == ItemKind::Song).then_some(id), ..song(id, end) };
        db.queue = vec![it(1, ItemKind::Song, 230.0), PlaylistItem { path: String::new(), ..it(2, ItemKind::File, 10.0) }, it(3, ItemKind::Song, 230.0), it(4, ItemKind::Song, 200.0), it(5, ItemKind::Song, 200.0)];
        let mut e = Engine::new();
        // Fins : 230, 460, 660, 860 s.
        e.stretch = Some(Goal { until: epoch() + 730.0, plan: None, checked: Instant::now(), queue_sig: 0, refused: vec![] });
        e.plan_stretch(&mut db, true);
        let p = e.stretch.as_ref().unwrap().plan.clone().unwrap();
        assert!(p.speed == 1.03 && p.songs == 4 && (p.miss - (860.0 / 1.03 - 730.0 - AFTER)).abs() < 0.1, "{p:?}");
        assert_eq!(db.queue.iter().map(|i| i.speed).collect::<Vec<_>>(), [1.03, 1.0, 1.03, 1.03, 1.03]);
    }

    /// « Remplacer aléatoire » prend la chanson qui tombe à l'heure, sans enfreindre les délais ; un nouvel essai
    /// donne la suivante. Sans time stretch, le tirage reste libre.
    #[test]
    fn remplacer_aleatoire_vise_l_heure() {
        let make = |stretch: bool| {
            let mut db = Database::default();
            (db.settings.events_enabled, db.settings.sequences_enabled, db.settings.playlists_enabled) = (false, false, false);
            let add = |db: &mut Database, id: u64, artist: &str, end: f64| {
                db.songs.push(Song { id, artist: artist.into(), title: format!("T{id}"), path: "a.mp3".into(), category: "Hits".into(), marks: Marks { end, ..Default::default() }, ..Default::default() })
            };
            (1..=4).for_each(|i| add(&mut db, i, &format!("A{i}"), 200.0));
            // 10 : durée idéale mais artiste trop proche ; 11 : la meilleure permise ; 12 : la suivante ; 40 et plus : loin.
            add(&mut db, 10, "A1", 260.0);
            add(&mut db, 11, "B", 258.0);
            add(&mut db, 12, "C", 252.0);
            (40..70).for_each(|i| add(&mut db, i, &format!("Z{i}"), 100.0 + (i - 40) as f64));
            db.queue = (1..=4).map(|i| PlaylistItem::from_song(db.song(i).unwrap(), 900 + i)).collect();
            let mut e = Engine::new();
            if stretch {
                // Fins : 200, 400, 600, 800 s. Il manque 60 s à la troisième.
                e.stretch = Some(Goal { until: epoch() + 660.0 - AFTER, plan: None, checked: Instant::now(), queue_sig: 0, refused: vec![] });
            }
            (db, e)
        };
        for _ in 0..20 {
            let (mut db, mut e) = make(true);
            e.replace_random(&mut db, 1).unwrap();
            assert_eq!(db.queue[1].song_id, Some(11));
            e.plan_stretch(&mut db, false);
            assert!(e.stretch.as_ref().unwrap().plan.as_ref().unwrap().miss.abs() < 0.1);
            e.replace_random(&mut db, 1).unwrap();
            assert_eq!(db.queue[1].song_id, Some(12));
        }
        // Le hasard part de l'horloge : sans pause, plusieurs tirages tombent sur le même instant.
        let free: std::collections::HashSet<_> = (0..40).map(|_| { std::thread::sleep(std::time::Duration::from_millis(1)); let (mut db, mut e) = make(false); e.replace_random(&mut db, 1); db.queue[1].song_id }).collect();
        assert!(free.len() > 5, "{free:?}");
    }

    /// La dernière chanson avant l'heure est changée pour la plus juste ; les autres, et une playlist qui tombe déjà
    /// juste, ne bougent pas.
    #[test]
    fn derniere_chanson_pour_finir_a_l_heure() {
        let mut db = Database::default();
        (db.settings.events_enabled, db.settings.sequences_enabled, db.settings.playlists_enabled) = (false, false, false);
        let mut add = |id: u64, end: f64| db.songs.push(Song { id, artist: format!("A{id}"), title: format!("T{id}"), path: "a.mp3".into(), category: "Hits".into(), marks: Marks { end, ..Default::default() }, ..Default::default() });
        (1..=4).for_each(|i| add(i, 200.0));
        add(20, 260.0);
        (40..60).for_each(|i| add(i, 100.0 + (i - 40) as f64));
        db.queue = (1..=4).map(|i| PlaylistItem::from_song(db.song(i).unwrap(), 900 + i)).collect();
        let mut e = Engine::new();
        let says = |e: &mut Engine, what: &str| {
            let got = std::mem::take(&mut e.requests).into_iter().find_map(|r| if let crate::engine::Request::Message(t) = r { Some(t) } else { None }).unwrap();
            assert!(got.contains(what), "{got}");
        };
        e.fit_last_song(&mut db);
        says(&mut e, "aucun time stretch");
        // Fins : 200, 400, 600, 800 s. À 3 %, ni la troisième ni la quatrième chanson ne peut finir à 660.
        e.stretch = Some(Goal { until: epoch() + 660.0 - AFTER, plan: None, checked: Instant::now(), queue_sig: 0, refused: vec![] });
        e.plan_stretch(&mut db, false);
        assert!(e.stretch.as_ref().unwrap().plan.as_ref().unwrap().miss.abs() > 1.0);
        assert_eq!(e.stretch.as_ref().unwrap().plan.as_ref().unwrap().upto, 4);
        let last = 2;
        e.fit_last_song(&mut db);
        says(&mut e, "remplacée par");
        assert!(e.stretch.as_ref().unwrap().plan.as_ref().unwrap().miss.abs() < 1.0);
        let ids: Vec<u64> = db.queue.iter().filter_map(|i| i.song_id).collect();
        assert!((0..4).all(|i| i == last || ids[i] == i as u64 + 1) && ids[last] != last as u64 + 1, "{ids:?}");
        e.fit_last_song(&mut db);
        says(&mut e, "déjà juste");
        assert_eq!(db.queue.iter().filter_map(|i| i.song_id).collect::<Vec<_>>(), ids);
        // Aucune ne ferait mieux : la chanson choisie reste.
        db.songs.retain(|s| ids.contains(&s.id));
        db.queue.truncate(last + 1);
        e.stretch.as_mut().unwrap().until += 50.0;
        e.plan_stretch(&mut db, false);
        e.fit_last_song(&mut db);
        says(&mut e, "reste");
        assert_eq!(db.queue[last].song_id, Some(ids[last]));
    }

    #[test]
    #[ignore = "mesure de durée"]
    fn remplacer_dans_une_grande_base() {
        let mut db = Database::default();
        (0..20_000).for_each(|i| db.songs.push(Song { id: i, artist: format!("A{i}"), title: format!("T{i}"), path: "a.mp3".into(), marks: Marks { end: 120.0 + (i % 2400) as f64 / 10.0, ..Default::default() }, ..Default::default() }));
        db.queue = (0..40).map(|i| PlaylistItem::from_song(&db.songs[i], 90_000 + i as u64)).collect();
        let mut e = Engine::new();
        e.stretch = Some(Goal { until: epoch() + 3300.0, plan: None, checked: Instant::now(), queue_sig: 0, refused: vec![] });
        let t = Instant::now();
        e.replace_random(&mut db, 3).unwrap();
        println!("DUREE {:?}", t.elapsed());
    }

    /// Avec du vrai son : la chanson en cours reste intacte, les suivantes sont ajustées, et la fin tombe à l'heure.
    #[test]
    fn la_chanson_finit_a_l_heure() {
        let dir = std::env::temp_dir().join(format!("rtone-stretch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("son.wav").to_string_lossy().into_owned();
        let spec = hound::WavSpec { channels: 2, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..RATE * 2 * 6).for_each(|i| w.write_sample(((i as f64 * 0.03).sin() * 8000.0) as i16).unwrap());
        w.finalize().unwrap();

        let (audio, mut mix) = crate::audio::Audio::offline(RATE);
        let mut db = Database::default();
        (db.settings.stretch_fast, db.settings.events_enabled) = (10.0, false);
        db.queue = (1..=5).map(|i| PlaylistItem { path: path.clone(), ..song(i, 3.0) }).collect();
        let mut e = Engine::new();
        e.mode = crate::engine::Mode::Automatic;
        let t0 = Instant::now();
        let tick = |e: &mut Engine, db: &mut Database, mix: &mut dyn Iterator<Item = f32>| {
            e.tick(db, &audio, &|_, _| 0.5);
            mix.take(RATE as usize / 25).for_each(drop);
            std::thread::sleep(Duration::from_millis(10));
        };
        tick(&mut e, &mut db, &mut mix);
        // Chanson 1 finie à 3 s ; 2 et 3 finiraient à 9 s : il faut 8,6 s, marge comprise.
        e.stretch = Some(Goal { until: epoch() + 8.3 - t0.elapsed().as_secs_f64(), plan: None, checked: t0, queue_sig: 0, refused: vec![] });
        let mut starts: Vec<(u64, f64, f64)> = vec![];
        while t0.elapsed().as_secs_f64() < 9.2 {
            tick(&mut e, &mut db, &mut mix);
            if let Some(d) = e.current().filter(|d| starts.last().map(|s| s.0) != Some(d.item.uid)) {
                starts.push((d.item.uid, t0.elapsed().as_secs_f64(), d.item.speed));
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
        println!("{starts:?}");
        assert_eq!(starts.iter().map(|s| s.0).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert!(starts[0].2 == 1.0 && starts[3].2 == 1.0);
        assert!((starts[1].2 - 1.071).abs() < 0.02 && (starts[2].2 - 1.071).abs() < 0.03);
        assert!((starts[3].1 - 8.6).abs() < 0.1, "{}", starts[3].1);
        assert!(e.stretch.is_none());
    }

    /// Extraits à écouter : STRETCH_IN = fichiers séparés par « | », STRETCH_OUT = dossier.
    #[test]
    #[ignore]
    fn extraits() {
        let out = std::env::var("STRETCH_OUT").unwrap();
        for f in std::env::var("STRETCH_IN").unwrap().split('|') {
            for pc in [0.0, 2.0, -2.0, 5.0, -5.0] {
                let mut src = crate::audio::decoder(f, false).unwrap();
                crate::audio::skip(&mut src, 45.0);
                let (ch, rate) = (src.channels(), src.sample_rate());
                let mut src: Samples = if pc == 0.0 { src } else { Box::new(Stretched::new(src, 1.0 + pc / 100.0)) };
                let t = std::time::Instant::now();
                let v: Vec<i16> = src.by_ref().take(30 * ch as usize * rate as usize).collect();
                println!("{f} {pc:+} % : 30 s calculées en {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
                let name = std::path::Path::new(f).file_stem().unwrap().to_string_lossy().into_owned();
                let label = if pc == 0.0 { "original".to_string() } else { format!("{pc:+} %") };
                let spec = hound::WavSpec { channels: ch, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
                let mut w = hound::WavWriter::create(format!("{out}/{name} ({label}).wav"), spec).unwrap();
                v.iter().for_each(|s| w.write_sample(*s).unwrap());
                w.finalize().unwrap();
            }
        }
    }
}
