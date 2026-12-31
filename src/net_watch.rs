//! Surveillance de la liaison internet et des encodeurs : prévient d'une coupure, et remet les encodeurs en route
//! dès que c'est possible.

use crate::app::App;
use crate::source::State;
use crate::streaming::ServerKind;
use crate::theme::*;
use egui::{RichText, Stroke, Ui};
use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Trois services publics indépendants : il suffit que l'un d'eux réponde. Rien ne leur est envoyé.
const PUBLIC: [([u8; 4], u16); 3] = [([1, 1, 1, 1], 443), ([8, 8, 8, 8], 443), ([9, 9, 9, 9], 443)];
/// Entre deux vérifications : quand tout va bien, quand un doute est à lever, et pendant une coupure.
const CALM: Duration = Duration::from_secs(12);
const DOUBT: Duration = Duration::from_secs(2);
const LOST: Duration = Duration::from_secs(4);
const ANSWER: Duration = Duration::from_secs(2);
/// Entre deux essais d'un encodeur qui n'a pas pu démarrer.
const AGAIN: Duration = Duration::from_secs(15);

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    /// Depuis quand internet ne répond plus.
    down: Mutex<Option<Instant>>,
}

#[derive(Debug, PartialEq)]
pub enum Change {
    Lost,
    Back(Duration),
}

#[derive(Default)]
pub struct NetWatch {
    shared: Option<Arc<Shared>>,
    /// Coupure déjà annoncée.
    told: Option<Instant>,
}

impl Drop for NetWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

impl NetWatch {
    fn stop(&mut self) {
        if let Some(s) = self.shared.take() {
            s.stop.store(true, Ordering::Relaxed);
        }
        self.told = None;
    }

    fn start(&mut self, targets: Vec<SocketAddr>, pace: [Duration; 3]) {
        let shared = Arc::new(Shared::default());
        self.shared = Some(shared.clone());
        std::thread::spawn(move || watch(shared, targets, pace));
    }

    /// Démarre ou arrête la surveillance selon le réglage, et rend ce qui vient de changer.
    pub fn poll(&mut self, on: bool) -> Option<Change> {
        match (on, &self.shared) {
            (true, None) => self.start(PUBLIC.map(SocketAddr::from).to_vec(), [CALM, DOUBT, LOST]),
            (false, Some(_)) => self.stop(),
            _ => {}
        }
        self.change()
    }

    fn change(&mut self) -> Option<Change> {
        let now = *self.shared.as_ref()?.down.lock().unwrap_or_else(|e| e.into_inner());
        match (self.told, now) {
            (None, Some(t)) => {
                self.told = Some(t);
                Some(Change::Lost)
            }
            (Some(t), None) => {
                self.told = None;
                Some(Change::Back(t.elapsed()))
            }
            _ => None,
        }
    }

    pub fn down_for(&self) -> Option<Duration> {
        self.told.map(|t| t.elapsed())
    }

    /// Pour une capture.
    pub fn sample(&mut self) {
        self.told = Instant::now().checked_sub(Duration::from_secs(134));
    }
}

fn watch(s: Arc<Shared>, mut targets: Vec<SocketAddr>, [calm, doubt, lost]: [Duration; 3]) {
    // Premier échec, tant qu'aucune adresse n'a répondu depuis.
    let mut first: Option<Instant> = None;
    while !s.stop.load(Ordering::Relaxed) {
        let t = Instant::now();
        let ok = targets.iter().any(|a| TcpStream::connect_timeout(a, ANSWER).is_ok());
        targets.rotate_left(1);
        let pause = if ok {
            first = None;
            *s.down.lock().unwrap_or_else(|e| e.into_inner()) = None;
            calm
        } else if let Some(f) = first {
            s.down.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(f);
            lost
        } else {
            // Un seul échec peut n'être qu'un paquet perdu.
            first = Some(t);
            doubt
        };
        let end = Instant::now() + pause;
        while Instant::now() < end && !s.stop.load(Ordering::Relaxed) {
            std::thread::sleep(pause.min(Duration::from_millis(250)));
        }
    }
}

