//! Agenda / News : agendas et flashs d'informations. Chacun a ses infos (des voix, avec leurs dates), son intro, ce qui
//! passe entre deux infos et son outro. Dans une playlist, il tient sur une ligne, ouverte juste avant son passage.

use crate::lock::{self, Key};
use crate::app::{App, View};
use crate::automix::Points;
use crate::command::Command;
use crate::editors::{action, right, PropsState};
use crate::engine::{Engine, Request};
use crate::model::*;
pub use crate::story::Story;
use crate::story::{self, dates_form, state, when};
use crate::theme::*;
use crate::widgets::{self, col_widths, compact_menu, grid_row, header_row, menu_row, Cell, Icon, ROW_H};
use crate::windows::{days_label, Preview};
use chrono::{Duration, NaiveDateTime};
use egui::{vec2, RichText, Ui};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use std::time::Instant;

/// La ligne d'un agenda s'ouvre ce temps avant son passage : assez pour préparer les sons, assez tard pour une info
/// ajoutée à la dernière minute.
const AHEAD: i64 = 90;
/// Une date passée peut être en train d'être tapée : l'info n'est pas retirée tout de suite.
const TYPING: u64 = 120;

/// Un agenda ou un flash d'informations.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Bulletin {
    pub id: u64,
    pub name: String,
    pub stories: Vec<Story>,
    /// Intro, entre deux infos, outro. Son numéro est unique parmi les habillages.
    pub pack: AdPackaging,
}

/// D'où vient une ligne de l'antenne : l'agenda, le bloc qu'il forme, l'info (0 : habillage du bloc entier).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewsRef {
    pub news: u64,
    pub block: u64,
    pub story: u64,
    /// Son joué avant l'info `story`, pour la séparer de la précédente.
    #[serde(default)]
    pub gap: bool,
}

impl NewsRef {
    /// Du même bloc que cette ligne ?
    pub fn block_of(&self, i: &PlaylistItem) -> bool {
        i.news.is_some_and(|r| r.block == self.block)
    }
}

/// Ce qui a été mis dans la playlist pour chaque bloc : ses infos, et leur son à ce moment-là.
#[derive(Default)]
pub struct Told {
    known: HashMap<u64, HashSet<u64>>,
    sound: HashMap<(u64, u64), Sound>,
}

type Sound = (String, String, Marks, f64);

fn sound(s: &Story) -> Sound {
    (s.title.clone(), s.path.clone(), s.full_marks(), s.fade_out)
}

/// Sons d'infos absents du disque, revus toutes les cinq secondes.
static LOST: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn lost(path: &str) -> bool {
    LOST.lock().is_ok_and(|l| l.as_ref().is_some_and(|l| l.contains(path)))
}

impl Database {
    pub fn bulletin(&self, id: u64) -> Option<&Bulletin> {
        self.bulletins.iter().find(|b| b.id == id)
    }
    /// Reste-t-il quelque chose à dire à ce moment ?
    pub fn news_open(&self, id: u64, at: NaiveDateTime) -> bool {
        self.bulletin(id).is_some_and(|b| b.stories.iter().any(|s| s.open(at) && !lost(&s.path)))
    }
    /// Durée d'un passage, habillage compris.
    pub fn news_length(&self, id: u64, at: NaiveDateTime) -> f64 {
        let Some(b) = self.bulletin(id) else { return 0.0 };
        let open: Vec<f64> = b.stories.iter().filter(|s| s.open(at) && !lost(&s.path)).map(Story::length).collect();
        if open.is_empty() {
            return 0.0;
        }
        let sum = |l: &[PlaylistItem]| l.iter().filter(|i| i.kind != ItemKind::Bed && i.mix != MixMode::Superpose).map(|i| i.length().max(0.0)).sum::<f64>();
        open.iter().sum::<f64>() + sum(&b.pack.before) + sum(&b.pack.after) + sum(&b.pack.between) * (open.len() - 1) as f64
    }
    /// Ligne de playlist qui appelle cet agenda.
    pub fn news_row(&self, id: u64) -> Option<PlaylistItem> {
        let b = self.bulletin(id)?;
        let c = Command::News { id, name: b.name.clone(), secs: self.news_length(id, crate::ntp::now().naive_local()).round() as u32 };
        Some(PlaylistItem { kind: ItemKind::Command, title: c.label(), command: Some(c), ..Default::default() })
    }
    /// Nouvel agenda, au bout de la liste. Un nom déjà pris reçoit un numéro.
    pub fn add_bulletin(&mut self, name: &str) -> u64 {
        let taken = |n: &str| self.bulletins.iter().any(|b| crate::ads::same_name(&b.name, n));
        let name = (1..).map(|k| if k == 1 { name.to_string() } else { format!("{name} {k}") }).find(|n| !taken(n)).unwrap_or_default();
        let (id, pack) = (self.new_id(), self.new_id());
        self.bulletins.push(Bulletin { id, name, pack: AdPackaging { id: pack, ..Default::default() }, ..Default::default() });
        id
    }
    /// Le met à la place `place` de la playlist à l'antenne (`Engine::next_place`), s'il a quelque chose à dire.
    pub fn news_now(&mut self, id: u64, at: NaiveDateTime, place: usize) -> bool {
        let Some(mut it) = self.news_row(id).filter(|_| self.news_open(id, at)) else { return false };
        it.uid = self.new_id();
        self.queue.insert(place.min(self.queue.len()), it);
        true
    }
    /// Tous les habillages : celui des publicités par défaut, ceux qui ont un nom, et ceux des agendas.
    pub fn all_packs(&self) -> impl Iterator<Item = &AdPackaging> {
        std::iter::once(&self.ad_packaging).chain(&self.ad_packagings).chain(self.bulletins.iter().map(|b| &b.pack))
    }
    /// Retire les infos dont la date est passée, sauf celle de `keep`. Rend leurs noms.
    fn drop_old_stories(&mut self, at: NaiveDateTime, keep: Option<u64>) -> Vec<String> {
        let mut gone = vec![];
        for b in &mut self.bulletins {
            b.stories.retain(|s| {
                let out = s.over(at) && Some(s.id) != keep;
                if out {
                    gone.push(format!("{} ({})", s.title, b.name));
                }
                !out
            });
        }
        gone
    }
    /// Copie d'un agenda, ou d'une info vers un autre agenda.
    pub fn copy_bulletin(&mut self, id: u64) -> Option<u64> {
        let mut b = self.bulletin(id)?.clone();
        (b.id, b.pack.id) = (self.new_id(), self.new_id());
        b.name = tf!("{} (copie)", b.name);
        for s in &mut b.stories {
            s.id = self.new_id();
        }
        for i in b.pack.before.iter_mut().chain(&mut b.pack.between).chain(&mut b.pack.after) {
            i.uid = self.new_id();
        }
        let new = b.id;
        let at = self.bulletins.iter().position(|x| x.id == id).map_or(self.bulletins.len(), |i| i + 1);
        self.bulletins.insert(at, b);
        Some(new)
    }
}

/// Lignes d'habillage de toutes les listes, à modifier. Séparé de `Database` : les playlists changent souvent en même temps.
pub fn pack_items<'a>(default: &'a mut AdPackaging, named: &'a mut [AdPackaging], news: &'a mut [Bulletin]) -> impl Iterator<Item = &'a mut PlaylistItem> {
    std::iter::once(default).chain(named).chain(news.iter_mut().map(|b| &mut b.pack)).flat_map(|p| p.before.iter_mut().chain(&mut p.between).chain(&mut p.after))
}

/// Un agenda ne s'appelle pas lui-même, ni un autre : il tournerait sans fin.
pub(crate) fn calls_news(i: &PlaylistItem) -> bool {
    i.commands().iter().any(|c| matches!(c.inner(), Command::News { .. }))
}

