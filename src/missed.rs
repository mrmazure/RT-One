//! En mode manuel, ce qui arrive à son heure (playlist, publicité, événement) attend une réponse :
//! démarrer maintenant, mettre en première position, ou sauter.

use crate::app::App;
use crate::audio::Audio;
use crate::command::Command;
use crate::engine::{Engine, Mode, Request};
use crate::model::*;
use crate::theme::*;
use crate::widgets::{glyph, Icon};
use chrono::Local;
use egui::{vec2, Align2, Color32, RichText, Rounding, Stroke};
use std::collections::HashSet;

/// Objet du programme prévu à cette heure, tel qu'il était.
#[derive(Clone, Debug)]
pub enum What {
    Ad(Sequence),
    Playlist(SavedPlaylist),
    Event(Event),
}

#[derive(Clone, Debug)]
pub struct Missed {
    pub what: What,
    pub title: String,
    /// Heure prévue.
    pub at: i64,
    /// Jour, jour de la semaine et heure du passage : ils décident des publicités à diffuser.
    pub day: (String, usize, usize),
    /// Objets déjà dans la playlist à l'antenne, restés trop longtemps à attendre leur tour.
    pub queued: Vec<u64>,
    /// Trop tard pour partir tout seul : RT One était arrêté, en veille ou bloqué à cette heure-là.
    pub late: bool,
}