/// « 45 s », « 2 min 10 s », « 1 h 05 min ».
pub fn lasting(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=59 => tf!("{s} s"),
        60..=3599 => tf!("{} min {:02} s", s / 60, s % 60),
        _ => tf!("{} h {:02} min", s / 3600, s / 60 % 60),
    }
}

/// Ce que devient chaque encodeur.
#[derive(Default)]
pub struct EncWatch {
    /// N'ont pas pu démarrer : dernier essai, et raison.
    pub retry: BTreeMap<usize, (Instant, String)>,
    /// Connectés la dernière fois, et depuis quand les autres ne le sont plus.
    seen: BTreeMap<usize, Option<Instant>>,
}

impl EncWatch {
    /// Les numéros ne désignent plus les mêmes encodeurs.
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// Ce qu'il y a à dire de l'encodeur `i`, d'après l'état de sa liaison.
    fn news(&mut self, i: usize, state: Option<State>) -> Option<String> {
        match (state, self.seen.get(&i).copied()) {
            (Some(State::Connected), Some(Some(lost))) => {
                self.seen.insert(i, None);
                Some(tf!("Encodeur {} reconnecté après {}", i + 1, lasting(lost.elapsed())))
            }
            (Some(State::Connected), None) => {
                self.seen.insert(i, None);
                None
            }
            (Some(State::Failed), Some(None)) => {
                self.seen.insert(i, Some(Instant::now()));
                Some(tf!("Encodeur {} déconnecté du serveur : il se reconnecte tout seul", i + 1))
            }
            // Arrêté par l'opérateur.
            (None, Some(_)) if !self.retry.contains_key(&i) => {
                self.seen.remove(&i);
                None
            }
            _ => None,
        }
    }
}

impl App {
    pub(crate) fn announce(&mut self, text: String) {
        crate::logger::log("ALERT", &text);
        self.messages.push(format!("{}  {}", crate::ntp::now().format("%H:%M:%S"), text));
        self.status = text;
    }

    /// En marche, ou en attente d'un nouvel essai de démarrage.
    pub fn encoder_on(&self, i: usize) -> bool {
        self.encoders.get(i).is_some_and(|e| e.is_some()) || self.enc_watch.retry.contains_key(&i)
    }

    /// Pourquoi l'encodeur n'a pas démarré, et quand il réessaie.
    pub fn encoder_waiting(&self, i: usize) -> Option<String> {
        let (t, why) = self.enc_watch.retry.get(&i)?;
        Some(tf!("Non démarré : {why}. Nouvel essai dans {} s", AGAIN.saturating_sub(t.elapsed()).as_secs() + 1))
    }

    pub fn stop_encoder(&mut self, i: usize) {
        self.enc_watch.retry.remove(&i);
        if let Some(e) = self.encoders.get_mut(i) {
            *e = None;
        }
    }

    /// Démarrage sans personne devant l'écran : en cas d'échec, il est retenté tout seul.
    pub fn start_encoder_auto(&mut self, i: usize) {
        if let Err(e) = self.try_encoder(i) {
            if self.enc_watch.retry.get(&i).is_none_or(|r| r.1 != e) {
                crate::logger::log("ERROR", &format!("Encodeur {} non démarré : {e}", i + 1));
            }
            self.enc_watch.retry.insert(i, (Instant::now(), e));
        }
    }