/// Habillage prêt à passer : ses jingles aléatoires sont tirés au sort.
fn dress(db: &Database, rng: &mut Rng, items: &[PlaylistItem]) -> Vec<PlaylistItem> {
    let items: Vec<PlaylistItem> = items.iter().filter(|i| !calls_news(i)).cloned().collect();
    let now = crate::ntp::now().timestamp();
    let played = crate::engine::plays_on_air(db, now + crate::engine::air_length(&items));
    crate::engine::resolve_items(db, rng, items, now, played, false)
}

impl Engine {
    /// Ce que l'agenda met à l'antenne à ce moment. Vide : rien à dire.
    pub fn news_items(&mut self, db: &mut Database, id: u64, at: NaiveDateTime) -> Vec<PlaylistItem> {
        let Some(b) = db.bulletin(id).cloned() else { return vec![] };
        let mut open: Vec<&Story> = b.stories.iter().filter(|s| s.open(at)).filter(|s| {
            let there = crate::engine::file_present(&s.path, &mut u32::MAX.clone());
            if !there {
                crate::logger::log("ERROR", &format!("Agenda / News « {} » : fichier introuvable pour « {} » ({})", b.name, s.title, s.path));
            }
            there
        }).collect();
        if open.is_empty() {
            return vec![];
        }
        story::shuffle(&mut open, |n| self.rng.range(n));
        let block = db.new_id();
        let mut out: Vec<PlaylistItem> = vec![];
        let add = |db: &mut Database, out: &mut Vec<PlaylistItem>, items: Vec<PlaylistItem>, story: u64, gap: bool| {
            for mut it in items {
                it.uid = if out.is_empty() { block } else { db.new_id() };
                it.news = Some(NewsRef { news: id, block, story, gap });
                out.push(it);
            }
        };
        self.news_told.known.insert(block, open.iter().map(|s| s.id).collect());
        self.news_told.sound.extend(open.iter().map(|s| ((block, s.id), sound(s))));
        let items = dress(db, &mut self.rng, &b.pack.before);
        add(db, &mut out, items, 0, false);
        for (n, s) in open.iter().enumerate() {
            if n > 0 {
                let items = dress(db, &mut self.rng, &b.pack.between);
                add(db, &mut out, items, s.id, true);
            }
            add(db, &mut out, vec![s.item(&b.name)], s.id, false);
        }
        let items = dress(db, &mut self.rng, &b.pack.after);
        add(db, &mut out, items, 0, false);
        crate::logger::log("NEWS", &format!("« {} » : {} info(s) — {}", b.name, open.len(), open.iter().map(|s| s.title.as_str()).collect::<Vec<_>>().join(", ")));
        out
    }

    pub(crate) fn no_news(&mut self, db: &Database, id: u64, name: &str) {
        let t = if db.bulletin(id).is_some() { tf!("Agenda / News « {} » : aucune info à diffuser en ce moment", name) } else { tf!("Agenda / News « {} » : il n'existe plus", name) };
        crate::logger::log("NEWS", &t);
        self.requests.push(Request::Message(t));
    }

    /// En manuel, tout l'agenda s'enchaîne, comme un bloc de publicité.
    fn chain_news(&mut self, items: &[PlaylistItem], to: Option<u64>) -> Option<u64> {
        let key = to.or(items.first().map(|i| i.uid))?;
        self.chain.extend(items.iter().map(|i| (i.uid, key)));
        Some(key)
    }

    /// L'action « Agenda / News » s'exécute : son contenu vient à la suite, à `here`.
    pub(crate) fn play_news(&mut self, db: &mut Database, id: u64, name: &str, here: &mut usize) {
        let items = self.news_items(db, id, crate::ntp::now().naive_local());
        if items.is_empty() {
            return self.no_news(db, id, name);
        }
        let at = (*here).min(db.queue.len());
        let key = self.chain_news(&items, None);
        if at == 0 && self.mode == crate::engine::Mode::Manual {
            self.chain_on = key;
        }
        *here = at + items.len();
        db.queue.splice(at..at, items);
    }

    /// Chaque seconde : ouvre les agendas qui vont passer, et retire de ceux déjà ouverts ce qui n'est plus d'actualité.
    pub(crate) fn news_tick(&mut self, db: &mut Database) {
        if self.news_at.is_some_and(|t| t.elapsed().as_millis() < 1000) {
            return;
        }
        self.news_at = Some(Instant::now());
        self.news_sweep(db, crate::ntp::now().naive_local());
    }

    fn news_sweep(&mut self, db: &mut Database, now: NaiveDateTime) {
        self.drop_stale(db, now);
        self.follow_news(db, now);
        let mut i = 0;
        while i < db.queue.len() {
            let Some(Command::News { id, name, .. }) = db.queue[i].command.clone() else {
                i += 1;
                continue;
            };
            let at = self.picker.times.get(&db.queue[i].uid).map(|t| t.0.max(now));
            // Nom et durée suivent les changements.
            if let Some(b) = db.bulletin(id) {
                let c = Command::News { id, name: b.name.clone(), secs: db.news_length(id, at.unwrap_or(now)).round() as u32 };
                let it = &mut db.queue[i];
                if it.command.as_ref() != Some(&c) {
                    if it.command.as_ref().is_some_and(|o| o.label() == it.title) {
                        it.title = c.label();
                    }
                    it.command = Some(c);
                }
            }
            let row = &db.queue[i];
            let plain = row.on_start.is_empty() && row.on_end.is_empty() && row.skip_if == SkipIf::default();
            let Some(at) = at.filter(|t| plain && (*t - now).num_seconds() <= AHEAD) else {
                i += 1;
                continue;
            };
            let uid = row.uid;
            let mut items = self.news_items(db, id, at);
            let Some(first) = items.first_mut() else {
                self.no_news(db, id, &name);
                db.queue.remove(i);
                continue;
            };
            // Le premier objet garde le numéro de la ligne : un lancement forcé le retrouve.
            first.uid = uid;
            items.iter_mut().for_each(|x| x.event = db.queue[i].event);
            let key = self.chain.get(&uid).copied();
            self.chain_news(&items, key);
            let n = items.len();
            db.queue.splice(i..=i, items);
            i += n;
        }
    }

    /// Moment où passera ce qui reste d'un bloc.
    fn block_time(&self, db: &Database, block: u64, now: NaiveDateTime) -> NaiveDateTime {
        let mine = db.queue.iter().filter(|i| i.news.is_some_and(|r| r.block == block));
        mine.filter_map(|i| self.picker.times.get(&i.uid)).map(|t| t.0).min().map_or(now, |t| t.max(now))
    }

    /// Ce qui change dans un agenda déjà ouvert se voit jusqu'au dernier moment : autre son, autres points, info ajoutée.
    fn follow_news(&mut self, db: &mut Database, now: NaiveDateTime) {
        let mut blocks: Vec<(u64, u64)> = vec![];
        for r in db.queue.iter().filter_map(|i| i.news) {
            if !blocks.contains(&(r.block, r.news)) {
                blocks.push((r.block, r.news));
            }
        }
        self.news_told.known.retain(|k, _| blocks.iter().any(|b| b.0 == *k));
        self.news_told.sound.retain(|k, _| blocks.iter().any(|b| b.0 == k.0));
        for (block, news) in blocks {
            let Some(b) = db.bulletin(news).cloned() else { continue };
            for it in db.queue.iter_mut() {
                let Some(r) = it.news.filter(|r| r.block == block && r.story != 0 && !r.gap) else { continue };
                let Some(s) = b.stories.iter().find(|s| s.id == r.story) else { continue };
                let new = sound(s);
                // Des points réglés sur la ligne elle-même restent tant que l'info ne change pas.
                let old = self.news_told.sound.entry((block, s.id)).or_insert_with(|| new.clone());
                if *old == new || (s.path != it.path && !crate::engine::file_present(&s.path, &mut u32::MAX.clone())) {
                    continue;
                }
                *old = new;
                if s.path != it.path {
                    (it.lufs, it.peak) = (None, None);
                }
                let s = s.item(&b.name);
                (it.title, it.path, it.marks, it.fade_out, it.points) = (s.title, s.path, s.marks, s.fade_out, s.points);
            }
            let at = self.block_time(db, block, now);
            let known = self.news_told.known.entry(block).or_insert_with(|| b.stories.iter().filter(|s| s.open(at)).map(|s| s.id).collect());
            let new: Vec<&Story> = b.stories.iter().filter(|s| s.open(at) && !known.contains(&s.id)).collect();
            for s in new {
                if self.add_late_story(db, &b, block, s) {
                    self.news_told.known.entry(block).or_default().insert(s.id);
                    self.news_told.sound.insert((block, s.id), sound(s));
                }
            }
        }
    }

