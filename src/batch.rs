//! Élaborer un modèle pour plusieurs journées : une playlist datée, prête pour l'antenne, par jour choisi.
//! Le même calcul sert ici et à RT Link (`/api/playlists/batch`).

use crate::app::App;
use crate::engine;
use crate::i18n::tr;
use crate::model::*;
use crate::theme::*;
use crate::windows::{date_edit, days_edit, time_edit};
use chrono::{Datelike, NaiveDate};
use egui::{vec2, Ui};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;

/// Le plus de playlists qu'une seule demande peut créer.
pub const MAX: usize = 100;

/// Journées demandées.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Batch {
    /// AAAA-MM-JJ, bornes comprises. Fin vide : le seul jour de début.
    pub start_date: String,
    pub end_date: String,
    /// Lundi en premier.
    pub days: Vec<bool>,
    /// Heure de lancement, en secondes depuis minuit : un modèle n'en a pas.
    pub start_sec: u32,
}

impl Default for Batch {
    fn default() -> Self {
        Batch { start_date: String::new(), end_date: String::new(), days: vec![true; 7], start_sec: 0 }
    }
}

impl Batch {
    /// Les jours à élaborer, dans l'ordre, sans ceux dont l'heure est passée. Au plus `MAX` + 1.
    pub fn dates(&self, now: i64) -> Vec<NaiveDate> {
        let read = |s: &str| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok();
        let Some(first) = read(&self.start_date) else { return vec![] };
        let last = if self.end_date.trim().is_empty() { Some(first) } else { read(&self.end_date) };
        let Some(last) = last else { return vec![] };
        // Une période commencée il y a longtemps : seul ce qui reste à venir compte.
        let first = first.max(engine::day_of(now));
        first
            .iter_days()
            .take_while(|d| *d <= last)
            .take(3660)
            .filter(|d| self.days.get(d.weekday().num_days_from_monday() as usize).copied().unwrap_or(false))
            .filter(|d| engine::local_at(*d, self.start_sec) >= now)
            .take(MAX + 1)
            .collect()
    }
}

/// Les lignes du modèle, créneaux aléatoires vides : déjà élaborés, ils donneraient le même titre chaque jour.
fn blank(model: &SavedPlaylist) -> Vec<PlaylistItem> {
    let origin = (model.template_items.len() == model.items.len()).then_some(&model.template_items);
    let clear = |(i, it): (usize, &PlaylistItem)| {
        if it.undecided() || (it.rule.is_none() && !it.drawn) {
            return it.clone();
        }
        let old = origin.and_then(|o| o.get(i)).filter(|o| o.undecided() && o.kind == it.kind);
        let mut new = match (old, &it.rule) {
            // La règle a pu changer depuis l'élaboration : c'est celle de la ligne qui vaut.
            (Some(o), rule) => PlaylistItem { rule: rule.clone().or(o.rule.clone()), ..o.clone() },
            (None, Some(_)) => PlaylistItem {
                uid: it.uid,
                kind: it.kind,
                title: if it.kind == ItemKind::Jingle { t!("Jingle aléatoire") } else { t!("Chanson aléatoire") }.into(),
                marks: Marks { end: if it.kind == ItemKind::Jingle { 5.0 } else { 180.0 }, ..Default::default() },
                rule: it.rule.clone(),
                ..Default::default()
            },
            // Jingle tiré au sort dont le créneau d'origine est perdu : il reste.
            (None, None) => return it.clone(),
        };
        new.keep_actions(it);
        new
    };
    model.items.iter().enumerate().map(clear).collect()
}