impl What {
    pub fn title(&self) -> String {
        match self {
            What::Ad(s) => s.title.clone(),
            What::Playlist(p) => p.title.clone(),
            What::Event(e) => e.full_name(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    Start,
    Wait,
    Skip,
}

/// Événement qui met quelque chose à l'antenne, au bout des renvois d'un événement à l'autre. `None` : une commande
/// (enregistreur, automatique, encodeur…), exécutée sans rien demander.
fn airs(db: &Database, e: &Event) -> Option<Event> {
    let mut e = e.clone();
    for _ in 0..8 {
        match &e.action {
            EventAction::PlayFile(p) => return (!p.trim().is_empty()).then_some(e),
            EventAction::DatedFile(w) => return w.lack().is_none().then_some(e),
            EventAction::LoadPlaylist { .. } | EventAction::LoadTemplate { .. } | EventAction::LoadSequence(_) => return Some(e),
            EventAction::LoadNews(id) => return db.news_open(*id, crate::ntp::now().naive_local()).then_some(e),
            EventAction::Run(l) => return feeds(db, l, 0).then_some(e),
            EventAction::TriggerEvent(id) => e = db.events.iter().find(|x| x.id == *id)?.clone(),
            _ => return None,
        }
    }
    None
}

/// Cette liste d'actions met-elle quelque chose dans la playlist ? Pas la peine de demander si elle lance d'abord l'automatique.
fn feeds(db: &Database, list: &[Command], depth: u8) -> bool {
    let now = crate::ntp::now();
    let (wd, sod) = (chrono::Datelike::weekday(&now).num_days_from_monday() as usize, chrono::Timelike::num_seconds_from_midnight(&now));
    for c in list {
        let mut c = c;
        let mut on = true;
        while let Command::If { when, run } = c {
            on &= when.ok(wd, sod, false);
            c = run;
        }
        match c {
            _ if !on => {}
            Command::StartAutomation => return false,
            Command::Load { .. } | Command::LoadPlaylist(_) | Command::RandomFile { .. } | Command::DatedFile { .. } | Command::News { .. } => return true,
            Command::Saved { id, .. } if depth < 5 => {
                if db.settings.action_sets.iter().find(|s| s.id == *id).is_some_and(|s| feeds(db, &s.list, depth + 1)) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

impl Engine {
    /// Faut-il demander avant de lancer ce qui arrive maintenant ? Pas si l'automatique démarre à la même heure.
    pub fn asks(&self, db: &Database, starting: impl Fn(&Event) -> bool) -> bool {
        self.mode == Mode::Manual
            && db.settings.manual_ask
            && !(db.settings.events_enabled && db.events.iter().any(starting))
    }

    /// Met `what`, prévu à `sod`, en attente d'une réponse. Faux : rien à demander, il suit son cours.
    pub fn ask(&mut self, db: &Database, what: What, sod: u32, day: (&str, usize)) -> bool {
        self.put(db, what, sod, day, false)
    }

    fn put(&mut self, db: &Database, what: What, sod: u32, day: (&str, usize), missed: bool) -> bool {
        let hour = sod as usize / 3600;
        let (what, title) = match what {
            What::Event(e) => {
                let Some(target) = airs(db, &e) else { return false };
                if !self.permits_or_tells(&target) {
                    return true;
                }
                match &target.action {
                    EventAction::LoadSequence(id) => match db.sequences.iter().find(|s| s.id == *id) {
                        Some(s) => (What::Ad(s.clone()), e.name),
                        None => return true,
                    },
                    _ => (What::Event(target), e.name),
                }
            }
            What::Ad(s) => (What::Ad(s.clone()), s.title),
            What::Playlist(p) => (What::Playlist(p.clone()), p.title),
        };
        if let What::Ad(s) = &what {
            // Aucune publicité aujourd'hui à cette heure : rien à décider.
            if db.sequence_spots(s, &db.placed_in(s.id, day.0), day.0, day.1, hour).is_empty() {
                return true;
            }
        }
        let now = crate::ntp::now();
        let late = chrono::Timelike::num_seconds_from_midnight(&now) as i64 - sod as i64;
        // Prévu juste avant minuit, demandé juste après.
        let late = if late < -43_200 { late + 86_400 } else { late };
        crate::logger::log("SCHEDULE", &format!("Mode manuel : « {title} » attend une réponse"));
        // Le passage précédent du même objet, resté sans réponse, est dépassé.
        self.missed.retain(|m| !same(&m.what, &what));
        // Publicités multiples empêchées : la nouvelle remplace celle qui attendait encore une réponse.
        if db.settings.ads_single && matches!(what, What::Ad(_)) {
            let at = now.timestamp() - late;
            self.missed.retain(|m| !(matches!(m.what, What::Ad(_)) && m.queued.is_empty() && m.at < at));
        }
        self.missed.push(Missed { what, title, at: now.timestamp() - late, day: (day.0.into(), day.1, hour), queued: vec![], late: missed });
        true
    }

    /// Même question pour un programme manqué, quel que soit le mode.
    pub fn ask_late(&mut self, db: &Database, what: What, sod: u32, day: (&str, usize)) {
        self.put(db, what, sod, day, true);
    }

    pub fn answer(&mut self, db: &mut Database, audio: &Audio, n: usize, a: Answer) {
        if n >= self.missed.len() {
            return;
        }
        let m = self.missed.remove(n);
        crate::logger::log("SCHEDULE", &format!("« {} » : {a:?}", m.title));
        // Le bloc attend déjà dans la playlist : il est déplacé ou retiré, jamais chargé une seconde fois.
        // Un agenda a pu s'ouvrir depuis : tout son bloc suit.
        let blocks: HashSet<u64> = db.queue.iter().filter(|i| m.queued.contains(&i.uid)).filter_map(|i| i.news).map(|r| r.block).collect();
        let (waiting, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut db.queue).into_iter().partition(|i| m.queued.contains(&i.uid) || i.news.is_some_and(|r| blocks.contains(&r.block)));
        db.queue = rest;
        if a == Answer::Skip {
            self.requests.push(Request::Message(tf!("Sauté : {}", m.title)));
            return;
        }
        let start = a == Answer::Start;
        let before: HashSet<u64> = db.queue.iter().map(|i| i.uid).collect();
        match &m.what {
            _ if !m.queued.is_empty() => {
                if waiting.is_empty() {
                    self.requests.push(Request::Message(tf!("{} : déjà passé", m.title)));
                    return;
                }
                db.queue.splice(0..0, waiting);
            }
            What::Ad(s) => {
                let (day, wd, hour) = &m.day;
                let Some(items) = self.call_ads(db, s, (day, *hour, *wd), &mut vec![]) else {
                    self.requests.push(Request::Message(tf!("{} : aucune publicité à diffuser", m.title)));
                    return;
                };
                db.queue.splice(0..0, items);
            }
            What::Playlist(p) => {
                let mut p = db.playlists.iter().find(|x| x.id == p.id).unwrap_or(p).clone();
                p.append_previous = !start;
                // Le lancement se fait ici.
                p.stop_current = false;
                // En retard, et l'option est cochée : au titre prévu à cette heure-ci.
                let late = (start && catches(db, &m)).then(|| (m.at, crate::ntp::now().timestamp()));
                if late.is_none() || !self.load_list(db, &p, QueueInsert::Replace, late) {
                    self.load_playlist(db, &p, start);
                }
            }
            What::Event(e) => {
                if start && e.timing == EventTiming::Overlay && matches!(e.action, EventAction::PlayFile(_) | EventAction::DatedFile(_)) {
                    self.run_event(db, audio, e);
                    return;
                }
                let mut one = Event { timing: EventTiming::First, max_wait_secs: 0, ..e.clone() };
                if let EventAction::LoadPlaylist { insert, .. } | EventAction::LoadTemplate { insert, .. } = &mut one.action {
                    if !start || *insert != QueueInsert::Replace {
                        *insert = QueueInsert::Front;
                    }
                }
                self.run_event(db, audio, &one);
                if e.timing == EventTiming::Overlay {
                    db.queue.iter_mut().filter(|i| !before.contains(&i.uid)).for_each(|i| i.mix = MixMode::Superpose);
                }
            }
        }
        // Ce qui vient d'arriver passe devant ce qui attendait déjà.
        let (new, old): (Vec<_>, Vec<_>) = std::mem::take(&mut db.queue).into_iter().partition(|i| !before.contains(&i.uid));
        let uids: Vec<u64> = new.iter().map(|i| i.uid).collect();
        // Un bloc en cours de diffusion se termine d'abord, sauf s'il faut démarrer maintenant.
        let running = if start || self.chain_on.is_none() { 0 } else { old.iter().take_while(|i| self.chain.get(&i.uid).copied() == self.chain_on).count() };
        db.queue = old;
        db.queue.splice(running..running, new);
        if uids.is_empty() {
            return;
        }
        // Une publicité passe toujours en entier, même lancée plus tard avec SUIVANT.
        if start || matches!(m.what, What::Ad(_)) {
            self.chain.retain(|u, _| before.contains(u));
            self.chain.extend(uids.iter().map(|u| (*u, uids[0])));
        }
        if start {
            if self.paused {
                self.toggle_pause();
            }
            self.trigger_next(db, audio, true);
            self.requests.push(Request::Message(tf!("Démarré : {}", m.title)));
        } else {
            self.requests.push(Request::Message(tf!("En première position : {}", m.title)));
        }
    }

    /// En manuel : l'objet suivant appartient-il au bloc en cours, qui s'enchaîne tout seul ?
    pub fn chained(&self, db: &Database) -> bool {
        self.chain_on.is_some() && db.queue.first().and_then(|i| self.chain.get(&i.uid)).copied() == self.chain_on
    }
}

/// Cette playlist manquée reprendra-t-elle au titre prévu à l'heure qu'il est ?
fn catches(db: &Database, m: &Missed) -> bool {
    m.late && db.settings.catch_up && matches!(&m.what, What::Playlist(p) if !db.playlists.iter().find(|x| x.id == p.id).unwrap_or(p).nonstop)
}

fn same(a: &What, b: &What) -> bool {
    match (a, b) {
        (What::Ad(a), What::Ad(b)) => a.id == b.id,
        (What::Playlist(a), What::Playlist(b)) => a.id == b.id,
        (What::Event(a), What::Event(b)) => a.id == b.id,
        _ => false,
    }
}

/// Retard : « 34 s », « 5 min », « 2 h 05 ».
fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s => format!("{} h {:02}", s / 3600, s / 60 % 60),
    }
}

const AMBER: Color32 = Color32::from_rgb(0xf5, 0x9e, 0x0b);

impl App {
    pub fn missed_window(&mut self, ctx: &egui::Context) {
        let n = self.engine.missed.len();
        // Une nouvelle demande : la barre des tâches clignote, même si RT One est réduit.
        if n > self.missed_seen && self.screenshot.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
        }
        self.missed_seen = n;
        if n == 0 {
            return;
        }
        let list = self.engine.missed.clone();
        let now = crate::ntp::now().timestamp();
        let late = list.iter().any(|m| m.late);
        let mut chosen = None;
        crate::dialog::dialog(t!("En attente de votre décision"), vec2(600.0, 250.0)).id(egui::Id::new("missed")).alert().show(ctx, |ui| {
            ui.set_width(568.0);
            // Bandeau qui pulse, sans à-coups.
            let beat = (ui.input(|i| i.time) * std::f64::consts::TAU / 1.4).sin() as f32 * 0.5 + 0.5;
            let (r, _) = ui.allocate_exact_size(vec2(568.0, 58.0), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(r, 8.0, egui::lerp(egui::Rgba::from(REC())..=egui::Rgba::from(REC_HOVER()), beat));
            p.text(r.left_center() + vec2(30.0, 0.0), Align2::CENTER_CENTER, glyph(Icon::Event), icons(24.0), Color32::WHITE);
            p.text(r.left_center() + vec2(58.0, -10.0), Align2::LEFT_CENTER, if late { t!("Programmé, mais pas diffusé") } else { t!("RT One n'est pas en automatique") }, bold(16.0), Color32::WHITE);
            p.text(r.left_center() + vec2(58.0, 12.0), Align2::LEFT_CENTER, if late { t!("RT One était arrêté, en veille ou bloqué à cette heure-là : que faut-il faire ?") } else { t!("C'était prévu maintenant : que faut-il faire ?") }, reg(13.0), Color32::WHITE);
            ui.add_space(10.0);
            egui::ScrollArea::vertical().max_height(440.0).show(ui, |ui| {
                for (i, m) in list.iter().enumerate() {
                    let (icon, kind, tone) = match &m.what {
                        What::Ad(_) => (Icon::Spot, t!("Publicité"), AMBER),
                        What::Playlist(_) => (Icon::EditList, t!("Playlist"), ACCENT_TEXT()),
                        What::Event(_) => (Icon::Event, t!("Événement"), K_EVENT()),
                    };
                    let card = egui::Frame::none().fill(CARD()).rounding(8.0).inner_margin(egui::Margin { left: 16.0, ..egui::Margin::same(12.0) }).show(ui, |ui| {
                        ui.set_width(540.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(glyph(icon)).font(icons(13.0)).color(tone));
                            ui.label(RichText::new(kind).font(bold(12.0)).color(tone));
                            // L'heure affichée est celle de ce moment-là, même après un changement d'heure.
                            let sod = chrono::DateTime::from_timestamp(m.at, 0).map_or(0, |d| chrono::Timelike::num_seconds_from_midnight(&d.with_timezone(&Local)));
                            let when = tf!("prévu à {} · il y a {}", fmt_hms(sod as i64), ago(now - m.at));
                            ui.label(RichText::new(when).font(reg(12.0)).color(MUTED()));
                        });
                        ui.add(egui::Label::new(RichText::new(&m.title).font(bold(17.0)).color(TEXT())).truncate());
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            for (a, look, label, w, tip) in [
                                (Answer::Start, Look::Primary, t!("Démarrer maintenant"), 176.0, match &m.what {
                                    What::Playlist(_) if catches(&self.db, m) => t!("Coupe ce qui passe et reprend la playlist au titre prévu à cette heure-ci"),
                                    What::Playlist(_) => t!("Coupe ce qui passe et remplace la playlist à l'antenne, comme en automatique"),
                                    _ => t!("Coupe ce qui passe et démarre tout de suite"),
                                }),
                                (Answer::Wait, Look::Neutral, t!("Mettre en première position"), 212.0, t!("En tête de la playlist à l'antenne : part quand vous appuyez sur SUIVANT")),
                                (Answer::Skip, Look::Neutral, t!("Sauter"), 136.0, t!("Ne passe pas cette fois-ci")),
                            ] {
                                if btn(ui, look, label, vec2(w, 38.0), true).on_hover_text(tip).clicked() {
                                    chosen = Some((i..i + 1, a));
                                }
                            }
                        });
                    });
                    let r = card.response.rect;
                    ui.painter().rect_filled(r.with_max_x(r.left() + 5.0), Rounding { nw: 8.0, sw: 8.0, ..Rounding::ZERO }, tone);
                    ui.painter().rect_stroke(r.shrink(0.5), 8.0, Stroke::new(1.0_f32, tone.gamma_multiply(0.4 + 0.5 * beat)));
                    ui.add_space(4.0);
                }
            });
            if list.len() > 1 {
                ui.add_space(4.0);
                if btn(ui, Look::Ghost, t!("Tout sauter"), vec2(0.0, 30.0), true).clicked() {
                    chosen = Some((0..list.len(), Answer::Skip));
                }
            }
        });
        if let Some((which, a)) = chosen {
            for _ in which.clone() {
                self.engine.answer(&mut self.db, &self.audio, which.start, a);
            }
            self.missed_seen = self.engine.missed.len();
        }
    }

    /// Exemples pour les captures d'écran.
    pub fn sample_missed(&mut self, all: bool) {
        self.engine.set_mode(Mode::Manual);
        let at = crate::ntp::now().timestamp() - 32;
        let day = (String::new(), 0, 0);
        let new = |what, title: &str| Missed { what, title: title.into(), at, day: day.clone(), queued: vec![], late: false };
        self.engine.missed = vec![new(What::Ad(Sequence::default()), "PUBLICITÉ 18H45")];
        if all {
            self.engine.missed.push(new(What::Playlist(SavedPlaylist::default()), "Soirée années 80"));
            self.engine.missed.push(new(What::Event(Event::default()), "Flash info de la rédaction, édition spéciale avec un titre vraiment très long pour voir"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Timelike;
    use std::time::Duration;

    fn exe() -> String {
        std::env::current_exe().unwrap().to_string_lossy().to_string()
    }

    fn song(uid: u64, title: &str, secs: f64) -> PlaylistItem {
        PlaylistItem { uid, kind: ItemKind::Song, title: title.into(), path: exe(), marks: Marks { end: secs, ..Default::default() }, ..Default::default() }
    }

    /// Tout est prévu il y a une seconde ; le moteur est en manuel.
    fn setup() -> (Engine, Database, Audio) {
        let sod = crate::ntp::now().num_seconds_from_midnight().saturating_sub(1);
        let mut db = Database { next_id: 1000, ..Default::default() };
        db.queue = vec![song(1, "Préparée", 60.0), song(2, "Ensuite", 60.0)];
        let spot = |id| Spot { id, title: format!("Spot{id}"), path: exe(), duration: 0.2, marks: Marks { end: 0.2, ..Default::default() }, points: crate::automix::Points::Done, ..Default::default() };
        db.spots = vec![spot(1), spot(2)];
        db.sequences = vec![Sequence { id: 5, title: "Pub".into(), time: sod, enabled: true, forced: true, spot_ids: vec![1, 2], ..Default::default() }];
        db.playlists = vec![SavedPlaylist { id: 6, title: "Soir".into(), kind: PlaylistKind::Scheduled, start_minute: sod / 60, start_second: sod % 60, items: vec![song(0, "P1", 0.2), song(0, "P2", 0.2)], ..Default::default() }];
        db.events = vec![Event { id: 7, name: "Flash".into(), enabled: true, time: sod, action: EventAction::PlayFile(exe()), timing: EventTiming::Immediate, ..Default::default() }];
        (Engine::new(), db, Audio::new(true, ""))
    }

    fn titles(db: &Database) -> Vec<&str> {
        db.queue.iter().map(|i| i.title.as_str()).collect()
    }

    /// Un bloc qui a attendu trop longtemps en manuel pose la question ; la réponse le déplace, sans copie.
    #[test]
    fn bloc_expire_jamais_en_double() {
        for (answer, want) in [(Answer::Start, 1), (Answer::Wait, 1), (Answer::Skip, 0)] {
            let (mut e, mut db, audio) = setup();
            (db.playlists, db.events) = (vec![], vec![]);
            let seq = Sequence { spot_ids: vec![1], ..db.sequences[0].clone() };
            db.sequences.clear();
            let block = e.build_sequence_items(&mut db, &seq, "2027-01-04", 10, 0);
            let uids: Vec<u64> = block.iter().map(|i| i.uid).collect();
            db.queue.extend(block);
            e.missed.push(Missed { what: What::Ad(seq), title: "Pub".into(), at: 0, day: ("2027-01-04".into(), 0, 10), queued: uids, late: false });
            e.answer(&mut db, &audio, 0, answer);
            let left = db.queue.iter().chain(e.current().map(|d| &d.item)).filter(|i| i.spot_id == Some(1)).count();
            assert_eq!(left, want, "{answer:?}");
            assert!(db.queue.iter().any(|i| i.title == "Ensuite"));
        }
    }

    fn run(e: &mut Engine, db: &mut Database, audio: &Audio, secs: f64) -> Vec<String> {
        let mut seen: Vec<String> = vec![];
        let t = std::time::Instant::now();
        while t.elapsed().as_secs_f64() < secs {
            e.tick(db, audio, &|_, _| 0.0);
            if let Some(c) = e.current().filter(|c| seen.last() != Some(&c.item.title)) {
                seen.push(c.item.title.clone());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        seen
    }

    #[test]
    fn en_manuel_rien_ne_part_sans_reponse() {
        let (mut e, mut db, audio) = setup();
        for _ in 0..3 {
            e.schedule_tick(&mut db, &audio);
        }
        assert_eq!(e.missed.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(), ["Pub", "Soir", "Flash"]);
        assert_eq!(titles(&db), ["Préparée", "Ensuite"]);
        assert!(e.current().is_none() && db.spots[0].plays_total == 0);
        while !e.missed.is_empty() {
            e.answer(&mut db, &audio, 0, Answer::Skip);
        }
        e.schedule_tick(&mut db, &audio);
        assert!(e.missed.is_empty() && titles(&db).len() == 2 && db.spots[0].plays_total == 0);
    }

    /// Un fichier et un événement vide en alternance : un seul des deux horaires charge quelque chose, l'autre est passé en silence.
    #[test]
    fn un_evenement_vide_ne_charge_rien() {
        let (mut e, mut db, audio) = setup();
        (db.playlists, db.sequences) = (vec![], vec![]);
        db.settings.manual_ask = false;
        let file = Event { alternate: true, timing: EventTiming::Last, ..db.events[0].clone() };
        db.events = vec![file.clone(), Event { id: 8, action: EventAction::Nothing, ..file }];
        for _ in 0..3 {
            e.schedule_tick(&mut db, &audio);
        }
        assert_eq!(db.queue.len(), 3, "{:?}", titles(&db));
        assert!(db.events.iter().all(|e| !e.last_fired.is_empty()) && e.missed.is_empty());
        assert_eq!((db.events[0].action.clone(), db.events[1].action.clone()), (EventAction::PlayFile(exe()), EventAction::Nothing), "les fiches ne changent pas");
    }

    /// Déjà passés aujourd'hui, puis déplacés à une autre heure : ils repassent.
    #[test]
    fn un_horaire_modifie_repasse_le_jour_meme() {
        let (mut e, mut db, audio) = setup();
        e.schedule_tick(&mut db, &audio);
        e.missed.clear();
        e.schedule_tick(&mut db, &audio);
        assert!(e.missed.is_empty());
        db.sequences[0].time -= 5;
        db.events[0].time -= 5;
        let at = db.events[0].time;
        (db.playlists[0].start_minute, db.playlists[0].start_second) = (at / 60, at % 60);
        e.schedule_tick(&mut db, &audio);
        assert_eq!(e.missed.len(), 3);
        e.missed.clear();
        e.schedule_tick(&mut db, &audio);
        assert!(e.missed.is_empty());
    }

    #[test]
    fn automatique_ou_option_coupee_ne_demandent_rien() {
        let (mut e, mut db, audio) = setup();
        e.set_mode(Mode::Automatic);
        e.schedule_tick(&mut db, &audio);
        assert!(e.missed.is_empty() && db.queue.iter().any(|i| i.title == "P2"));
        let (mut e, mut db, audio) = setup();
        db.settings.manual_ask = false;
        e.schedule_tick(&mut db, &audio);
        assert!(e.missed.is_empty() && db.queue.iter().any(|i| i.title == "P2"));
        // L'automatique démarre à la même heure : pas de question non plus.
        let (mut e, mut db, audio) = setup();
        let auto = Event { id: 8, action: EventAction::StartAutomation, ..db.events[0].clone() };
        db.events.push(auto);
        e.schedule_tick(&mut db, &audio);
        assert!(e.missed.is_empty() && e.mode == Mode::Automatic);
    }

    #[test]
    fn publicite_demarree_passe_en_entier_puis_rend_la_main() {
        let (mut e, mut db, audio) = setup();
        (db.playlists, db.events) = (vec![], vec![]);
        e.schedule_tick(&mut db, &audio);
        e.answer(&mut db, &audio, 0, Answer::Start);
        assert_eq!(run(&mut e, &mut db, &audio, 0.9).len(), 2);
        assert_eq!((e.mode, titles(&db)), (Mode::Manual, vec!["Préparée", "Ensuite"]));
        assert!(e.current().is_none() && db.spots[0].plays_total == 1);
    }

    #[test]
    fn publicite_en_attente_part_avec_suivant() {
        let (mut e, mut db, audio) = setup();
        (db.playlists, db.events) = (vec![], vec![]);
        e.schedule_tick(&mut db, &audio);
        e.answer(&mut db, &audio, 0, Answer::Wait);
        assert!(run(&mut e, &mut db, &audio, 0.1).is_empty());
        // Même quand la chanson en cours arrive à son Next.
        db.queue.insert(0, song(3, "Courte", 0.2));
        e.trigger_next(&mut db, &audio, true);
        assert_eq!(run(&mut e, &mut db, &audio, 0.5), ["Courte"]);
        assert_eq!(db.queue[0].kind, ItemKind::SequenceMarker);
        assert_eq!(db.queue[db.queue.len() - 2].title, "Préparée");
        e.next(&mut db, &audio);
        assert_eq!(run(&mut e, &mut db, &audio, 0.9).len(), 2);
        assert_eq!(titles(&db), ["Préparée", "Ensuite"]);
        // STOP pendant le bloc : la suite ne repart pas toute seule.
        let (mut e, mut db, audio) = setup();
        (db.playlists, db.events) = (vec![], vec![]);
        e.schedule_tick(&mut db, &audio);
        e.answer(&mut db, &audio, 0, Answer::Start);
        e.stop(&mut db);
        assert!(run(&mut e, &mut db, &audio, 0.3).is_empty());
    }

    #[test]
    fn playlist_et_evenement() {
        let (mut e, mut db, audio) = setup();
        db.sequences.clear();
        e.schedule_tick(&mut db, &audio);
        e.answer(&mut db, &audio, 0, Answer::Wait);
        assert_eq!(titles(&db), ["P1", "P2", "Préparée", "Ensuite"]);
        e.answer(&mut db, &audio, 0, Answer::Wait);
        assert!(db.queue.len() == 5 && db.queue[0].event && e.current().is_none());
        // Démarrée : elle remplace la suite, comme en automatique, et s'enchaîne.
        let (mut e, mut db, audio) = setup();
        (db.sequences, db.events) = (vec![], vec![]);
        e.schedule_tick(&mut db, &audio);
        e.answer(&mut db, &audio, 0, Answer::Start);
        assert_eq!(run(&mut e, &mut db, &audio, 0.8), ["P1", "P2"]);
        assert!(db.queue.is_empty());
        // Un événement démarré ne lance que lui.
        let (mut e, mut db, audio) = setup();
        (db.sequences, db.playlists) = (vec![], vec![]);
        e.schedule_tick(&mut db, &audio);
        e.answer(&mut db, &audio, 0, Answer::Start);
        assert!(e.current().is_some_and(|d| d.item.event));
        assert_eq!(titles(&db), ["Préparée", "Ensuite"]);
    }

    /// Playlist manquée, option cochée : « Démarrer maintenant » reprend au titre prévu à cette heure-ci ; une boucle, au début.
    #[test]
    fn demarree_en_retard_au_bon_titre() {
        for (on, nonstop, want) in [(true, false, "L3"), (false, false, "L0"), (true, true, "L0")] {
            let (mut e, mut db, audio) = setup();
            db.settings.catch_up = on;
            let p = SavedPlaylist { id: 77, nonstop, items: (0..6).map(|i| song(700 + i, &format!("L{i}"), 240.0)).collect(), ..Default::default() };
            db.playlists = vec![p.clone()];
            let at = crate::ntp::now().timestamp() - 730;
            e.missed = vec![Missed { what: What::Playlist(p), title: "L".into(), at, day: (String::new(), 0, 0), queued: vec![], late: true }];
            e.answer(&mut db, &audio, 0, Answer::Start);
            assert_eq!(e.current().unwrap().item.title, want, "{on} {nonstop}");
        }
    }

    #[test]
    fn retard_lisible() {
        assert_eq!([-3, 34, 330, 7500].map(ago), ["0 s", "34 s", "5 min", "2 h 05"]);
    }

    #[test]
    fn commandes_et_pub_vide_ne_demandent_rien() {
        let (mut e, mut db, audio) = setup();
        db.playlists.clear();
        db.sequences[0].spot_ids.clear();
        let ev = db.events[0].clone();
        db.events = vec![Event { id: 9, action: EventAction::TriggerEvent(7), ..ev.clone() }, Event { id: 10, action: EventAction::StopAutomation, ..ev.clone() }, Event { id: 7, enabled: false, ..ev }];
        e.schedule_tick(&mut db, &audio);
        // Seul le renvoi vers un fichier à jouer demande.
        assert_eq!(e.missed.len(), 1);
        assert!(matches!(&e.missed[0].what, What::Event(x) if x.id == 7));
    }
}