    /// Met une info arrivée après coup à sa place dans le bloc. Faux : pas maintenant.
    fn add_late_story(&mut self, db: &mut Database, b: &Bulletin, block: u64, s: &Story) -> bool {
        let rank = |id: u64| b.stories.iter().position(|x| x.id == id).unwrap_or(usize::MAX);
        let on_air = self.current().and_then(|d| d.item.news).filter(|r| r.block == block);
        let begun = on_air.is_some_and(|r| r.story != 0);
        let rows: Vec<(usize, NewsRef)> = db.queue.iter().enumerate().filter_map(|(i, x)| Some((i, x.news.filter(|r| r.block == block)?))).collect();
        let told: Vec<(usize, u64)> = rows.iter().filter(|(_, r)| r.story != 0 && !r.gap).map(|(i, r)| (*i, r.story)).collect();
        // Il ne reste que l'outro, déjà commencée : trop tard pour ce passage.
        let Some(first) = rows.first().filter(|_| begun || !told.is_empty()) else { return true };
        if !crate::engine::file_present(&s.path, &mut u32::MAX.clone()) {
            return false;
        }
        let gap = |r: Option<NewsRef>, story: u64| r.is_some_and(|r| r.gap && r.story == story);
        let before = told.iter().rev().find(|t| rank(t.1) < rank(s.id)).or(told.first().filter(|t| begun && gap(on_air, t.1)));
        // Séparée de la précédente, ou, si elle ouvre le bloc, de la suivante.
        let (at, lead) = match (before, told.first()) {
            (Some(t), _) => (t.0 + 1, false),
            (None, Some(t)) if !begun => (t.0, true),
            _ => (first.0, false),
        };
        if at == 0 && self.transition_near() {
            return false;
        }
        let heir = told.first().filter(|_| lead).map_or(s.id, |t| t.1);
        let gaps: Vec<PlaylistItem> = dress(db, &mut self.rng, &b.pack.between).into_iter().map(|i| PlaylistItem { news: Some(NewsRef { news: b.id, block, story: heir, gap: true }), ..i }).collect();
        let me = PlaylistItem { news: Some(NewsRef { news: b.id, block, story: s.id, gap: false }), ..s.item(&b.name) };
        let mut new = if lead { [vec![me], gaps].concat() } else { [gaps, vec![me]].concat() };
        let (event, key) = (db.queue[first.0].event, rows.iter().find_map(|(i, _)| self.chain.get(&db.queue[*i].uid).copied()));
        for i in &mut new {
            (i.uid, i.event) = (db.new_id(), event);
        }
        if lead && at == first.0 {
            // Le premier objet garde le numéro qu'un lancement forcé cherche.
            std::mem::swap(&mut new[0].uid, &mut db.queue[at].uid);
        }
        if let Some(k) = key {
            self.chain.extend(new.iter().map(|i| (i.uid, k)).chain([(db.queue[at.min(db.queue.len() - 1)].uid, k)].into_iter().filter(|_| lead)));
        }
        crate::logger::log("NEWS", &format!("« {} » : « {} » ajoutée avant le passage", b.name, s.title));
        db.queue.splice(at..at, new);
        true
    }

    /// Une info périmée, supprimée ou désactivée depuis quitte la playlist, avec le son qui la séparait des autres.
    fn drop_stale(&mut self, db: &mut Database, now: NaiveDateTime) {
        let refs = |q: &[PlaylistItem]| q.iter().any(|i| i.news.is_some());
        if !refs(&db.queue) {
            return;
        }
        let mut at: HashMap<u64, NaiveDateTime> = HashMap::new();
        for r in db.queue.iter().filter_map(|i| i.news) {
            at.entry(r.block).or_insert_with(|| self.block_time(db, r.block, now));
        }
        // Encore d'actualité au moment où le bloc passera : sa date, son heure et son jour.
        let good = |db: &Database, r: &NewsRef| r.story == 0 || db.bulletin(r.news).is_some_and(|b| b.stories.iter().any(|s| s.id == r.story && s.open(at[&r.block])));
        let bad: HashSet<(u64, u64)> = db.queue.iter().filter_map(|i| i.news).filter(|r| !good(db, r)).map(|r| (r.block, r.story)).collect();
        if bad.is_empty() {
            return;
        }
        for (block, story) in &bad {
            // Remise à temps, elle pourra revenir.
            self.news_told.known.get_mut(block).map(|k| k.remove(story));
        }
        db.queue.retain(|i| i.news.is_none_or(|r| !bad.contains(&(r.block, r.story))));
        let on_air = self.current().and_then(|d| d.item.news);
        for block in bad.iter().map(|b| b.0).collect::<HashSet<_>>() {
            let mine = |i: &PlaylistItem| i.news.is_some_and(|r| r.block == block);
            // Une info du bloc est-elle déjà passée ?
            let begun = on_air.is_some_and(|r| r.block == block && r.story != 0);
            match db.queue.iter().filter(|i| mine(i)).filter_map(|i| i.news).find(|r| r.story != 0) {
                // Plus d'info avant celle-ci : rien à séparer.
                Some(first) if !begun => db.queue.retain(|i| i.news.is_none_or(|r| !(r.block == block && r.gap && r.story == first.story))),
                None if !begun => db.queue.retain(|i| !mine(i)),
                _ => {}
            }
        }
    }
}

// ---------------------------------------------------------------- écran

#[derive(Default)]
pub struct Win {
    /// Agenda ouvert.
    pub sel: Option<u64>,
    /// Info ouverte.
    pub story: Option<u64>,
    /// Onglet « Intro, entre, outro ».
    pub dress: bool,
    pub search: String,
    preview: Preview,
    /// Agenda dont la suppression attend une confirmation.
    ask: Option<u64>,
    /// Info dont une date vient de changer.
    typed: Option<(u64, Instant)>,
    /// Calcul des points d'un son, en arrière-plan.
    job: Option<(String, Receiver<(f64, f64, f64)>)>,
    looked: Option<Instant>,
    missing: HashSet<String>,
    files: Option<Receiver<HashSet<String>>>,
}

impl Win {
    /// L'écoute s'arrête quand on quitte la rubrique.
    pub fn leave(&mut self) {
        self.preview.stop();
    }
}