/// Une playlist par date, chacune comparée aux précédentes et à tout ce qui est déjà programmé. Leurs
/// numéros sont provisoires : à remplacer avant de les ranger. `done` compte celles qui sont prêtes.
pub fn build(db: &Database, playlists: &[SavedPlaylist], model: &SavedPlaylist, ask: &Batch, now: i64, done: &AtomicUsize) -> Vec<SavedPlaylist> {
    let items = blank(model);
    let start_sec = ask.start_sec.min(86_399);
    let mut all = playlists.to_vec();
    let mut rng = Rng::seeded();
    let old = all.len();
    for (k, day) in ask.dates(now).into_iter().take(MAX).enumerate() {
        let date = day.format("%Y-%m-%d").to_string();
        let mut p = SavedPlaylist {
            id: u64::MAX - k as u64,
            title: format!("{} {}", model.title.trim(), crate::editors::fmt_date(&date)),
            kind: PlaylistKind::Scheduled,
            start_minute: start_sec / 60,
            start_second: start_sec % 60,
            start_date: date,
            end_date: String::new(),
            scheduled: true,
            days: vec![true; 7],
            items: items.clone(),
            template_items: items.clone(),
            last_fired: String::new(),
            rev: 1,
            updated_at: crate::ntp::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            ..model.clone()
        };
        let (at, played) = engine::plays_around(db, &all, &p, now);
        p.items = engine::resolve_items(db, &mut rng, std::mem::take(&mut p.items), at, played, p.ignore_distance);
        all.push(p);
        done.fetch_add(1, Ordering::Relaxed);
    }
    all.split_off(old)
}

/// Créneaux restés vides, faute de titre : ils seront tirés au sort à l'antenne.
pub fn left(made: &[SavedPlaylist]) -> usize {
    made.iter().flat_map(|p| &p.items).filter(|i| i.undecided()).count()
}

/// Élaboration en cours, hors du fil de l'antenne.
pub struct Run {
    rx: Receiver<Vec<SavedPlaylist>>,
    done: Arc<AtomicUsize>,
    total: usize,
}

impl App {
    /// Sous l'explication des modèles : période, jours, heure, et le bouton.
    pub fn batch_panel(&mut self, ui: &mut Ui, w: f32) {
        ui.add_space(12.0);
        heading(ui, t!("Élaborer pour plusieurs journées"));
        hint(ui, t!("Crée une playlist programmée par jour choisi, avec des titres différents chaque jour. Le modèle reste tel quel."));
        ui.add_space(4.0);
        let ask = &mut self.w.ple.batch;
        form(ui, t!("Date de début"), |ui| date_edit(ui, "batch_start", &mut ask.start_date, w, t!("AAAA-MM-JJ")));
        form(ui, t!("Date de fin"), |ui| date_edit(ui, "batch_end", &mut ask.end_date, w, t!("Jour unique si début seul")));
        form(ui, t!("Jours à élaborer"), |ui| days_edit(ui, &mut ask.days));
        form(ui, t!("Horaire de début (HH:MM:SS)"), |ui| time_edit(ui, &mut ask.start_sec, true));
        ui.add_space(4.0);

        if let Some(run) = &self.w.ple.batch_run {
            let (done, total) = (run.done.load(Ordering::Relaxed), run.total);
            btn(ui, Look::Neutral, &tf!("Élaboration... {done} / {total}"), vec2(w, 34.0), false);
            return;
        }
        let ask = self.w.ple.batch.clone();
        let dates = ask.dates(crate::ntp::now().timestamp());
        let n = dates.len();
        if n > MAX {
            note(ui, &tf!("{MAX} playlists au maximum à la fois : réduisez la période."));
        } else if n > 0 {
            let mut l: Vec<String> = dates.iter().take(8).map(|d| format!("{} {}", tr(DAYS_SHORT[d.weekday().num_days_from_monday() as usize]), d.format("%d/%m"))).collect();
            if n > 8 {
                l.push("...".into());
            }
            note(ui, &l.join(", "));
        } else if !ask.start_date.trim().is_empty() {
            note(ui, t!("Aucun jour à venir ne correspond à ces dates et à ces jours."));
        }
        let ple = &self.w.ple;
        let saved = ple.editing_id.is_some() && serde_json::to_string(&ple.edit).unwrap_or_default() == ple.saved_snapshot;
        let empty = ple.edit.items.is_empty();
        if !saved {
            note(ui, t!("Sauvez d'abord ce modèle."));
        }
        let ready = saved && !empty && (1..=MAX).contains(&n);
        let label = match n {
            0 => t!("Élaborer les playlists").to_string(),
            1 => t!("Élaborer 1 playlist").to_string(),
            _ => tf!("Élaborer {n} playlists"),
        };
        if btn(ui, Look::Primary, &format!("{G_WAND}  {label}"), vec2(w, 34.0), self.can(|l| l.playlists).add.when(ready)).clicked() {
            if self.lock_asks(|l| l.playlists.add) {
                self.start_batch(&ask, n);
            }
        }
        if ready {
            let target = SavedPlaylist { start_minute: ask.start_sec / 60, start_second: ask.start_sec % 60, start_date: ask.start_date, end_date: ask.end_date, days: ask.days, ..Default::default() };
            let clash = crate::ple_tools::find_schedule_conflicts(&target, None, &self.db.playlists);
            if !clash.is_empty() {
                ui.add_space(6.0);
                crate::ple_tools::schedule_conflict_banner(ui, &clash, true);
            }
        }
    }