    /// Une fois par image : coupures à annoncer, encodeurs à relancer.
    pub fn watch_links(&mut self) {
        if self.screenshot.is_some() {
            return;
        }
        match self.net.poll(self.db.settings.net_watch && !cfg!(test)) {
            Some(Change::Lost) => self.announce(t!("Internet ne répond plus").into()),
            Some(Change::Back(d)) => {
                self.announce(tf!("Internet est revenu après {}", lasting(d)));
                // Sans attendre la fin de leur délai.
                self.encoders.iter().flatten().for_each(|e| e.wake());
            }
            None => {}
        }
        let n = self.encoders.len().min(self.db.webcast.encoders.len());
        for i in 0..n {
            let state = self.encoders[i].as_ref().map(|e| e.link.state());
            // Le serveur interne ne se relance pas lui-même.
            if state == Some(State::Failed) && self.db.webcast.encoders[i].kind == ServerKind::Internal {
                let why = self.encoders[i].take().map(|e| e.link.text.lock().unwrap_or_else(|p| p.into_inner()).clone()).unwrap_or_default();
                self.enc_watch.retry.insert(i, (Instant::now(), why));
            }
            if let Some(t) = self.enc_watch.news(i, state) {
                self.announce(t);
            }
            if self.enc_watch.retry.get(&i).is_some_and(|r| r.0.elapsed() >= AGAIN) {
                self.start_encoder_auto(i);
            }
        }
    }

    pub fn net_alert(&self) -> Option<String> {
        self.net.down_for().map(|d| tf!("Pas d'internet depuis {}", lasting(d)))
    }

    pub fn net_banner(&self, ui: &mut Ui) {
        let Some(text) = self.net_alert() else { return };
        let more = if self.encoders.iter().any(|e| e.is_some()) { t!("  ·  Les encodeurs se reconnecteront tout seuls dès son retour.") } else { "" };
        egui::Frame::none().fill(BAD().gamma_multiply(0.16)).stroke(Stroke::new(1.0_f32, BAD())).rounding(6.0).inner_margin(egui::Margin::symmetric(10.0, 6.0)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(G_WARNING).font(icons(14.0)).color(BAD()));
                ui.label(RichText::new(format!("{text}{more}")).font(bold(12.0)).color(BAD()));
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coupure_et_retour() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let mut n = NetWatch::default();
        let quick = Duration::from_millis(20);
        n.start(vec![at], [quick; 3]);
        let wait = |n: &mut NetWatch| {
            let t = Instant::now();
            loop {
                match n.change() {
                    None if t.elapsed() < Duration::from_secs(20) => std::thread::sleep(quick),
                    c => return c,
                }
            }
        };
        std::thread::sleep(Duration::from_millis(200));
        assert!(n.change().is_none() && n.down_for().is_none());
        drop(l);
        assert_eq!(wait(&mut n), Some(Change::Lost));
        assert!(n.down_for().is_some() && n.change().is_none());
        let _l = std::net::TcpListener::bind(at).unwrap();
        assert!(matches!(wait(&mut n), Some(Change::Back(_))));
        assert!(n.down_for().is_none());
        // Réglage décoché : plus rien ne tourne.
        n.poll(false);
        assert!(n.shared.is_none());
        assert_eq!([45, 130, 3900].map(|s| lasting(Duration::from_secs(s))), ["45 s", "2 min 10 s", "1 h 05 min"]);
    }

    #[test]
    fn annonces_d_un_encodeur() {
        let mut w = EncWatch::default();
        // Un premier échec avant toute connexion a déjà son bandeau : rien à annoncer.
        assert_eq!(w.news(0, Some(State::Failed)), None);
        assert_eq!(w.news(0, Some(State::Connected)), None);
        assert!(w.news(0, Some(State::Failed)).unwrap().contains("Encodeur 1 déconnecté"));
        assert_eq!((w.news(0, Some(State::Failed)), w.news(0, Some(State::Connecting))), (None, None));
        assert!(w.news(0, Some(State::Connected)).unwrap().contains("reconnecté"));
        // Arrêté à la main pendant une coupure, puis relancé plus tard : ce n'est pas une reconnexion.
        w.news(0, Some(State::Failed));
        w.news(0, None);
        assert_eq!(w.news(0, Some(State::Connected)), None);
    }
}