impl App {
    /// Points des nouvelles voix, et retrait des infos dont la date est passée.
    pub fn news_tick(&mut self) {
        let w = &mut self.w.news;
        if let Some((path, rx)) = &w.job {
            match rx.try_recv() {
                Ok((start, end, len)) => {
                    let at = path.clone();
                    for s in self.db.bulletins.iter_mut().flat_map(|b| &mut b.stories).filter(|s| s.path == at && s.points == Points::Todo) {
                        s.duration = len;
                        s.marks = Marks { start, end, ..Default::default() };
                        s.points = Points::Done;
                    }
                    w.job = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => w.job = None,
            }
        }
        if let Some(f) = crate::reply::take(&mut w.files) {
            if let Ok(mut l) = LOST.lock() {
                *l = Some(f.clone());
            }
            w.missing = f;
        }
        if self.screenshot.is_some() || w.looked.is_some_and(|t| t.elapsed().as_secs() < 5) {
            return;
        }
        w.looked = Some(Instant::now());
        if self.db.bulletins.is_empty() {
            return;
        }
        if w.job.is_none() {
            // Un fichier absent se mesurera quand il reviendra.
            let todo = self.db.bulletins.iter().flat_map(|b| &b.stories).find(|s| s.points == Points::Todo && !s.path.is_empty() && !w.missing.contains(&s.path));
            if let Some((path, dur)) = todo.map(|s| (s.path.clone(), s.duration)) {
                let (tx, rx) = std::sync::mpsc::channel();
                let p = path.clone();
                std::thread::spawn(move || {
                    let p = if std::path::Path::new(&p).is_file() { Some(p) } else { crate::audio::find_moved(&p) };
                    if let Some(p) = p {
                        let _ = tx.send(crate::recorder::voice_points(&p, dur));
                    }
                });
                w.job = Some((path, rx));
            }
        }
        if w.files.is_none() {
            let all: HashSet<String> = self.db.bulletins.iter().flat_map(|b| &b.stories).map(|s| s.path.clone()).filter(|p| !p.is_empty()).collect();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || tx.send(all.into_iter().filter(|p| !crate::files::present(p, &mut u32::MAX.clone())).collect()));
            w.files = Some(rx);
        }
        let typing = w.typed.filter(|(_, t)| self.view == View::News && t.elapsed().as_secs() < TYPING).map(|t| t.0);
        let gone = self.db.drop_old_stories(crate::ntp::now().naive_local(), typing);
        if !gone.is_empty() {
            for g in &gone {
                crate::logger::log("NEWS", &format!("Info retirée, sa date est passée : {g}"));
            }
            self.status = tf!("Agenda / News : {} info(s) retirée(s), date passée", gone.len());
            self.save();
        }
    }

    /// L'habillage ouvert est-il celui d'un agenda ?
    pub(crate) fn dresses_news(&self) -> bool {
        self.w.spot.sel_packaging.is_some_and(|id| self.db.bulletins.iter().any(|b| b.pack.id == id))
    }