    fn start_batch(&mut self, ask: &Batch, total: usize) {
        // Des copies, dans un autre fil : l'antenne n'attend pas.
        let (db, all, model, ask) = (crate::remote::light_base(&self.db), self.db.playlists.clone(), self.w.ple.edit.clone(), ask.clone());
        let done = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let count = done.clone();
        std::thread::spawn(move || {
            let _ = tx.send(build(&db, &all, &model, &ask, crate::ntp::now().timestamp(), &count));
        });
        self.w.ple.batch_run = Some(Run { rx, done, total });
    }

    /// Range les playlists dès qu'elles sont prêtes, puis ne montre qu'elles.
    pub fn batch_tick(&mut self) {
        let Some(run) = &self.w.ple.batch_run else { return };
        let made = match run.rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => vec![],
            Ok(l) => l,
        };
        self.w.ple.batch_run = None;
        if made.is_empty() {
            self.status = t!("Aucune playlist n'a pu être élaborée").into();
            return;
        }
        let (n, left) = (made.len(), left(&made));
        let mut ids = vec![];
        for mut p in made {
            p.id = self.db.new_id();
            crate::remote::renumber(&mut self.db, &mut p);
            ids.push(p.id);
            self.db.playlists.push(p);
        }
        // Le tri garde l'ordre des dates à horaire égal.
        self.db.playlists.sort_by_key(|p| p.start_minute);
        self.save();
        let ple = &mut self.w.ple;
        (ple.list_tab, ple.list_today_only, ple.list_days) = (0, false, [false; 7]);
        ple.list_search.clear();
        ple.only = Some(ids.iter().copied().collect::<BTreeSet<u64>>());
        (ple.batch.start_date, ple.batch.end_date) = Default::default();
        // Ce qui a été changé dans l'éditeur pendant ce temps reste ouvert.
        if serde_json::to_string(&ple.edit).unwrap_or_default() == ple.saved_snapshot {
            self.open_playlist(ids[0]);
        }
        self.status = tf!("{n} playlist(s) élaborée(s) et programmée(s)");
        if left > 0 {
            self.status += &tf!(" — {left} créneau(x) sans titre correspondant : tirés au sort à l'antenne");
        }
        crate::logger::log("INFO", &self.status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(date: &str, h: u32) -> i64 {
        engine::local_at(NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(), h * 3600)
    }

    #[test]
    fn jours_choisis_dans_la_periode() {
        // Du lundi 4 au dimanche 17 janvier 2027 : mardis et mercredis.
        let mut b = Batch { start_date: "2027-01-04".into(), end_date: "2027-01-17".into(), days: (0..7).map(|d| d == 1 || d == 2).collect(), start_sec: 8 * 3600 };
        let now = at("2026-12-27", 12);
        let l = |b: &Batch, now| b.dates(now).iter().map(|d| d.format("%d").to_string()).collect::<Vec<_>>().join(" ");
        assert_eq!(l(&b, now), "05 06 12 13");
        // L'heure du mardi 5 est passée.
        assert_eq!(l(&b, at("2027-01-05", 9)), "06 12 13");
        assert_eq!(l(&b, at("2027-01-05", 7)), "05 06 12 13");
        b.end_date = "2027-01-01".into();
        assert!(b.dates(now).is_empty());
        b.end_date = "n'importe quoi".into();
        assert!(b.dates(now).is_empty());
        (b.start_date, b.end_date) = ("2027-01-05".into(), String::new());
        assert_eq!(l(&b, now), "05");
        (b.end_date, b.days) = ("2037-01-01".into(), vec![true; 7]);
        assert_eq!(b.dates(now).len(), MAX + 1);
    }

    #[test]
    fn une_playlist_par_jour_sans_repetition() {
        let songs = (1..=40).map(|id| Song { id, path: format!("{id}.mp3"), title: format!("T{id}"), artist: format!("A{id}"), ..Default::default() }).collect();
        let mut db = Database { songs, ..Default::default() };
        (db.settings.artist_sep_min, db.settings.title_sep_min, db.settings.album_sep_min) = (60, 48 * 60, 0);
        db.jingles = vec![Jingle { id: 1, path: "j.wav".into(), title: "Top".into(), ..Default::default() }];
        let slot = |uid| PlaylistItem { uid, rule: Some(Default::default()), marks: Marks { end: 180.0, ..Default::default() }, ..Default::default() };
        let act = vec![Command::Refrain(true)];
        let mut items: Vec<_> = (1..=6).map(slot).collect();
        items.push(PlaylistItem { kind: ItemKind::Jingle, on_end: act.clone(), ..slot(7) });
        let mut model = SavedPlaylist { id: 5, title: "Matinale".into(), kind: PlaylistKind::Template, items, ..Default::default() };
        let ask = Batch { start_date: "2027-01-04".into(), end_date: "2027-01-08".into(), start_sec: 8 * 3600 + 5, ..Default::default() };
        let now = at("2026-12-27", 12);
        let ids = |p: &SavedPlaylist| p.items.iter().filter_map(|i| i.song_id).collect::<Vec<_>>();
        let check = |model: &SavedPlaylist| {
            let done = AtomicUsize::new(0);
            let made = build(&db, std::slice::from_ref(model), model, &ask, now, &done);
            assert_eq!((made.len(), done.into_inner(), left(&made)), (5, 5, 0));
            for (k, p) in made.iter().enumerate() {
                assert_eq!((p.title.as_str(), p.start_date.as_str()), (format!("Matinale 0{}-01-27", k + 4).as_str(), format!("2027-01-0{}", k + 4).as_str()));
                assert_eq!((p.kind, p.start_minute, p.start_second, p.end_date.as_str()), (PlaylistKind::Scheduled, 480, 5, ""));
                assert_eq!(engine::next_airing(p, now), Some(at(&p.start_date, 8) + 5));
                assert_eq!(ids(p).len(), 6);
                assert!(p.items[6].on_end == act && !p.items[6].path.is_empty());
                assert!(p.template_items.iter().all(PlaylistItem::undecided));
                // Titres espacés de 48 h : rien en commun avec le lendemain.
                if let Some(next) = made.get(k + 1) {
                    assert!(ids(p).iter().all(|id| !ids(next).contains(id)), "jour {k}");
                }
            }
            made
        };
        let made = check(&model);
        // Modèle déjà élaboré par mégarde : ses titres ne sont pas recopiés chaque jour.
        model.template_items = model.items.clone();
        model.items = made[0].items.clone();
        check(&model);
    }
}