    pub(crate) fn news_window(&mut self, ctx: &egui::Context) {
        let Some((at, to_editor)) = self.w.pick_news else { return };
        let (mut open, mut cancel, mut chosen) = (true, false, None);
        let now = crate::ntp::now().naive_local();
        crate::dialog::dialog(self.put_title(t!("Insérer un agenda ou un flash info")), vec2(480.0, 440.0)).id(egui::Id::new("pick_news_dlg")).open(&mut open).show(ctx, |ui| {
            ui.set_width(448.0);
            hint(ui, t!("Il tient sur une seule ligne. Son contenu est choisi juste avant son passage, d'après les dates et les jours de chaque info."));
            ui.add_space(6.0);
            egui::ScrollArea::vertical().id_salt("pick_news_scroll").max_height(300.0).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                if self.db.bulletins.is_empty() {
                    note(ui, t!("Aucun agenda ni flash info. Créez-en un dans la rubrique « Agenda / News »."));
                }
                for b in &self.db.bulletins {
                    let n = b.stories.iter().filter(|s| s.open(now)).count();
                    let len = dur(self.db.news_length(b.id, now));
                    if widgets::list_row(ui, ui.id().with(("pnews", b.id)), false, Some(widgets::tinted(Icon::News)), ("", &b.name), &tf!("{n} sur {} en ce moment", b.stories.len()), &len).clicked() {
                        chosen = Some(b.id);
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| right(ui, |ui| cancel = btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 32.0), true).clicked()));
        });
        if let Some(it) = chosen.and_then(|id| self.db.news_row(id)) {
            self.status = tf!("{} : inséré", it.title);
            self.put_item(at, to_editor, it);
        }
        if cancel || !open || chosen.is_some() {
            self.w.pick_news = None;
        }
    }

    /// Permission de changer une info : celle de son agenda, ou celle qu'on vient d'ajouter ici.
    pub(crate) fn story_key(&self, story: u64) -> Key {
        let home = self.db.bulletins.iter().find(|b| b.stories.iter().any(|s| s.id == story)).map_or(0, |b| b.id);
        self.can_on(story, |l| l.news).edit.or(self.can_on(home, |l| l.news).edit)
    }

    /// Voix enregistrée depuis la rubrique : une nouvelle info, ou le nouveau son d'une info.
    pub(crate) fn keep_news_take(&mut self, (news, story): (u64, Option<u64>), voice: &PlaylistItem) {
        let can = self.can_on(news, |l| l.news);
        if !self.lock_says(story.map_or(can.add.or(can.edit), |s| self.story_key(s))) {
            return;
        }
        let id = self.db.new_id();
        self.note_made(id);
        let Some(b) = self.db.bulletins.iter_mut().find(|b| b.id == news) else { return };
        let i = match story.and_then(|s| b.stories.iter().position(|x| x.id == s)) {
            Some(i) => i,
            None => {
                b.stories.push(new_story(id));
                b.stories.len() - 1
            }
        };
        let s = &mut b.stories[i];
        s.set_file(voice.path.clone());
        (s.marks, s.points) = (Marks { start: voice.marks.start, end: voice.marks.end, ..Default::default() }, Points::Done);
        if s.title.is_empty() {
            s.title = tf!("Info {}", i + 1);
        }
        self.w.news.story = Some(s.id);
        self.w.news.search.clear();
        self.status = t!("Voix ajoutée : donnez-lui un nom et ses dates").into();
        self.save();
    }

    pub fn news_view(&mut self, ui: &mut Ui) {
        let mut st = std::mem::take(&mut self.w.news);
        if !st.sel.is_some_and(|id| self.db.bulletin(id).is_some()) {
            st.sel = self.db.bulletins.first().map(|b| b.id);
        }
        ui.horizontal(|ui| {
            title(ui, t!("Agenda / News"));
            right(ui, |ui| {
                if field(ui, &mut st.search, 220.0, t!("Rechercher..."), false).changed() {
                    self.news_searched(&mut st);
                }
            });
        });
        ui.add_space(2.0);
        let area = ui.available_rect_before_wrap();
        let left_w = if area.width() > 1150.0 { 260.0 } else { 200.0 };
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("news_list").max_rect(area.with_max_x(area.left() + left_w)), |ui| self.news_list(ui, &mut st));
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("news_main").max_rect(area.with_min_x(area.left() + left_w + 14.0)), |ui| match st.sel {
            Some(id) => self.news_edit(ui, &mut st, id),
            None => note(ui, t!("Créez un agenda ou un flash info, puis ajoutez-lui des infos : chacune a son nom, son enregistrement et ses dates. À l'antenne, seules les infos du moment passent.")),
        });
        self.w.news = st;
    }

    /// La recherche a changé : l'agenda et l'info ouverts restent s'ils conviennent, sinon les premiers trouvés s'ouvrent.
    fn news_searched(&self, st: &mut Win) {
        let q = story::query(&st.search);
        let found = |b: &Bulletin| story::search(&q, &b.name, b.stories.iter());
        let here = st.sel.and_then(|id| self.db.bulletin(id)).filter(|b| found(b).is_some());
        let Some(b) = here.or(self.db.bulletins.iter().find(|b| found(b).is_some())) else {
            st.story = None;
            return st.preview.stop();
        };
        let kept = st.story.filter(|id| found(b).is_some_and(|l| l.iter().any(|i| b.stories[*i].id == *id)));
        if st.sel != Some(b.id) {
            st.ask = None;
        }
        if kept.is_none() {
            st.preview.stop();
        }
        (st.sel, st.story) = (Some(b.id), kept);
    }

    fn news_list(&mut self, ui: &mut Ui, st: &mut Win) {
        let w = ui.available_width();
        for (label, name) in [(t!("Nouveau flash info"), t!("Flash info")), (t!("Nouvel agenda"), t!("Agenda"))] {
            if btn(ui, Look::Primary, &format!("{G_PLUS}  {label}"), vec2(w, 32.0), self.can(|l| l.news).add).clicked() {
                let id = self.db.add_bulletin(name);
                self.note_made(id);
                (st.sel, st.story, st.dress) = (Some(id), None, false);
                st.search.clear();
            }
        }
        ui.add_space(4.0);
        let now = crate::ntp::now().naive_local();
        egui::ScrollArea::vertical().id_salt("news_scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let q = story::query(&st.search);
            let found: Vec<&Bulletin> = self.db.bulletins.iter().filter(|b| story::search(&q, &b.name, b.stories.iter()).is_some()).collect();
            if found.is_empty() && !q.is_empty() {
                note(ui, t!("Aucun résultat."));
            }
            for b in found {
                let n = b.stories.iter().filter(|s| s.open(now)).count();
                let sub = tf!("{n} sur {} en ce moment", b.stories.len());
                if widgets::list_row(ui, ui.id().with(("news", b.id)), st.sel == Some(b.id), Some(widgets::tinted(Icon::News)), ("", &b.name), &sub, &dur(self.db.news_length(b.id, now))).clicked() && st.sel != Some(b.id) {
                    (st.sel, st.story, st.ask) = (Some(b.id), None, None);
                    st.preview.stop();
                }
            }
        });
    }

    fn news_edit(&mut self, ui: &mut Ui, st: &mut Win, id: u64) {
        let can = self.can_on(id, |l| l.news);
        ui.horizontal_wrapped(|ui| {
            if let Some(b) = self.db.bulletins.iter_mut().find(|b| b.id == id) {
                lock::gate(ui, can.edit, |ui| field(ui, &mut b.name, 230.0, t!("Nom"), false));
            }
            let ready = !self.engine.block && self.db.news_open(id, crate::ntp::now().naive_local());
            if btn(ui, Look::Neutral, &tf!("{G_BROADCAST}  Insérer maintenant"), vec2(0.0, 34.0), ready).on_hover_text(t!("Le place en tête de la playlist à l'antenne")).clicked() {
                let place = self.engine.next_place(&self.db.queue);
                if self.db.news_now(id, crate::ntp::now().naive_local(), place) {
                    self.status = tf!("{} : inséré", self.db.bulletin(id).map_or("", |b| &b.name));
                }
            }
            if btn(ui, Look::Ghost, &tf!("{G_COPY}  Dupliquer"), vec2(0.0, 34.0), can.add).clicked() {
                if let Some(new) = self.db.copy_bulletin(id) {
                    (st.sel, st.story) = (Some(new), None);
                    self.note_made(new);
                }
            }
            if st.ask == Some(id) {
                if action(ui, Look::Danger, G_TRASH, t!("Supprimer avec ses infos"), can.delete) {
                    self.db.bulletins.retain(|b| b.id != id);
                    (st.sel, st.story, st.ask) = (None, None, None);
                    st.preview.stop();
                }
                if btn(ui, Look::Ghost, t!("Garder"), vec2(0.0, 34.0), true).clicked() {
                    st.ask = None;
                }
            } else if action(ui, Look::Ghost, G_TRASH, t!("Supprimer"), can.delete) {
                st.ask = Some(id);
            }
        });
        let Some(b) = self.db.bulletin(id) else { return };
        let (pack, n) = (b.pack.id, b.stories.len());
        segmented(ui, &[(false, &*tf!("Infos ({n})")), (true, t!("Intro, entre les infos, outro"))], &mut st.dress, 420.0, 2);
        ui.add_space(4.0);
        if st.dress {
            self.w.spot.sel_packaging = Some(pack);
            let texts = [
                (0, t!("Intro"), t!("Joué avant la première info. Un fond sonore placé ici continue sous les voix.")),
                (1, t!("Entre chaque info"), t!("Jingle, virgule ou effet sonore joué entre deux infos.")),
                (2, t!("Outro"), t!("Joué après la dernière info.")),
            ];
            self.packaging_sections(ui, Some(pack), texts);
        } else {
            self.news_stories(ui, st, id);
        }
    }

    fn add_story_files(&mut self, st: &mut Win, id: u64, files: Vec<std::path::PathBuf>) {
        for f in files {
            let mut s = new_story(self.db.new_id());
            s.title = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            s.set_file(f.to_string_lossy().to_string());
            self.note_made(s.id);
            st.story = Some(s.id);
            st.looked = None;
            st.search.clear();
            if let Some(b) = self.db.bulletins.iter_mut().find(|b| b.id == id) {
                b.stories.push(s);
            }
        }
    }

    fn news_stories(&mut self, ui: &mut Ui, st: &mut Win, id: u64) {
        let mut record = None;
        let area = ui.available_rect_before_wrap();
        let can = self.can_on(id, |l| l.news);
        // Une info s'ajoute avec « ajouter » ou « éditer », et se retire avec « supprimer » ou « éditer ».
        let (put, take) = (can.add.or(can.edit), can.delete.or(can.edit));
        let made: std::collections::HashSet<u64> = if can.add.0 { self.made_here.clone() } else { Default::default() };
        ui.horizontal_wrapped(|ui| {
            let go = action(ui, Look::Primary, G_PLUS, t!("Ajouter des fichiers"), put);
            if let Some(files) = crate::pick::audio(("stories", id)).files(go) {
                self.add_story_files(st, id, files);
            }
            if action(ui, Look::Neutral, G_RECORD, t!("Enregistrer une voix"), put) {
                record = Some(None);
            }
        });
        let now = crate::ntp::now().naive_local();
        let others: Vec<(u64, String)> = self.db.bulletins.iter().filter(|b| b.id != id).map(|b| (b.id, b.name.clone())).collect();
        let (mut step, mut drop, mut copy, mut mix) = (None, None, None, None);
        let Some(b) = self.db.bulletins.iter_mut().find(|b| b.id == id) else { return };
        if !st.story.is_some_and(|s| b.stories.iter().any(|x| x.id == s)) {
            st.story = None;
        }
        let mut seen = story::search(&story::query(&st.search), &b.name, b.stories.iter()).unwrap_or_default();
        if st.story.is_none() {
            st.story = seen.first().map(|i| b.stories[*i].id);
        }
        // L'info ouverte reste dans la liste, même si son nouveau nom ne convient plus à la recherche.
        if let Some(i) = b.stories.iter().position(|s| Some(s.id) == st.story).filter(|i| !seen.contains(i)) {
            seen.push(i);
            seen.sort_unstable();
        }
        // L'ordre ne se change que si toutes les infos sont montrées.
        let whole = seen.len() == b.stories.len();
        let monitor = &self.monitor;
        let list_top = ui.cursor().top();
        let side = (area.width() * 0.44).clamp(300.0, 400.0);
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("stories").max_rect(area.with_max_x(area.right() - side - 12.0).with_min_y(list_top)), |ui| {
            if b.stories.is_empty() {
                note(ui, t!("Aucune info. Ajoutez un fichier audio ou enregistrez une voix."));
                return;
            }
            if seen.is_empty() {
                note(ui, t!("Aucun résultat."));
                return;
            }
            let wide = ui.available_width() > 520.0;
            // À l'étroit, les dates se lisent dans le panneau de droite.
            let d = if wide { 118.0 } else { 0.01 };
            let widths = col_widths(&[30.0, -1.0, 104.0, d, d, 52.0], ui.available_width() - 14.0);
            let (du, au) = if wide { (t!("^Du"), t!("^Au")) } else { ("", "") };
            header_row(ui, &["", t!("Nom"), t!("^État"), du, au, t!("^Durée")], &widths, None);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            egui::ScrollArea::vertical().id_salt("stories").auto_shrink([false, false]).show_rows(ui, ROW_H, seen.len(), |ui, range| {
                for &i in &seen[range] {
                    let s = &b.stories[i];
                    let (word, color) = state(s, now, st.missing.contains(&s.path));
                    let dates = if wide { [when(&s.from_date, s.from_time, 0), when(&s.to_date, s.to_time, 86_340)] } else { Default::default() };
                    let [from, to] = dates;
                    let cells = [
                        if s.shuffle { Cell::icon(widgets::tinted(Icon::Shuffle)) } else { Cell::num((i + 1).to_string()).fg(MUTED()) },
                        Cell::new(if s.every_day() { s.title.clone() } else { format!("{}  ·  {}", s.title, days_label(&s.days)) }).bold().fg(if s.enabled { TEXT() } else { FAINT() }),
                        Cell::new(word).fg(color).center(),
                        Cell::num(from).center(),
                        Cell::num(to).center(),
                        Cell::num(dur(s.length())).center(),
                    ];
                    let resp = grid_row(ui, &cells, &widths, st.story == Some(s.id), ui.id().with(("story", s.id)));
                    if resp.clicked() || resp.secondary_clicked() {
                        if st.story != Some(s.id) {
                            st.preview.stop();
                        }
                        st.story = Some(s.id);
                    }
                    resp.context_menu(|ui| {
                        compact_menu(ui, 230.0);
                        if menu_row(ui, (G_UP, TEXT()), t!("Monter"), can.edit.when(whole && i > 0)) {
                            step = Some((i, i.wrapping_sub(1)));
                            ui.close_menu();
                        }
                        if menu_row(ui, (G_DOWN, TEXT()), t!("Descendre"), can.edit.when(whole && i + 1 < b.stories.len())) {
                            step = Some((i, i + 1));
                            ui.close_menu();
                        }
                        for (to, name) in &others {
                            if menu_row(ui, (G_COPY, TEXT()), &tf!("Copier dans « {name} »"), put) {
                                copy = Some((s.id, *to));
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        if menu_row(ui, (G_TRASH, BAD()), t!("Retirer"), take.or(Key(made.contains(&s.id)))) {
                            drop = Some(s.id);
                            ui.close_menu();
                        }
                    });
                }
            });
        });
        let panel = area.with_min_x(area.right() - side);
        ui.painter().rect_filled(panel, 10.0, PANEL());
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("story_edit").max_rect(panel.shrink(14.0)), |ui| {
            egui::ScrollArea::vertical().id_salt("story_edit").auto_shrink([false, false]).show(ui, |ui| {
                let w = side - 40.0;
                ui.set_max_width(w);
                let len = b.stories.len();
                let Some((i, s)) = b.stories.iter_mut().enumerate().find(|(_, s)| Some(s.id) == st.story) else {
                    note(ui, t!("Choisissez une info dans la liste pour la modifier."));
                    return;
                };
                let own = Key(made.contains(&s.id));
                let key = can.edit.or(own);
                ui.push_id(s.id, |ui| {
                    lock::sheet(ui, key, |ui| {
                        form(ui, t!("Nom de l'info ou de l'événement"), |ui| field(ui, &mut s.title, w, t!("Ex : Marché de Noël"), false));
                        check(ui, &mut s.enabled, t!("Active"));
                        story::shuffle_edit(ui, s);
                    });
                    form(ui, t!("Enregistrement"), |ui| {
                        ui.add(egui::Label::new(RichText::new(if s.path.is_empty() { t!("Aucun fichier sélectionné").into() } else { short_name(&s.path) }).font(reg(12.0)).color(SOFT())).truncate()).on_hover_text(&s.path);
                        ui.horizontal_wrapped(|ui| {
                            if st.preview.playing() && s.full_marks().end > 0.0 && st.preview.pos() > s.full_marks().end + 0.05 {
                                st.preview.stop();
                            }
                            let on = st.preview.playing();
                            if btn(ui, Look::Neutral, if on { G_STOP } else { G_PLAY }, vec2(34.0, 30.0), !s.path.is_empty()).on_hover_text(if on { t!("Arrêter") } else { t!("Écouter") }).clicked() {
                                if on { st.preview.stop() } else { st.preview.play(monitor, &s.path, s.marks.start) }
                            }
                            let go = btn(ui, Look::Neutral, &tf!("{G_FOLDER}  Remplacer..."), vec2(0.0, 30.0), key).clicked();
                            if let Some(f) = crate::pick::audio(("story", s.id)).file(go) {
                                st.preview.stop();
                                s.set_file(f.to_string_lossy().to_string());
                                st.looked = None;
                            }
                            if btn(ui, Look::Neutral, &tf!("{G_RECORD}  Réenregistrer"), vec2(0.0, 30.0), key).clicked() {
                                record = Some(Some(s.id));
                            }
                            if btn(ui, Look::Neutral, t!("Points de mix"), vec2(0.0, 30.0), !s.path.is_empty()).clicked() {
                                mix = Some(s.clone());
                            }
                        });
                    });
                    if lock::gate(ui, key, |ui| dates_form(ui, s, now, t!("Cette date est passée : l'info ne passe plus, et sera retirée de la liste d'ici deux minutes."))) {
                        st.typed = Some((s.id, Instant::now()));
                    }
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if btn(ui, Look::Ghost, G_UP, vec2(32.0, 30.0), can.edit.when(whole && i > 0)).on_hover_text(t!("Monter")).clicked() {
                            step = Some((i, i - 1));
                        }
                        if btn(ui, Look::Ghost, G_DOWN, vec2(32.0, 30.0), can.edit.when(whole && i + 1 < len)).on_hover_text(t!("Descendre")).clicked() {
                            step = Some((i, i + 1));
                        }
                        if !others.is_empty() {
                            lock::gate(ui, put, |ui| ui.menu_button(t!("Copier dans..."), |ui| {
                                for (to, name) in &others {
                                    if ui.button(name).clicked() {
                                        copy = Some((s.id, *to));
                                        ui.close_menu();
                                    }
                                }
                            }));
                        }
                        if btn(ui, Look::Ghost, &tf!("{G_TRASH}  Retirer"), vec2(0.0, 30.0), take.or(own)).clicked() {
                            drop = Some(s.id);
                        }
                    });
                });
            });
        });
        if let Some((a, z)) = step {
            b.stories.swap(a, z);
        }
        if let Some(d) = drop {
            st.preview.stop();
            b.stories.retain(|s| s.id != d);
        }
        if let Some((s, to)) = copy {
            let Some(mut new) = b.stories.iter().find(|x| x.id == s).cloned() else { return };
            new.id = self.db.new_id();
            self.note_made(new.id);
            if let Some(t) = self.db.bulletins.iter_mut().find(|b| b.id == to) {
                self.status = tf!("« {} » copiée dans « {} »", new.title, t.name);
                t.stories.push(new);
            }
        }
        if let Some(s) = mix {
            st.preview.stop();
            let marks = s.full_marks();
            let mut ps = PropsState::new(Song { title: s.title, path: s.path, duration: s.duration, marks, fade_out: s.fade_out, points: s.points, ..Default::default() });
            ps.ad_pkg_target = Some((STORY, s.id));
            self.w.props = Some(ps);
        }
        if let Some(story) = record {
            st.preview.stop();
            self.open_rec_news((id, story));
        }
    }

    /// Exemples pour les captures.
    pub(crate) fn sample_news(&mut self) {
        let day = |n: i64| (crate::ntp::now().date_naive() + Duration::days(n)).format("%Y-%m-%d").to_string();
        let voice = |id: u64, title: &str, len: f64, from: i64, to: i64| Story { id, title: title.into(), path: "voix.mp3".into(), duration: len, points: Points::Done, from_date: day(from), to_date: day(to), to_time: 18 * 3600, ..Default::default() };
        let jingle = |t: &str, end| PlaylistItem { kind: ItemKind::Jingle, title: t.into(), marks: Marks { end, ..Default::default() }, ..Default::default() };
        let agenda = Bulletin {
            id: 9_200_001,
            name: "Agenda du week-end".into(),
            stories: vec![Story { days: vec![false, false, true, false, false, true, true], ..voice(9_200_010, "Marché de Noël", 24.0, -2, 9) }, voice(9_200_011, "Concert au centre culturel", 31.0, -1, 5), voice(9_200_012, "Brocante du dimanche", 18.0, 2, 6), Story { to_date: String::new(), to_time: 86_340, ..voice(9_200_013, "Don de sang", 20.0, -4, 0) }],
            pack: AdPackaging { id: 9_200_002, before: vec![jingle("Intro agenda", 6.0)], between: vec![jingle("Virgule", 1.5)], after: vec![jingle("Fin agenda", 4.0)], ..Default::default() },
        };
        let flash = Bulletin { id: 9_200_003, name: "Flash info du matin".into(), stories: vec![voice(9_200_014, "Travaux sur la E42", 22.0, -1, 1)], pack: AdPackaging { id: 9_200_004, ..Default::default() } };
        self.db.bulletins = vec![agenda, flash];
        self.w.news.story = Some(9_200_010);
    }
}

/// `ad_pkg_target` d'une info : au-delà des trois places d'un habillage.
pub const STORY: u8 = 3;

fn new_story(id: u64) -> Story {
    Story { id, from_date: crate::ntp::now().format("%Y-%m-%d").to_string(), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Mode;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    fn story(id: u64, from: (&str, u32), to: (&str, u32)) -> Story {
        Story { id, title: format!("I{id}"), path: format!("i{id}.mp3"), duration: 10.0, points: Points::Done, from_date: from.0.into(), from_time: from.1 * 3600, to_date: to.0.into(), to_time: if to.1 == 24 { 86_340 } else { to.1 * 3600 }, ..Default::default() }
    }

    fn base(stories: Vec<Story>) -> Database {
        let row = |t: &str| PlaylistItem { kind: ItemKind::Jingle, title: t.into(), path: format!("{t}.mp3"), marks: Marks { end: 2.0, ..Default::default() }, ..Default::default() };
        let pack = AdPackaging { id: 2, before: vec![row("intro")], between: vec![row("virgule")], after: vec![row("outro")], ..Default::default() };
        Database { bulletins: vec![Bulletin { id: 1, name: "Agenda".into(), stories, pack }], next_id: 1000, ..Default::default() }
    }

    fn titles(l: &[PlaylistItem]) -> String {
        l.iter().map(|i| i.title.as_str()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn recherche() {
        let s = |t: &str, p: &str| Story { title: t.into(), path: p.into(), ..Default::default() };
        let l = [s("Marché de Noël", "C:/Sons/Agenda/noel.mp3"), s("Concert", "C:\\Sons\\brocante_v2.wav")];
        let f = |q: &str| story::search(&story::query(q), "Week-end", l.iter());
        assert_eq!(f(" "), Some(vec![0, 1]));
        assert_eq!(f("NOËL "), Some(vec![0]));
        // Le nom du fichier compte, pas son dossier.
        assert_eq!((f("Brocante"), f("agenda")), (Some(vec![1]), None));
        // Le nom de l'agenda montre toutes ses infos.
        assert_eq!((f("week"), story::search("x", "Vide", [].iter()), story::search("", "Vide", [].iter())), (Some(vec![0, 1]), None, Some(vec![])));
    }

    #[test]
    fn dates_et_heures() {
        let s = story(1, ("2026-12-28", 8), ("2026-12-30", 18));
        assert_eq!(["2026-12-28 07:59", "2026-12-28 08:00", "2026-12-30 17:59", "2026-12-30 18:00"].map(|t| s.open(at(t))), [false, true, true, false]);
        // 23:59 : toute la journée du dernier jour.
        let s = story(1, ("", 0), ("2026-12-30", 24));
        assert_eq!((s.open(at("2026-12-30 23:59")), s.over(at("2026-12-31 00:00"))), (true, true));
        assert!(story(1, ("", 0), ("", 24)).open(at("2050-01-01 00:00")));
        assert!(!Story { enabled: false, ..s.clone() }.open(at("2026-12-29 00:00")) && !Story { path: String::new(), ..s }.open(at("2026-12-29 00:00")));
    }

    #[test]
    fn jours_de_diffusion() {
        // Le 28 décembre 2026 est un lundi.
        let week = |l: &[usize]| (0..7).map(|d| l.contains(&d)).collect::<Vec<_>>();
        let s = Story { days: week(&[1, 5]), ..story(1, ("2026-12-28", 8), ("2027-01-05", 18)) };
        let seen = |s: &Story| (28..=31).filter(|d| s.open(at(&format!("2026-12-{d} 12:00")))).collect::<Vec<_>>();
        assert_eq!(seen(&s), [29]);
        assert!(s.open(at("2027-01-02 23:59")) && !s.open(at("2027-01-03 00:00")));
        // Un jour non coché ne la retire pas : elle attend le suivant.
        let mut db = base(vec![s.clone()]);
        assert!(db.drop_old_stories(at("2026-12-30 12:00"), None).is_empty());
        assert_eq!(state(&s, at("2026-12-30 12:00"), false).0, t!("Pas aujourd'hui"));
        // Une info enregistrée avant cette version passe tous les jours.
        let mut v = serde_json::to_value(&s).unwrap();
        v.as_object_mut().unwrap().remove("days");
        assert_eq!(seen(&serde_json::from_value(v).unwrap()), [28, 29, 30, 31]);
    }

    #[test]
    fn seules_les_infos_du_moment_passent() {
        let mut db = base(vec![story(11, ("", 0), ("2026-12-28", 12)), story(12, ("", 0), ("", 24)), story(13, ("2026-12-29", 0), ("", 24)), story(14, ("", 0), ("", 24))]);
        let mut e = Engine::new();
        assert_eq!(titles(&e.news_items(&mut db, 1, at("2026-12-28 11:00"))), "intro I11 virgule I12 virgule I14 outro");
        assert_eq!(titles(&e.news_items(&mut db, 1, at("2026-12-28 12:00"))), "intro I12 virgule I14 outro");
        assert_eq!(db.news_length(1, at("2026-12-28 12:00")), 26.0);
        // Un fichier introuvable est sauté ; sans info, ni intro ni outro.
        db.bulletins[0].stories[1].path = "absent.mp3".into();
        assert_eq!(titles(&e.news_items(&mut db, 1, at("2026-12-28 12:00"))), "intro I14 outro");
        db.bulletins[0].stories.clear();
        assert!(e.news_items(&mut db, 1, at("2026-12-28 12:00")).is_empty());
        // Un agenda appelé dans son propre habillage ne tourne pas sans fin.
        let mut db = base(vec![story(12, ("", 0), ("", 24))]);
        let me = db.news_row(1).unwrap();
        db.bulletins[0].pack.before.push(me);
        assert_eq!(titles(&e.news_items(&mut db, 1, at("2026-12-28 12:00"))), "intro I12 outro");
    }

    #[test]
    fn retrait_des_infos_passees() {
        let mut db = base(vec![story(11, ("", 0), ("2026-12-28", 12)), story(12, ("", 0), ("", 24)), story(13, ("", 0), ("2026-12-27", 24))]);
        assert_eq!(db.drop_old_stories(at("2026-12-28 11:00"), Some(13)).len(), 0, "sa date est en train d'être tapée");
        assert_eq!(db.drop_old_stories(at("2026-12-28 12:00"), None), ["I11 (Agenda)", "I13 (Agenda)"]);
        assert_eq!(db.bulletins[0].stories.len(), 1);
    }

    /// Dans la playlist : une ligne, ouverte juste avant son passage, d'où une info périmée sort.
    #[test]
    fn ouverture_a_l_antenne() {
        let mut db = base(vec![story(11, ("", 0), ("2026-12-28", 12)), story(12, ("", 0), ("", 24)), story(13, ("", 0), ("", 24))]);
        let mut e = Engine::new();
        let song = PlaylistItem { uid: 5, title: "S".into(), marks: Marks { end: 200.0, ..Default::default() }, ..Default::default() };
        let row = PlaylistItem { uid: 6, ..db.news_row(1).unwrap() };
        db.queue = vec![song.clone(), row.clone(), PlaylistItem { uid: 7, title: "T".into(), ..song }];
        let now = at("2026-12-28 11:50");
        e.news_sweep(&mut db, now);
        assert_eq!(db.queue.len(), 3, "heure de passage inconnue");
        e.picker.times.insert(6, (now + Duration::seconds(300), now));
        e.news_sweep(&mut db, now);
        assert_eq!(db.queue.len(), 3, "trop tôt");
        e.picker.times.insert(6, (now + Duration::seconds(60), now));
        e.news_sweep(&mut db, now);
        assert_eq!(titles(&db.queue), "S intro I11 virgule I12 virgule I13 outro T");
        assert_eq!(db.queue[1].uid, 6, "un lancement forcé retrouve la ligne");
        assert!(db.queue[1..7].iter().all(|i| e.chain.get(&i.uid) == Some(&6)), "tout s'enchaîne en manuel");
        // La première info se périme avant de passer : son séparateur part avec elle.
        e.news_sweep(&mut db, at("2026-12-28 12:00"));
        assert_eq!(titles(&db.queue), "S intro I12 virgule I13 outro T");
        db.bulletins[0].stories.clear();
        e.news_sweep(&mut db, now);
        assert_eq!(titles(&db.queue), "S T");
        // Plus rien à dire : la ligne s'efface au lieu de laisser un trou.
        db.queue.insert(1, row);
        e.picker.times.insert(6, (now, now));
        e.news_sweep(&mut db, now);
        assert_eq!(titles(&db.queue), "S T");
    }

    /// Agenda déjà ouvert dans la playlist : ce qui y change se voit jusqu'au passage.
    #[test]
    fn changements_apres_l_ouverture() {
        // La base de test ne vérifie pas les sons : ceux qui remplacent doivent exister.
        let son = std::env::current_exe().unwrap().to_string_lossy().to_string();
        let mut db = base(vec![story(11, ("", 0), ("", 24)), story(12, ("", 0), ("2026-12-28", 12)), story(13, ("", 0), ("", 24))]);
        let mut e = Engine::new();
        db.queue = vec![PlaylistItem { uid: 6, ..db.news_row(1).unwrap() }];
        let now = at("2026-12-28 11:50");
        e.picker.times.insert(6, (now, now));
        e.news_sweep(&mut db, now);
        assert_eq!(titles(&db.queue), "intro I11 virgule I12 virgule I13 outro");
        // Autre son, autres points ; un son absent ne remplace pas le bon.
        (db.bulletins[0].stories[0].path, db.bulletins[0].stories[0].title) = (son.clone(), "neuf".into());
        db.bulletins[0].stories[2].path = "pas-la.mp3".into();
        e.news_sweep(&mut db, now);
        assert_eq!((titles(&db.queue).as_str(), &db.queue[1].path), ("intro neuf virgule I12 virgule I13 outro", &son));
        // Ajoutée entre-temps : à sa place, une seule fois.
        db.bulletins[0].stories.insert(1, Story { path: son.clone(), ..story(14, ("", 0), ("", 24)) });
        e.news_sweep(&mut db, now);
        e.news_sweep(&mut db, now);
        assert_eq!(titles(&db.queue), "intro neuf virgule I14 virgule I12 virgule I13 outro");
        let mut uids: Vec<u64> = db.queue.iter().map(|i| i.uid).collect();
        uids.sort();
        uids.dedup();
        assert_eq!(uids.len(), 9);
        // Le bloc passera après midi : l'info finie à midi s'en va dès maintenant.
        db.queue.iter().for_each(|i| { e.picker.times.insert(i.uid, (at("2026-12-28 12:05"), now)); });
        e.news_sweep(&mut db, now);
        assert_eq!(titles(&db.queue), "intro neuf virgule I14 virgule I13 outro");
    }

    /// Sans intro, l'info ajoutée en tête garde le numéro qu'un lancement forcé cherche.
    #[test]
    fn info_ajoutee_en_tete_sans_intro() {
        let son = std::env::current_exe().unwrap().to_string_lossy().to_string();
        let mut db = base(vec![story(11, ("", 0), ("", 24))]);
        db.bulletins[0].pack.before.clear();
        let mut e = Engine::new();
        db.queue = vec![PlaylistItem { uid: 6, ..db.news_row(1).unwrap() }];
        let now = at("2026-12-28 11:50");
        e.picker.times.insert(6, (now, now));
        e.news_sweep(&mut db, now);
        db.bulletins[0].stories.insert(0, Story { path: son, ..story(12, ("", 0), ("", 24)) });
        e.news_sweep(&mut db, now);
        assert_eq!((titles(&db.queue).as_str(), db.queue[0].uid), ("I12 virgule I11 outro", 6));
    }

    #[test]
    fn action_et_evenement() {
        let mut db = base(vec![story(12, ("", 0), ("", 24)), story(13, ("", 0), ("", 24))]);
        let mut e = Engine::new();
        e.mode = Mode::Manual;
        let audio = crate::audio::Audio::new(true, "");
        let call = db.news_row(1).unwrap().command.unwrap();
        e.run_actions(&mut db, &[call]);
        assert_eq!(titles(&db.queue), "intro I12 virgule I13 outro");
        assert_eq!(e.chain_on, Some(db.queue[0].uid));
        db.queue.clear();
        let ev = |id, timing| Event { id: 3, enabled: true, action: EventAction::LoadNews(id), timing, ..Default::default() };
        e.run_event(&mut db, &audio, &ev(1, EventTiming::Last));
        assert!(matches!(db.queue[0].command, Some(Command::News { id: 1, secs: 26, .. })) && db.queue[0].event);
        // Supprimé, ou rien à dire : la playlist ne bouge pas.
        e.run_event(&mut db, &audio, &ev(9, EventTiming::First));
        db.bulletins[0].stories.clear();
        e.run_event(&mut db, &audio, &ev(1, EventTiming::First));
        assert_eq!(db.queue.len(), 1);
    }

    /// Délai dépassé : l'agenda ouvert passe devant en entier, en automatique comme après la question du mode manuel.
    #[test]
    fn lancement_force_du_bloc_entier() {
        let audio = crate::audio::Audio::new(true, "");
        let son = std::env::temp_dir().join(format!("rtone-agenda-news-{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&son, spec).unwrap();
        (0..80_000).for_each(|_| w.write_sample(0i16).unwrap());
        w.finalize().unwrap();
        for manual in [true, false] {
            let mut db = base(vec![story(12, ("", 0), ("", 24)), story(13, ("", 0), ("", 24))]);
            for i in db.bulletins[0].pack.before.iter_mut() {
                i.path = son.to_string_lossy().into();
            }
            let mut e = Engine::new();
            e.mode = if manual { Mode::Manual } else { Mode::Automatic };
            let song = PlaylistItem { uid: 5, title: "S".into(), path: "s.mp3".into(), marks: Marks { end: 200.0, ..Default::default() }, ..Default::default() };
            db.queue = vec![song.clone(), PlaylistItem { uid: 6, ..db.news_row(1).unwrap() }, PlaylistItem { uid: 7, title: "T".into(), ..song }];
            e.forced_events = vec![(6, Instant::now())];
            let now = crate::ntp::now().naive_local();
            e.picker.times.insert(6, (now, now));
            if manual {
                // La question se pose avant l'ouverture, la réponse vient après.
                e.schedule_tick(&mut db, &audio);
                e.news_sweep(&mut db, now);
                assert_eq!(titles(&db.queue), "S intro I12 virgule I13 outro T");
                e.answer(&mut db, &audio, 0, crate::missed::Answer::Wait);
                assert_eq!(titles(&db.queue), "intro I12 virgule I13 outro S T");
            } else {
                e.news_sweep(&mut db, now);
                e.schedule_tick(&mut db, &audio);
                assert_eq!(e.current().map(|d| d.item.title.as_str()), Some("intro"));
                assert_eq!(titles(&db.queue), "I12 virgule I13 outro S T");
            }
        }
        let _ = std::fs::remove_file(son);
    }

    #[test]
    fn copie_et_numeros() {
        let mut db = base(vec![story(11, ("", 0), ("", 24))]);
        let id = db.copy_bulletin(1).unwrap();
        let b = db.bulletin(id).unwrap();
        assert!(b.pack.id != 2 && b.stories[0].id != 11 && b.name != "Agenda");
        assert_eq!(db.packaging_by_id(Some(b.pack.id)).before.len(), 1, "son habillage se retrouve par son numéro");
        let back: Database = serde_json::from_str(&serde_json::to_string(&db).unwrap()).unwrap();
        assert_eq!(back.bulletins, db.bulletins);
    }
}
